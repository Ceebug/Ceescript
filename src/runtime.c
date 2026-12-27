#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include <stdint.h>
#include <errno.h>
#include <time.h>
#include <limits.h>
#include <math.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <ctype.h>
#include <sys/stat.h>
#include <wchar.h>
#ifndef _WIN32
#include <dirent.h>
#endif
#ifdef _WIN32
#include <conio.h>
#include <io.h>
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <shellapi.h>
#define cs_isatty(fd) _isatty(fd)
#define cs_stdout_fd() _fileno(stdout)
#define cs_stderr_fd() _fileno(stderr)
#else
#define cs_isatty(fd) isatty(fd)
#define cs_stdout_fd() STDOUT_FILENO
#define cs_stderr_fd() STDERR_FILENO
#endif

#ifdef _WIN32
#include <windows.h>
#include <wchar.h>
#include <bcrypt.h>
#include <bluetoothapis.h>

#endif

#ifdef _WIN32
void cs_init_unicode_console(void) {
    (void)SetConsoleCP(65001);
    (void)SetConsoleOutputCP(65001);
}
#else
void cs_init_unicode_console(void) {}
#endif

#ifndef _WIN32
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <spawn.h>
#include <signal.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <sys/utsname.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#if defined(__APPLE__)
#include <sys/event.h>
#elif defined(__linux__)
#include <sys/inotify.h>
#endif
#include <termios.h>
#include <limits.h>
#include <unistd.h>
#endif

#ifndef _WIN32
static struct termios cs_original_terminal;
static int cs_terminal_raw = 0;
#endif

static void cs_reset_terminal(void) {
    static const char reset[] = "\x1b[0m\x1b[?25h";
#ifndef _WIN32
    if (cs_terminal_raw) {
        (void)tcsetattr(STDIN_FILENO, TCSAFLUSH, &cs_original_terminal);
        cs_terminal_raw = 0;
    }
#else
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    if (input != INVALID_HANDLE_VALUE) (void)FlushConsoleInputBuffer(input);
#endif
    if (cs_isatty(cs_stdout_fd())) {
        (void)fwrite(reset, 1, sizeof(reset) - 1, stdout);
        (void)fflush(stdout);
    }
    if (cs_isatty(cs_stderr_fd())) {
        (void)fwrite(reset, 1, sizeof(reset) - 1, stderr);
        (void)fflush(stderr);
    }
}

static int cs_write_styled(FILE *stream, const char *text);

static int cs_runtime_error_line = 0;
static int cs_runtime_error_column = 0;

void cs_runtime_set_location(int line, int column) {
    cs_runtime_error_line = line > 0 ? line : 0;
    cs_runtime_error_column = column > 0 ? column : 0;
}

void cs_runtime_get_location(int *line, int *column) {
    if (line != NULL) *line = cs_runtime_error_line;
    if (column != NULL) *column = cs_runtime_error_column;
}

void cs_runtime_fail(const char *message) {
    if (cs_runtime_error_line > 0) {
        (void)fprintf(stderr, "Ceescript runtime error at line %d, column %d: ",
            cs_runtime_error_line, cs_runtime_error_column);
    } else {
        (void)fputs("Ceescript runtime error: ", stderr);
    }
    const char *detail = message == NULL ? "operation failed" : message;
    if (cs_write_styled(stderr, detail) != 0) (void)fputs(detail, stderr);
    (void)fputc(10, stderr);
    (void)fflush(stderr);
    cs_reset_terminal();
    exit(EXIT_FAILURE);
}

typedef enum {
    CS_RESOURCE_TCP = 1,
    CS_RESOURCE_UDP = 2,
    CS_RESOURCE_PROCESS = 3
} cs_resource_kind;

typedef struct {
    intptr_t handle;
    cs_resource_kind kind;
} cs_resource_entry;

static cs_resource_entry *cs_resources = NULL;
static size_t cs_resource_count = 0;
static size_t cs_resource_capacity = 0;
static int cs_resource_cleanup_registered = 0;

static void cs_resource_close_network(intptr_t handle) {
#ifdef _WIN32
    (void)closesocket((SOCKET)handle);
#else
    (void)close((int)handle);
#endif
}

static void cs_resource_cleanup(void) {
    for (size_t index = 0; index < cs_resource_count; index++) {
        if (cs_resources[index].kind == CS_RESOURCE_TCP ||
            cs_resources[index].kind == CS_RESOURCE_UDP) {
            cs_resource_close_network(cs_resources[index].handle);
#ifdef _WIN32
        } else if (cs_resources[index].kind == CS_RESOURCE_PROCESS) {
            (void)CloseHandle((HANDLE)cs_resources[index].handle);
#endif
        }
    }
    free(cs_resources);
    cs_resources = NULL;
    cs_resource_count = 0;
    cs_resource_capacity = 0;
}

static int cs_resource_register(intptr_t handle, cs_resource_kind kind) {
    if (handle < 0) return -1;
    if (!cs_resource_cleanup_registered) {
        if (atexit(cs_resource_cleanup) != 0) return -1;
        cs_resource_cleanup_registered = 1;
    }
    if (cs_resource_count == cs_resource_capacity) {
        size_t capacity = cs_resource_capacity == 0 ? 8 : cs_resource_capacity * 2;
        if (capacity < cs_resource_capacity || capacity > SIZE_MAX / sizeof(cs_resource_entry)) return -1;
        cs_resource_entry *entries = (cs_resource_entry *)realloc(
            cs_resources, capacity * sizeof(cs_resource_entry));
        if (entries == NULL) return -1;
        cs_resources = entries;
        cs_resource_capacity = capacity;
    }
    cs_resources[cs_resource_count].handle = handle;
    cs_resources[cs_resource_count].kind = kind;
    cs_resource_count++;
    return 0;
}

static int cs_resource_find(intptr_t handle, cs_resource_kind kind) {
    for (size_t index = 0; index < cs_resource_count; index++) {
        if (cs_resources[index].handle == handle && cs_resources[index].kind == kind) return (int)index;
    }
    return -1;
}

static int cs_resource_release(intptr_t handle, cs_resource_kind kind) {
    int found = cs_resource_find(handle, kind);
    if (found < 0) return -1;
    size_t index = (size_t)found;
    if (kind == CS_RESOURCE_TCP || kind == CS_RESOURCE_UDP) {
        cs_resource_close_network(handle);
    }
    cs_resources[index] = cs_resources[cs_resource_count - 1];
    cs_resource_count--;
    return 0;
}

static int cs_resource_valid(intptr_t handle, cs_resource_kind kind) {
    return cs_resource_find(handle, kind) >= 0;
}

void cs_runtime_initialize(void) {
#ifdef _WIN32
    (void)SetConsoleCP(65001);
    (void)SetConsoleOutputCP(65001);
    HANDLE handles[] = { GetStdHandle(STD_OUTPUT_HANDLE), GetStdHandle(STD_ERROR_HANDLE) };
    for (size_t index = 0; index < sizeof(handles) / sizeof(handles[0]); index++) {
        DWORD mode = 0;
        if (handles[index] != INVALID_HANDLE_VALUE && GetConsoleMode(handles[index], &mode)) {
            (void)SetConsoleMode(handles[index], mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
#endif
    (void)atexit(cs_reset_terminal);
}

char *cs_stdin_read(void) {
#ifdef _WIN32
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    DWORD console_mode = 0;
    if (input != INVALID_HANDLE_VALUE && GetConsoleMode(input, &console_mode)) {
        size_t capacity = 128;
        size_t length = 0;
        wchar_t *wide = (wchar_t *)malloc(capacity * sizeof(wchar_t));
        if (wide == NULL) { cs_runtime_fail("stdin.read failed"); return NULL; }
        int complete = 0;
        while (!complete) {
            wchar_t chunk[128];
            DWORD received = 0;
            if (!ReadConsoleW(input, chunk, (DWORD)(sizeof(chunk) / sizeof(chunk[0])), &received, NULL)) {
                free(wide);
                cs_runtime_fail("stdin.read failed"); return NULL;
            }
            if (received == 0) break;
            for (DWORD index = 0; index < received; index++) {
                if (length + 1 >= capacity) {
                    size_t next_capacity = capacity * 2;
                    wchar_t *next = (wchar_t *)realloc(wide, next_capacity * sizeof(wchar_t));
                    if (next == NULL) {
                        free(wide);
                        cs_runtime_fail("stdin.read failed"); return NULL;
                    }
                    wide = next;
                    capacity = next_capacity;
                }
                wide[length++] = chunk[index];
                if (chunk[index] == L'\n') {
                    complete = 1;
                    break;
                }
            }
        }
        while (length > 0 && (wide[length - 1] == L'\n' || wide[length - 1] == L'\r')) length--;
        if (length > INT_MAX) {
            free(wide);
            cs_runtime_fail("stdin.read failed"); return NULL;
        }
        int utf8_length = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, (int)length, NULL, 0, NULL, NULL);
        if (utf8_length == 0 && length != 0) {
            free(wide);
            cs_runtime_fail("stdin.read failed"); return NULL;
        }
        char *utf8 = (char *)malloc((size_t)utf8_length + 1);
        if (utf8 == NULL) {
            free(wide);
            cs_runtime_fail("stdin.read failed"); return NULL;
        }
        if (utf8_length != 0 && WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, (int)length, utf8, utf8_length, NULL, NULL) == 0) {
            free(wide);
            free(utf8);
            cs_runtime_fail("stdin.read failed"); return NULL;
        }
        utf8[utf8_length] = '\0';
        free(wide);
        return utf8;
    }
#endif
    size_t capacity = 128;
    size_t length = 0;
    char *buffer = (char *)malloc(capacity);
    if (buffer == NULL) { cs_runtime_fail("stdin.read failed"); return NULL; }
    int character;
    while ((character = getchar()) != EOF && character != '\n') {
        if (length + 1 >= capacity) {
            size_t next_capacity = capacity * 2;
            char *next = (char *)realloc(buffer, next_capacity);
            if (next == NULL) {
                free(buffer);
                cs_runtime_fail("stdin.read failed"); return NULL;
            }
            buffer = next;
            capacity = next_capacity;
        }
        buffer[length++] = (char)character;
    }
    buffer[length] = '\0';
    return buffer;
}

static int cs_write_bytes(FILE *stream, const char *text, size_t length) {
#ifdef _WIN32
    intptr_t descriptor = _get_osfhandle(_fileno(stream));
    HANDLE output = descriptor == -1 ? INVALID_HANDLE_VALUE : (HANDLE)descriptor;
    DWORD console_mode = 0;
    if (output != INVALID_HANDLE_VALUE && GetConsoleMode(output, &console_mode)) {
        if (fflush(stream) != 0 || length > INT_MAX) return -1;
        int wide_length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text, (int)length, NULL, 0);
        if (wide_length == 0 && length != 0) return -1;
        wchar_t *wide = (wchar_t *)malloc(((size_t)wide_length + 1) * sizeof(wchar_t));
        if (wide == NULL) return -1;
        if (wide_length != 0 && MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text, (int)length, wide, wide_length) == 0) {
            free(wide);
            return -1;
        }
        int written = 0;
        while (written < wide_length) {
            DWORD chunk_written = 0;
            DWORD remaining = (DWORD)(wide_length - written);
            if (!WriteConsoleW(output, wide + written, remaining, &chunk_written, NULL) || chunk_written == 0) {
                free(wide);
                return -1;
            }
            written += (int)chunk_written;
        }
        free(wide);
        return 0;
    }
#endif
    return fwrite(text, 1, length, stream) == length ? 0 : -1;
}

static int cs_write_styled(FILE *stream, const char *text) {
    static const struct { const char *tag; const char *ansi; } tags[] = {
        {"<bold>", "\x1b[1m"}, {"<b>", "\x1b[1m"},
        {"</bold>", "\x1b[22m"}, {"</b>", "\x1b[22m"},
        {"<italic>", "\x1b[3m"}, {"<i>", "\x1b[3m"},
        {"</italic>", "\x1b[23m"}, {"</i>", "\x1b[23m"},
        {"<underline>", "\x1b[4m"}, {"<u>", "\x1b[4m"},
        {"</underline>", "\x1b[24m"}, {"</u>", "\x1b[24m"},
        {"<strikethrough>", "\x1b[9m"}, {"<st>", "\x1b[9m"},
        {"</strikethrough>", "\x1b[29m"}, {"</st>", "\x1b[29m"}
    };
    const char *segment = text;
    while (*text != '\0') {
        const char *ansi = NULL;
        const char *end = NULL;
        char colour[40];
        if (*text == '<') {
            if (text[1] == '/' && text[2] == '#') {
                int background = text[3] == '#';
                end = strchr(text + (background ? 4 : 3), '>');
                if (end != NULL) {
                    const char *digits = text + (background ? 4 : 3);
                    int valid = 1;
                    for (const char *cursor = digits; cursor < end; cursor++) {
                        if (!isxdigit((unsigned char)*cursor)) valid = 0;
                    }
                    if (valid) ansi = background ? "\x1b[49m" : "\x1b[39m";
                    else end = NULL;
                }
            }
            if (ansi == NULL && text[1] == '#') {
                int background = text[2] == '#';
                const char *digits = text + (background ? 3 : 2);
                end = strchr(digits, '>');
                if (end != NULL && end - digits == 6) {
                    int valid = 1;
                    for (int index = 0; index < 6; index++) {
                        if (!isxdigit((unsigned char)digits[index])) valid = 0;
                    }
                    if (valid) {
                        char component[3] = {digits[0], digits[1], '\0'};
                        unsigned int red = (unsigned int)strtoul(component, NULL, 16);
                        component[0] = digits[2]; component[1] = digits[3];
                        unsigned int green = (unsigned int)strtoul(component, NULL, 16);
                        component[0] = digits[4]; component[1] = digits[5];
                        unsigned int blue = (unsigned int)strtoul(component, NULL, 16);
                        snprintf(colour, sizeof(colour), "\x1b[%d;2;%u;%u;%um", background ? 48 : 38, red, green, blue);
                        ansi = colour;
                    } else end = NULL;
                } else end = NULL;
            }
            if (ansi == NULL) {
                for (size_t index = 0; index < sizeof(tags) / sizeof(tags[0]); index++) {
                    size_t tag_length = strlen(tags[index].tag);
                    if (strncmp(text, tags[index].tag, tag_length) == 0) {
                        ansi = tags[index].ansi;
                        end = text + tag_length - 1;
                        break;
                    }
                }
            }
        }
        if (ansi != NULL && end != NULL) {
            if (cs_write_bytes(stream, segment, (size_t)(text - segment)) != 0 ||
                cs_write_bytes(stream, ansi, strlen(ansi)) != 0) return -1;
            text = end + 1;
            segment = text;
        } else {
            text++;
        }
    }
    if (cs_write_bytes(stream, segment, (size_t)(text - segment)) != 0) return -1;
    return ferror(stream) ? -1 : 0;
}

int32_t cs_print(const char *text) {
    if (cs_write_styled(stdout, text) != 0) return -1;
    return cs_write_bytes(stdout, "\n", 1);
}

char *cs_random_secure(uint32_t byte_count) {
    if (byte_count == 0 || byte_count > 1048576U) return NULL;
    unsigned char *bytes = (unsigned char *)malloc((size_t)byte_count);
    if (bytes == NULL) return NULL;
#ifdef _WIN32
    NTSTATUS status = BCryptGenRandom(NULL, bytes, byte_count, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    if (status < 0) {
        free(bytes);
        return NULL;
    }
#else
    int random_file = open("/dev/urandom", O_RDONLY);
    if (random_file < 0) {
        free(bytes);
        return NULL;
    }
    size_t received = 0;
    while (received < byte_count) {
        ssize_t result = read(random_file, bytes + received, byte_count - received);
        if (result < 0 && errno == EINTR) continue;
        if (result <= 0) {
            close(random_file);
            free(bytes);
            return NULL;
        }
        received += (size_t)result;
    }
    close(random_file);
#endif
    static const char digits[] = "0123456789abcdef";
    char *hex = (char *)malloc((size_t)byte_count * 2 + 1);
    if (hex == NULL) {
        free(bytes);
        return NULL;
    }
    for (uint32_t index = 0; index < byte_count; index++) {
        hex[index * 2] = digits[bytes[index] >> 4];
        hex[index * 2 + 1] = digits[bytes[index] & 15];
    }
    hex[(size_t)byte_count * 2] = '\0';
    free(bytes);
    return hex;
}

char *cs_random_secure_from_text(const char *count_text) {
    if (count_text == NULL || count_text[0] == '\0') return NULL;
    char *end = NULL;
    unsigned long count = strtoul(count_text, &end, 10);
    if (end == count_text || *end != '\0' || count == 0 || count > 1048576UL) return NULL;
    char *result = cs_random_secure((uint32_t)count);
    if (result == NULL) cs_runtime_fail("random.secure failed");
    return result;
}

char *cs_random_secure_from_text_checked(const char *count_text) {
    char *result = cs_random_secure_from_text(count_text);
    if (result == NULL) cs_runtime_fail("random.secure expects a whole byte count from 1 to 1048576");
    return result;
}

char *cs_random_secure_from_text_owned(char *count_text) {
    char *result = cs_random_secure_from_text(count_text);
    free(count_text);
    if (result == NULL) {
        cs_runtime_fail("random.secure expects a whole byte count from 1 to 1048576");
    }
    return result;
}

#ifdef _WIN32
static int cs_winsock_initialized = 0;

static int cs_initialize_winsock(void) {
    if (cs_winsock_initialized) return 0;
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data) != 0) return -1;
    cs_winsock_initialized = 1;
    return 0;
}

intptr_t cs_tcp_connect(const char *host, uint32_t port) {
    if (cs_initialize_winsock() != 0) return (intptr_t)-1;
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    ZeroMemory(&hints, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    if (getaddrinfo(host, service, &hints, &addresses) != 0) return (intptr_t)-1;
    SOCKET connection = INVALID_SOCKET;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        SOCKET candidate = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (candidate == INVALID_SOCKET) continue;
        if (connect(candidate, address->ai_addr, (int)address->ai_addrlen) == 0) {
            connection = candidate;
            break;
        }
        closesocket(candidate);
    }
    freeaddrinfo(addresses);
    return connection == INVALID_SOCKET ? (intptr_t)-1 : (intptr_t)connection;
}

int32_t cs_tcp_send(intptr_t handle, const char *text) {
    SOCKET connection = (SOCKET)handle;
    size_t length = strlen(text);
    size_t sent = 0;
    while (sent < length) {
        size_t remaining = length - sent;
        int chunk = remaining > 0x7fffffffU ? 0x7fffffff : (int)remaining;
        int result = send(connection, text + sent, chunk, 0);
        if (result <= 0) return -1;
        sent += (size_t)result;
    }
    return 0;
}

char *cs_tcp_receive(intptr_t handle, uint32_t maximum) {
    char *buffer = (char *)calloc((size_t)maximum + 1, 1);
    if (buffer == NULL) return NULL;
    int result = recv((SOCKET)handle, buffer, (int)maximum, 0);
    if (result == SOCKET_ERROR) {
        free(buffer);
        return NULL;
    }
    buffer[result] = '\0';
    return buffer;
}

intptr_t cs_udp_open(uint32_t port) {
    if (cs_initialize_winsock() != 0) return (intptr_t)-1;
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    ZeroMemory(&hints, sizeof(hints));
    hints.ai_family = AF_INET6;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_protocol = IPPROTO_UDP;
    hints.ai_flags = AI_PASSIVE;
    if (getaddrinfo(NULL, service, &hints, &addresses) != 0) return (intptr_t)-1;
    SOCKET socket_handle = INVALID_SOCKET;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        SOCKET candidate = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (candidate == INVALID_SOCKET) continue;
        DWORD dual_stack = 0;
        (void)setsockopt(candidate, IPPROTO_IPV6, IPV6_V6ONLY, (const char *)&dual_stack, sizeof(dual_stack));
        if (bind(candidate, address->ai_addr, (int)address->ai_addrlen) == 0) {
            socket_handle = candidate;
            break;
        }
        closesocket(candidate);
    }
    freeaddrinfo(addresses);
    return socket_handle == INVALID_SOCKET ? (intptr_t)-1 : (intptr_t)socket_handle;
}

int32_t cs_udp_send(intptr_t handle, const char *text, const char *host, uint32_t port) {
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    ZeroMemory(&hints, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_protocol = IPPROTO_UDP;
    if (getaddrinfo(host, service, &hints, &addresses) != 0) return -1;
    size_t length = strlen(text);
    int status = -1;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        struct sockaddr_in6 mapped_address;
        const struct sockaddr *destination = address->ai_addr;
        int destination_length = (int)address->ai_addrlen;
        if (address->ai_family == AF_INET) {
            const struct sockaddr_in *ipv4 = (const struct sockaddr_in *)address->ai_addr;
            ZeroMemory(&mapped_address, sizeof(mapped_address));
            mapped_address.sin6_family = AF_INET6;
            mapped_address.sin6_port = ipv4->sin_port;
            mapped_address.sin6_addr.s6_addr[10] = 0xff;
            mapped_address.sin6_addr.s6_addr[11] = 0xff;
            memcpy(&mapped_address.sin6_addr.s6_addr[12], &ipv4->sin_addr, sizeof(ipv4->sin_addr));
            destination = (const struct sockaddr *)&mapped_address;
            destination_length = (int)sizeof(mapped_address);
        }
        int result = sendto((SOCKET)handle, text, (int)length, 0, destination, destination_length);
        if (result >= 0 && (size_t)result == length) {
            status = 0;
            break;
        }
    }
    freeaddrinfo(addresses);
    return status;
}

char *cs_udp_receive(intptr_t handle, uint32_t maximum) {
    char *buffer = (char *)calloc((size_t)maximum + 1, 1);
    if (buffer == NULL) return NULL;
    int result = recvfrom((SOCKET)handle, buffer, (int)maximum, 0, NULL, NULL);
    if (result == SOCKET_ERROR) {
        free(buffer);
        return NULL;
    }
    buffer[result] = '\0';
    return buffer;
}

int32_t cs_tcp_close(intptr_t handle) {
    return closesocket((SOCKET)handle) == 0 ? 0 : -1;
}

static wchar_t *cs_utf8_to_wide(const char *text) {
    int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text, -1, NULL, 0);
    if (length <= 0) return NULL;
    wchar_t *result = (wchar_t *)calloc((size_t)length, sizeof(wchar_t));
    if (result == NULL) return NULL;
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text, -1, result, length) <= 0) {
        free(result);
        return NULL;
    }
    return result;
}

#ifdef _WIN32
static char **cs_utf8_arguments = NULL;
static int cs_utf8_argument_count = 0;
static int cs_utf8_arguments_initialized = 0;

static int cs_initialize_utf8_arguments(void) {
    if (cs_utf8_arguments_initialized) return cs_utf8_arguments != NULL ? 0 : -1;
    cs_utf8_arguments_initialized = 1;
    int count = 0;
    LPWSTR *wide_arguments = CommandLineToArgvW(GetCommandLineW(), &count);
    if (wide_arguments == NULL || count <= 0) {
        if (wide_arguments != NULL) LocalFree(wide_arguments);
        return -1;
    }
    char **arguments = (char **)calloc((size_t)count, sizeof(char *));
    if (arguments == NULL) {
        LocalFree(wide_arguments);
        return -1;
    }
    for (int index = 0; index < count; index++) {
        int length = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide_arguments[index], -1, NULL, 0, NULL, NULL);
        if (length <= 0) goto failed;
        arguments[index] = (char *)malloc((size_t)length);
        if (arguments[index] == NULL || WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide_arguments[index], -1, arguments[index], length, NULL, NULL) <= 0) goto failed;
    }
    LocalFree(wide_arguments);
    cs_utf8_arguments = arguments;
    cs_utf8_argument_count = count;
    return 0;

failed:
    for (int index = 0; index < count; index++) free(arguments[index]);
    free(arguments);
    LocalFree(wide_arguments);
    return -1;
}
#endif

static int cs_wide_append(wchar_t **buffer, size_t *length, size_t *capacity, wchar_t value) {
    if (*length + 2 > *capacity) {
        size_t next = *capacity == 0 ? 128 : *capacity * 2;
        while (next < *length + 2) next *= 2;
        wchar_t *resized = (wchar_t *)realloc(*buffer, next * sizeof(wchar_t));
        if (resized == NULL) return -1;
        *buffer = resized;
        *capacity = next;
    }
    (*buffer)[(*length)++] = value;
    (*buffer)[*length] = L'\0';
    return 0;
}

static int cs_append_quoted_windows_arg(wchar_t **buffer, size_t *length, size_t *capacity, const wchar_t *argument) {
    if (cs_wide_append(buffer, length, capacity, L'"') != 0) return -1;
    size_t slashes = 0;
    for (const wchar_t *cursor = argument;; cursor++) {
        wchar_t character = *cursor;
        if (character == L'\\') { slashes++; continue; }
        if (character == L'"' || character == L'\0') {
            size_t count = slashes * 2 + (character == L'"' ? 1 : 0);
            for (size_t i = 0; i < count; i++) if (cs_wide_append(buffer, length, capacity, L'\\') != 0) return -1;
            slashes = 0;
            if (character == L'\0') break;
        } else {
            for (size_t i = 0; i < slashes; i++) if (cs_wide_append(buffer, length, capacity, L'\\') != 0) return -1;
            slashes = 0;
        }
        if (character != L'\0' && cs_wide_append(buffer, length, capacity, character) != 0) return -1;
        if (character == L'\0') break;
    }
    return cs_wide_append(buffer, length, capacity, L'"');
}

intptr_t cs_process_start_with_args(const char *path, const char *const *arguments, uint32_t argument_count) {
    wchar_t *wide_path = cs_utf8_to_wide(path);
    if (wide_path == NULL) return (intptr_t)-1;
    wchar_t *command_line = NULL;
    size_t length = 0, capacity = 0;
    if (cs_append_quoted_windows_arg(&command_line, &length, &capacity, wide_path) != 0) {
        free(wide_path); free(command_line); return (intptr_t)-1;
    }
    for (uint32_t i = 0; i < argument_count; i++) {
        wchar_t *wide_argument = cs_utf8_to_wide(arguments[i]);
        if (wide_argument == NULL || cs_wide_append(&command_line, &length, &capacity, L' ') != 0 ||
            cs_append_quoted_windows_arg(&command_line, &length, &capacity, wide_argument) != 0) {
            free(wide_argument); free(wide_path); free(command_line); return (intptr_t)-1;
        }
        free(wide_argument);
    }
    STARTUPINFOW startup;
    PROCESS_INFORMATION process;
    ZeroMemory(&startup, sizeof(startup));
    ZeroMemory(&process, sizeof(process));
    startup.cb = sizeof(startup);
    BOOL created = CreateProcessW(wide_path, command_line, NULL, NULL, FALSE, 0, NULL, NULL, &startup, &process);
    free(wide_path);
    free(command_line);
    if (!created) return (intptr_t)-1;
    CloseHandle(process.hThread);
    return (intptr_t)process.hProcess;
}

intptr_t cs_process_start(const char *path) {
    return cs_process_start_with_args(path, NULL, 0);
}

int32_t cs_process_wait(intptr_t handle) {
    DWORD exit_code = 0;
    HANDLE process = (HANDLE)handle;
    int32_t result = -1;
    if (process != NULL && process != INVALID_HANDLE_VALUE &&
        WaitForSingleObject(process, INFINITE) == WAIT_OBJECT_0 && GetExitCodeProcess(process, &exit_code)) {
        result = (int32_t)exit_code;
    }
    if (process != NULL && process != INVALID_HANDLE_VALUE) (void)CloseHandle(process);
    return result;
}

int32_t cs_process_kill(intptr_t handle) {
    return TerminateProcess((HANDLE)handle, 1) ? 0 : -1;
}
#else
extern char **environ;

intptr_t cs_tcp_connect(const char *host, uint32_t port) {
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;
    if (getaddrinfo(host, service, &hints, &addresses) != 0) return (intptr_t)-1;
    int connection = -1;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        int candidate = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (candidate < 0) continue;
#ifdef SO_NOSIGPIPE
        int enabled = 1;
        setsockopt(candidate, SOL_SOCKET, SO_NOSIGPIPE, &enabled, sizeof(enabled));
#endif
        if (connect(candidate, address->ai_addr, address->ai_addrlen) == 0) {
            connection = candidate;
            break;
        }
        close(candidate);
    }
    freeaddrinfo(addresses);
    return (intptr_t)connection;
}

int32_t cs_tcp_send(intptr_t handle, const char *text) {
    int connection = (int)handle;
    size_t length = strlen(text);
    size_t sent = 0;
    while (sent < length) {
#ifdef MSG_NOSIGNAL
        ssize_t result = send(connection, text + sent, length - sent, MSG_NOSIGNAL);
#else
        ssize_t result = send(connection, text + sent, length - sent, 0);
#endif
        if (result < 0 && errno == EINTR) continue;
        if (result <= 0) return -1;
        sent += (size_t)result;
    }
    return 0;
}

char *cs_tcp_receive(intptr_t handle, uint32_t maximum) {
    char *buffer = (char *)calloc((size_t)maximum + 1, 1);
    if (buffer == NULL) return NULL;
    ssize_t result;
    do {
        result = recv((int)handle, buffer, (size_t)maximum, 0);
    } while (result < 0 && errno == EINTR);
    if (result < 0) {
        free(buffer);
        return NULL;
    }
    buffer[result] = '\0';
    return buffer;
}

intptr_t cs_udp_open(uint32_t port) {
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET6;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_protocol = IPPROTO_UDP;
    hints.ai_flags = AI_PASSIVE;
    if (getaddrinfo(NULL, service, &hints, &addresses) != 0) return (intptr_t)-1;
    int socket_handle = -1;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        int candidate = socket(address->ai_family, address->ai_socktype, address->ai_protocol);
        if (candidate < 0) continue;
        int dual_stack = 0;
        (void)setsockopt(candidate, IPPROTO_IPV6, IPV6_V6ONLY, &dual_stack, sizeof(dual_stack));
        if (bind(candidate, address->ai_addr, address->ai_addrlen) == 0) {
            socket_handle = candidate;
            break;
        }
        close(candidate);
    }
    freeaddrinfo(addresses);
    return (intptr_t)socket_handle;
}

int32_t cs_udp_send(intptr_t handle, const char *text, const char *host, uint32_t port) {
    char service[6];
    snprintf(service, sizeof(service), "%u", (unsigned int)port);
    struct addrinfo hints;
    struct addrinfo *addresses = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_DGRAM;
    hints.ai_protocol = IPPROTO_UDP;
    if (getaddrinfo(host, service, &hints, &addresses) != 0) return -1;
    size_t length = strlen(text);
    int status = -1;
    for (struct addrinfo *address = addresses; address != NULL; address = address->ai_next) {
        struct sockaddr_in6 mapped_address;
        const struct sockaddr *destination = address->ai_addr;
        socklen_t destination_length = (socklen_t)address->ai_addrlen;
        if (address->ai_family == AF_INET) {
            const struct sockaddr_in *ipv4 = (const struct sockaddr_in *)address->ai_addr;
            memset(&mapped_address, 0, sizeof(mapped_address));
            mapped_address.sin6_family = AF_INET6;
            mapped_address.sin6_port = ipv4->sin_port;
            mapped_address.sin6_addr.s6_addr[10] = 0xff;
            mapped_address.sin6_addr.s6_addr[11] = 0xff;
            memcpy(&mapped_address.sin6_addr.s6_addr[12], &ipv4->sin_addr, sizeof(ipv4->sin_addr));
            destination = (const struct sockaddr *)&mapped_address;
            destination_length = (socklen_t)sizeof(mapped_address);
        }
        ssize_t result = sendto((int)handle, text, length, 0, destination, destination_length);
        if (result >= 0 && (size_t)result == length) {
            status = 0;
            break;
        }
    }
    freeaddrinfo(addresses);
    return status;
}

char *cs_udp_receive(intptr_t handle, uint32_t maximum) {
    char *buffer = (char *)calloc((size_t)maximum + 1, 1);
    if (buffer == NULL) return NULL;
    ssize_t result;
    do {
        result = recvfrom((int)handle, buffer, (size_t)maximum, 0, NULL, NULL);
    } while (result < 0 && errno == EINTR);
    if (result < 0) {
        free(buffer);
        return NULL;
    }
    buffer[result] = '\0';
    return buffer;
}

int32_t cs_tcp_close(intptr_t handle) {
    return close((int)handle) == 0 ? 0 : -1;
}

intptr_t cs_process_start_with_args(const char *path, const char *const *arguments, uint32_t argument_count) {
    pid_t child = -1;
    char **argv = (char **)calloc((size_t)argument_count + 2, sizeof(char *));
    if (argv == NULL) return (intptr_t)-1;
    argv[0] = (char *)path;
    for (uint32_t i = 0; i < argument_count; i++) argv[i + 1] = (char *)arguments[i];
    int result = strchr(path, '/') != NULL
        ? posix_spawn(&child, path, NULL, NULL, argv, environ)
        : posix_spawnp(&child, path, NULL, NULL, argv, environ);
    free(argv);
    if (result != 0) return (intptr_t)-1;
    return (intptr_t)child;
}

intptr_t cs_process_start(const char *path) {
    return cs_process_start_with_args(path, NULL, 0);
}

int32_t cs_process_wait(intptr_t handle) {
    int status = 0;
    pid_t process = (pid_t)handle;
    pid_t waited;
    do {
        waited = waitpid(process, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (waited < 0) return -1;
    if (WIFEXITED(status)) {
        return WEXITSTATUS(status);
    }
    if (WIFSIGNALED(status)) {
        return 128 + WTERMSIG(status);
    }
    return -1;
}

int32_t cs_process_kill(intptr_t handle) {
    return kill((pid_t)handle, SIGTERM);
}
#endif

static int cs_process_handle_from_number(double value, intptr_t *handle) {
    if (handle == NULL || !isfinite(value) || trunc(value) != value || value <= 0.0 || (long double)value > (long double)INTPTR_MAX) return -1;
    *handle = (intptr_t)value;
    return 0;
}

int32_t cs_process_wait_dynamic(double value) {
    intptr_t handle = 0;
    if (cs_process_handle_from_number(value, &handle) != 0 ||
        !cs_resource_valid(handle, CS_RESOURCE_PROCESS)) return -1;
    int32_t status = cs_process_wait(handle);
    (void)cs_resource_release(handle, CS_RESOURCE_PROCESS);
    return status;
}

int32_t cs_process_kill_dynamic(double value) {
    intptr_t handle = 0;
    if (cs_process_handle_from_number(value, &handle) != 0 ||
        !cs_resource_valid(handle, CS_RESOURCE_PROCESS)) return -1;
    return cs_process_kill(handle);
}
static int cs_network_handle_from_number(double value, intptr_t *handle) {
    if (handle == NULL || !isfinite(value) || trunc(value) != value || value < 0.0 ||
        (long double)value > (long double)INTPTR_MAX) return -1;
    *handle = (intptr_t)value;
    return 0;
}

int32_t cs_tcp_close_dynamic(double value) {
    intptr_t handle = 0;
    if (cs_network_handle_from_number(value, &handle) != 0) return -1;
    if (cs_resource_release(handle, CS_RESOURCE_TCP) == 0) return 0;
    return cs_resource_release(handle, CS_RESOURCE_UDP) == 0 ? 0 : -1;
}
intptr_t cs_tcp_connect_dynamic(const char *host, double port) {
    if (host == NULL || host[0] == '\0' || !isfinite(port) || trunc(port) != port || port < 1.0 || port > 65535.0) return (intptr_t)-1;
    intptr_t handle = cs_tcp_connect(host, (uint32_t)port);
    if (handle < 0) return (intptr_t)-1;
    if (cs_resource_register(handle, CS_RESOURCE_TCP) != 0) {
        cs_resource_close_network(handle);
        return (intptr_t)-1;
    }
    return handle;
}

intptr_t cs_udp_open_dynamic(double port) {
    if (!isfinite(port) || trunc(port) != port || port < 0.0 || port > 65535.0) return (intptr_t)-1;
    intptr_t handle = cs_udp_open((uint32_t)port);
    if (handle < 0) return (intptr_t)-1;
    if (cs_resource_register(handle, CS_RESOURCE_UDP) != 0) {
        cs_resource_close_network(handle);
        return (intptr_t)-1;
    }
    return handle;
}

int32_t cs_udp_send_dynamic(double value, const char *text, const char *host, double port) {
    intptr_t handle = 0;
    if (cs_network_handle_from_number(value, &handle) != 0 || !cs_resource_valid(handle, CS_RESOURCE_UDP) ||
        text == NULL || host == NULL || host[0] == '\0' || !isfinite(port) ||
        trunc(port) != port || port < 1.0 || port > 65535.0) return -1;
    return cs_udp_send(handle, text, host, (uint32_t)port);
}

char *cs_udp_receive_dynamic(double value, double maximum) {
    intptr_t handle = 0;
    if (cs_network_handle_from_number(value, &handle) != 0 || !cs_resource_valid(handle, CS_RESOURCE_UDP) ||
        !isfinite(maximum) || trunc(maximum) != maximum || maximum < 1.0 || maximum > 65507.0) return NULL;
    return cs_udp_receive(handle, (uint32_t)maximum);
}

char *cs_tcp_receive_dynamic(double value, double maximum) {
    intptr_t handle = 0;
    if (cs_network_handle_from_number(value, &handle) != 0 || !cs_resource_valid(handle, CS_RESOURCE_TCP) ||
        !isfinite(maximum) || trunc(maximum) != maximum || maximum < 1.0 || maximum > 16777216.0) return NULL;
    return cs_tcp_receive(handle, (uint32_t)maximum);
}

static int cs_runtime_argument_count = 0;
static char **cs_runtime_arguments = NULL;

void cs_runtime_set_arguments(int argc, char **argv) {
    cs_runtime_argument_count = argc;
    cs_runtime_arguments = argv;
}

const char *cs_argument_at(int argc, char **argv, int32_t index) {
#ifdef _WIN32
    (void)argc;
    (void)argv;
    if (index < 0 || cs_initialize_utf8_arguments() != 0 || index + 1 >= cs_utf8_argument_count) return NULL;
    return cs_utf8_arguments[index + 1];
#else
    if (argc == 0 && argv == NULL) {
        argc = cs_runtime_argument_count;
        argv = cs_runtime_arguments;
    }
    if (index < 0 || index + 1 >= argc || argv == NULL) return NULL;
    return argv[index + 1];
#endif
}

const char *cs_argument_at_dynamic(int argc, char **argv, double index) {
    if (!isfinite(index) || trunc(index) != index || index < 0.0 || index >= (double)INT32_MAX)
        cs_runtime_fail("args.get index is outside the available argument range");
    const char *value = cs_argument_at(argc, argv, (int32_t)index);
    if (value == NULL) cs_runtime_fail("args.get argument is missing");
    return value;
}

static char *cs_duplicate_text(const char *text) {
    size_t length = strlen(text);
    char *copy = (char *)malloc(length + 1);
    if (copy != NULL) memcpy(copy, text, length + 1);
    return copy;
}

typedef enum cs_global_value_type {
    CS_GLOBAL_UNSET = 0,
    CS_GLOBAL_STRING = 1,
    CS_GLOBAL_NUMBER = 2,
    CS_GLOBAL_BOOLEAN = 3,
    CS_GLOBAL_ARRAY = 4,
    CS_GLOBAL_NULL = 5,
    CS_GLOBAL_RESOURCE = 6
} cs_global_value_type;

typedef union cs_global_value_payload {
    char *string;
    double number;
    int32_t boolean;
    intptr_t resource;
} cs_global_value_payload;

typedef struct cs_global_value {
    char *name;
    cs_global_value_type type;
    cs_global_value_payload value;
    int is_constant;
    struct cs_global_value *next;
} cs_global_value;

static cs_global_value *cs_global_values = NULL;
static int cs_global_cleanup_registered = 0;

static void cs_global_cleanup(void) {
    cs_global_value *slot = cs_global_values;
    while (slot != NULL) {
        cs_global_value *next = slot->next;
        free(slot->name);
        if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
        free(slot);
        slot = next;
    }
    cs_global_values = NULL;
}

static cs_global_value *cs_global_slot(const char *name, int create) {
    if (name == NULL) return NULL;
    for (cs_global_value *slot = cs_global_values; slot != NULL; slot = slot->next) {
        if (strcmp(slot->name, name) == 0) return slot;
    }
    if (!create) return NULL;
    if (!cs_global_cleanup_registered) {
        if (atexit(cs_global_cleanup) == 0) cs_global_cleanup_registered = 1;
    }
    cs_global_value *slot = (cs_global_value *)calloc(1, sizeof(cs_global_value));
    if (slot == NULL) return NULL;
    slot->name = cs_duplicate_text(name);
    if (slot->name == NULL) { free(slot); return NULL; }
    slot->next = cs_global_values;
    cs_global_values = slot;
    return slot;
}

static void cs_global_reassignment_error(const char *name) {
    char message[512];
    (void)snprintf(message, sizeof(message), "Cannot reassign constant '%s'", name == NULL ? "" : name);
    cs_runtime_fail(message);
}

void cs_global_mark_constant(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot != NULL) slot->is_constant = 1;
}

void cs_global_set_string(const char *name, const char *value) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    char *copy = cs_duplicate_text(value == NULL ? "null" : value);
    if (copy == NULL) return;
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    slot->value.string = copy;
    slot->type = CS_GLOBAL_STRING;
}

void cs_global_set_array(const char *name, const char *value) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    char *copy = cs_duplicate_text(value == NULL ? "[]" : value);
    if (copy == NULL) return;
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    slot->value.string = copy;
    slot->type = CS_GLOBAL_ARRAY;
}

void cs_global_set_number(const char *name, double value) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    slot->value.number = value;
    slot->type = CS_GLOBAL_NUMBER;
}

void cs_global_set_boolean(const char *name, int32_t value) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    slot->value.boolean = value != 0;
    slot->type = CS_GLOBAL_BOOLEAN;
}

void cs_global_set_null(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    memset(&slot->value, 0, sizeof(slot->value));
    slot->type = CS_GLOBAL_NULL;
}

void cs_global_set_resource(const char *name, intptr_t handle) {
    cs_global_value *slot = cs_global_slot(name, 1);
    if (slot == NULL) return;
    if (slot->is_constant) { cs_global_reassignment_error(name); return; }
    if (slot->type == CS_GLOBAL_STRING || slot->type == CS_GLOBAL_ARRAY) free(slot->value.string);
    slot->value.resource = handle;
    slot->type = CS_GLOBAL_RESOURCE;
}

static void cs_global_read_error(const char *name, const char *expected);

char *cs_global_get_string_owned(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 0);
    if (slot == NULL) return cs_duplicate_text("null");
    if (slot->type == CS_GLOBAL_STRING) return cs_duplicate_text(slot->value.string == NULL ? "null" : slot->value.string);
    if (slot->type == CS_GLOBAL_NUMBER) {
        char buffer[64];
        (void)snprintf(buffer, sizeof(buffer), "%.15g", slot->value.number);
        return cs_duplicate_text(buffer);
    }
    if (slot->type == CS_GLOBAL_BOOLEAN) return cs_duplicate_text(slot->value.boolean ? "true" : "false");
    if (slot->type == CS_GLOBAL_ARRAY) cs_global_read_error(name, "string");
    if (slot->type == CS_GLOBAL_RESOURCE) {
        char buffer[64];
        (void)snprintf(buffer, sizeof(buffer), "%.0f", (double)slot->value.resource);
        return cs_duplicate_text(buffer);
    }
    return cs_duplicate_text("null");
}

char *cs_global_get_array_owned(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 0);
    if (slot == NULL || slot->type != CS_GLOBAL_ARRAY) cs_global_read_error(name, "array");
    return cs_duplicate_text(slot->value.string == NULL ? "[]" : slot->value.string);
}

static void cs_global_read_error(const char *name, const char *expected) {
    char message[512];
    (void)snprintf(message, sizeof(message), "Global '%s' is not a %s",
        name == NULL ? "" : name, expected == NULL ? "compatible value" : expected);
    cs_runtime_fail(message);
}

double cs_global_get_number(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 0);
    if (slot == NULL || (slot->type != CS_GLOBAL_NUMBER && slot->type != CS_GLOBAL_RESOURCE)) cs_global_read_error(name, "number");
    return slot->type == CS_GLOBAL_RESOURCE ? (double)slot->value.resource : slot->value.number;
}

int32_t cs_global_get_boolean(const char *name) {
    cs_global_value *slot = cs_global_slot(name, 0);
    if (slot == NULL || slot->type != CS_GLOBAL_BOOLEAN) cs_global_read_error(name, "boolean");
    return slot->value.boolean;
}

char *cs_boolean_to_string(int32_t value) {
    return cs_duplicate_text(value ? "true" : "false");
}

char *cs_string_concat(const char *left, const char *right) {
    if (left == NULL || right == NULL) return NULL;
    size_t left_length = strlen(left);
    size_t right_length = strlen(right);
    if (left_length > SIZE_MAX - right_length - 1) return NULL;
    size_t total = left_length + right_length + 1;
    char *result = (char *)malloc(total);
    if (result == NULL) return NULL;
    memcpy(result, left, left_length);
    memcpy(result + left_length, right, right_length + 1);
    return result;
}

char *cs_string_concat_owned(char *left, char *right) {
    char *result = cs_string_concat(left, right);
    free(left);
    free(right);
    return result;
}

char *cs_string_concat_left_owned(char *left, const char *right) {
    char *result = cs_string_concat(left, right);
    free(left);
    return result;
}

char *cs_string_concat_right_owned(const char *left, char *right) {
    char *result = cs_string_concat(left, right);
    free(right);
    return result;
}

int32_t cs_string_compare_owned(char *left, char *right) {
    int32_t result = strcmp(left == NULL ? "null" : left, right == NULL ? "null" : right);
    free(left);
    free(right);
    return result;
}

int32_t cs_string_compare_left_owned(char *left, const char *right) {
    int32_t result = strcmp(left == NULL ? "null" : left, right == NULL ? "null" : right);
    free(left);
    return result;
}

int32_t cs_string_compare_right_owned(const char *left, char *right) {
    int32_t result = strcmp(left == NULL ? "null" : left, right == NULL ? "null" : right);
    free(right);
    return result;
}

#ifndef _WIN32
static speed_t cs_serial_speed(unsigned int baud) {
    switch (baud) {
        case 50: return B50; case 75: return B75; case 110: return B110;
        case 300: return B300; case 600: return B600; case 1200: return B1200;
        case 2400: return B2400; case 4800: return B4800; case 9600: return B9600;
        case 19200: return B19200; case 38400: return B38400;
#ifdef B57600
        case 57600: return B57600;
#endif
#ifdef B115200
        case 115200: return B115200;
#endif
#ifdef B230400
        case 230400: return B230400;
#endif
        default: return 0;
    }
}

static volatile sig_atomic_t cs_received_signal = 0;
static volatile sig_atomic_t cs_list_input_interrupted = 0;
static void cs_signal_handler(int signal_number) { cs_received_signal = signal_number; }
static void cs_list_input_signal_handler(int signal_number) { (void)signal_number; cs_list_input_interrupted = 1; }

static int cs_signal_number(const char *name) {
    if (strcmp(name, "interrupt") == 0 || strcmp(name, "int") == 0) return SIGINT;
    if (strcmp(name, "terminate") == 0 || strcmp(name, "term") == 0) return SIGTERM;
#ifdef SIGHUP
    if (strcmp(name, "hangup") == 0 || strcmp(name, "hup") == 0) return SIGHUP;
#endif
    return 0;
}
#else
static volatile LONG cs_console_signal_received = 0;
static volatile LONG cs_list_input_interrupted = 0;
static BOOL WINAPI cs_console_signal_handler(DWORD event) {
    if (event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT || event == CTRL_CLOSE_EVENT) {
        InterlockedExchange(&cs_console_signal_received, (LONG)event);
        InterlockedExchange(&cs_list_input_interrupted, 1);
        return TRUE;
    }
    return FALSE;
}

static DWORD cs_serial_speed(unsigned int baud) { return (DWORD)baud; }
#endif

static size_t cs_array_count(const char *encoded);
char *cs_array_get(const char *encoded, size_t wanted);

static void cs_list_input_free_choices(char **choices, size_t count) {
    if (choices == NULL) return;
    for (size_t index = 0; index < count; index++) free(choices[index]);
    free(choices);
}

char *cs_list_input(const char *packed_choices);
char *cs_array_build(const char *const *items, size_t count);

char *cs_list_input_checked(const char *packed_choices) {
    char *result = cs_list_input(packed_choices);
    if (result == NULL) cs_runtime_fail("listInput failed");
    return result;
}

char *cs_list_input_values_owned(size_t count, const char *const *values, const uint8_t *owned) {
    char *packed = cs_array_build(values, count);
    if (owned != NULL) {
        for (size_t index = 0; index < count; index++) {
            if (owned[index] != 0) free((void *)values[index]);
        }
    }
    if (packed == NULL) cs_runtime_fail("listInput could not build its choices");
    char *result = cs_list_input_checked(packed);
    free(packed);
    return result;
}

char *cs_list_input_owned(char *packed_choices) {
    if (packed_choices == NULL) cs_runtime_fail("listInput choices are null");
    char *result = cs_list_input_checked(packed_choices);
    free(packed_choices);
    return result;
}

char *cs_list_input(const char *packed_choices) {
    if (packed_choices == NULL || packed_choices[0] == '\0') return NULL;
    size_t count = cs_array_count(packed_choices);
    if (count == 0) return NULL;
    char **choices = (char **)calloc(count, sizeof(char *));
    if (choices == NULL) return NULL;
    for (size_t index = 0; index < count; index++) {
        choices[index] = cs_array_get(packed_choices, index);
        if (choices[index] == NULL || choices[index][0] == '\0') {
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
    }

    size_t selected = 0;
    int interactive = 0;
#ifdef _WIN32
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    DWORD mode = 0;
    interactive = input != INVALID_HANDLE_VALUE && GetConsoleMode(input, &mode);
#else
    struct termios original;
    interactive = isatty(STDIN_FILENO) && tcgetattr(STDIN_FILENO, &original) == 0;
#endif
    if (!interactive) {
        for (size_t index = 0; index < count; index++)
            printf("%zu) %s\n", index + 1, choices[index]);
        printf("Choose an option (1-%zu): ", count);
        fflush(stdout);
        char line[32];
        if (fgets(line, sizeof(line), stdin) == NULL) {
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
        char *end = NULL;
        unsigned long number = strtoul(line, &end, 10);
        if (end == line || number < 1 || number > count) {
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
        selected = (size_t)number - 1;
    } else {
#ifdef _WIN32
        InterlockedExchange(&cs_list_input_interrupted, 0);
        if (!SetConsoleCtrlHandler(cs_console_signal_handler, TRUE)) {
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
        int cancelled = 0;
        for (;;) {
            if (InterlockedCompareExchange(&cs_list_input_interrupted, 0, 0) != 0) {
                cancelled = 1;
                break;
            }
            for (size_t index = 0; index < count; index++) {
                printf("\r\x1b[2K");
                if (index == selected) printf("\x1b[7m > %s \x1b[0m", choices[index]);
                else printf("   %s", choices[index]);
                putchar('\n');
            }
            printf("\x1b[%zuA", count);
            fflush(stdout);
            while (!_kbhit()) {
                if (InterlockedCompareExchange(&cs_list_input_interrupted, 0, 0) != 0) { cancelled = 1; break; }
                Sleep(10);
            }
            if (cancelled) break;
            int key = _getch();
            if (key == 13) break;
            if (key == 0 || key == 224) {
                key = _getch();
                if (key == 72 && selected > 0) selected--;
                else if (key == 80 && selected + 1 < count) selected++;
            }
        }
        SetConsoleCtrlHandler(cs_console_signal_handler, FALSE);
        printf("\x1b[%zuB\n", count);
        if (cancelled) {
            cs_list_input_free_choices(choices, count);
            raise(SIGINT);
            return NULL;
        }
#else
        struct sigaction interrupt_action, previous_interrupt_action;
        memset(&interrupt_action, 0, sizeof(interrupt_action));
        interrupt_action.sa_handler = cs_list_input_signal_handler;
        sigemptyset(&interrupt_action.sa_mask);
        cs_list_input_interrupted = 0;
        if (sigaction(SIGINT, &interrupt_action, &previous_interrupt_action) != 0) {
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
        struct termios raw = original;
        raw.c_lflag &= (tcflag_t)~(ICANON | ECHO);
        raw.c_cc[VMIN] = 1;
        raw.c_cc[VTIME] = 0;
        if (tcsetattr(STDIN_FILENO, TCSANOW, &raw) != 0) {
            (void)sigaction(SIGINT, &previous_interrupt_action, NULL);
            cs_list_input_free_choices(choices, count);
            return NULL;
        }
        int cancelled = 0;
        for (;;) {
            for (size_t index = 0; index < count; index++) {
                printf("\r\x1b[2K");
                if (index == selected) printf("\x1b[7m > %s \x1b[0m", choices[index]);
                else printf("   %s", choices[index]);
                putchar('\n');
            }
            printf("\x1b[%zuA", count);
            fflush(stdout);
            unsigned char key = 0;
            ssize_t key_read = read(STDIN_FILENO, &key, 1);
            if (key_read != 1) {
                if (cs_list_input_interrupted) cancelled = 1;
                break;
            }
            if (key == '\n' || key == '\r') break;
            if (key == 27) {
                unsigned char sequence[2];
                if (read(STDIN_FILENO, &sequence[0], 1) == 1 && sequence[0] == '[' &&
                    read(STDIN_FILENO, &sequence[1], 1) == 1) {
                    if (sequence[1] == 'A' && selected > 0) selected--;
                    else if (sequence[1] == 'B' && selected + 1 < count) selected++;
                }
            }
        }
        (void)tcsetattr(STDIN_FILENO, TCSANOW, &original);
        (void)sigaction(SIGINT, &previous_interrupt_action, NULL);
        printf("\x1b[%zuB\n", count);
        if (cancelled) {
            cs_list_input_free_choices(choices, count);
            raise(SIGINT);
            return NULL;
        }
#endif
    }
    char *result = cs_duplicate_text(choices[selected]);
    cs_list_input_free_choices(choices, count);
    return result;
}

static int cs_file_list_append(char **result, size_t *length, size_t *capacity, const char *name) {
    size_t name_length = strlen(name);
    size_t encoded_length = name_length == 0 ? 1u : name_length;
    for (const unsigned char *cursor = (const unsigned char *)name; *cursor != 0; cursor++) {
        if (*cursor == 0x1b || *cursor == 0x1c || *cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) {
            if (encoded_length == SIZE_MAX) return -1;
            encoded_length++;
        }
    }
    size_t separator = *length > 0 ? 1u : 0u;
    if (*length > SIZE_MAX - separator - 1 ||
        encoded_length > SIZE_MAX - *length - separator - 1) return -1;
    size_t needed = *length + separator + encoded_length + 1;
    if (needed > *capacity) {
        size_t next_capacity = *capacity == 0 ? 128 : *capacity;
        while (next_capacity < needed) {
            if (next_capacity > SIZE_MAX / 2) { next_capacity = needed; break; }
            next_capacity *= 2;
        }
        char *next = (char *)realloc(*result, next_capacity);
        if (next == NULL) return -1;
        *result = next;
        *capacity = next_capacity;
    }
    if (separator != 0) (*result)[(*length)++] = '\x1f';
    if (name_length == 0) {
        (*result)[(*length)++] = '\x1e';
    } else {
        for (const unsigned char *cursor = (const unsigned char *)name; *cursor != 0; cursor++) {
            if (*cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) (*result)[(*length)++] = '\x1d';
            (*result)[(*length)++] = (char)*cursor;
        }
    }
    (*result)[*length] = '\0';
    return 0;
}

static char *cs_file_list(const char *path) {
    char *result = NULL;
    size_t length = 0, capacity = 0;
#ifdef _WIN32
    int path_length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (path_length <= 0) return NULL;
    size_t pattern_capacity = (size_t)path_length + 3;
    wchar_t *pattern = (wchar_t *)calloc(pattern_capacity, sizeof(wchar_t));
    if (pattern == NULL) return NULL;
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, pattern, path_length) <= 0) {
        free(pattern);
        return NULL;
    }
    size_t used = wcslen(pattern);
    if (used > 0 && pattern[used - 1] != L'/' && pattern[used - 1] != L'\\') pattern[used++] = L'\\';
    pattern[used++] = L'*';
    pattern[used] = L'\0';
    WIN32_FIND_DATAW entry;
    HANDLE search = FindFirstFileW(pattern, &entry);
    free(pattern);
    if (search == INVALID_HANDLE_VALUE) return NULL;
    do {
        if (wcscmp(entry.cFileName, L".") == 0 || wcscmp(entry.cFileName, L"..") == 0) continue;
        int name_length = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, entry.cFileName, -1, NULL, 0, NULL, NULL);
        if (name_length <= 0) { free(result); FindClose(search); return NULL; }
        char *name = (char *)malloc((size_t)name_length);
        if (name == NULL) { free(result); FindClose(search); return NULL; }
        if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, entry.cFileName, -1, name, name_length, NULL, NULL) <= 0 ||
            cs_file_list_append(&result, &length, &capacity, name) != 0) {
            free(name); free(result); FindClose(search); return NULL;
        }
        free(name);
    } while (FindNextFileW(search, &entry));
    DWORD error = GetLastError();
    FindClose(search);
    if (error != ERROR_NO_MORE_FILES) { free(result); return NULL; }
#else
    DIR *directory = opendir(path);
    if (directory == NULL) return NULL;
    errno = 0;
    struct dirent *entry;
    while ((entry = readdir(directory)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
        if (cs_file_list_append(&result, &length, &capacity, entry->d_name) != 0) {
            free(result); closedir(directory); return NULL;
        }
        errno = 0;
    }
    int read_error = errno;
    if (closedir(directory) != 0 || read_error != 0) { free(result); return NULL; }
#endif
    if (result == NULL) result = cs_duplicate_text("");
    if (result == NULL) return NULL;
    size_t encoded_length = strlen(result);
    char *marked = (char *)malloc(encoded_length + 2);
    if (marked == NULL) { free(result); return NULL; }
    marked[0] = (char)0x1c;
    memcpy(marked + 1, result, encoded_length + 1);
    free(result);
    return marked;
}

static size_t cs_utf8_character_count(const char *text) {
    size_t count = 0;
    for (const unsigned char *cursor = (const unsigned char *)text; *cursor != 0; cursor++) {
        if ((*cursor & 0xc0) != 0x80) count++;
    }
    return count;
}

static char *cs_utf8_slice(const char *text, size_t start, size_t end) {
    const unsigned char *bytes = (const unsigned char *)text;
    size_t byte_length = strlen(text), character = 0;
    size_t first = byte_length, last = byte_length;
    for (size_t index = 0; index < byte_length;) {
        if (character == start) first = index;
        if (character == end) { last = index; break; }
        unsigned char lead = bytes[index];
        size_t width = (lead & 0x80) == 0 ? 1 : (lead & 0xe0) == 0xc0 ? 2 : (lead & 0xf0) == 0xe0 ? 3 : (lead & 0xf8) == 0xf0 ? 4 : 1;
        index += width;
        if (index > byte_length) index = byte_length;
        character++;
    }
    if (start >= character && first == byte_length) first = byte_length;
    if (last == byte_length) last = byte_length;
    if (last < first) last = first;
    size_t output_length = last - first;
    char *result = (char *)malloc(output_length + 1);
    if (result == NULL) return NULL;
    memcpy(result, text + first, output_length);
    result[output_length] = '\0';
    return result;
}

int64_t cs_utf8_index_of(const char *text, const char *needle) {
    if (text == NULL || needle == NULL) return -1;
    const char *match = strstr(text, needle);
    if (match == NULL) return -1;
    size_t count = 0;
    const unsigned char *cursor = (const unsigned char *)text;
    const unsigned char *end = (const unsigned char *)match;
    while (cursor < end) {
        unsigned char lead = *cursor;
        size_t width = (lead & 0x80) == 0 ? 1 : (lead & 0xe0) == 0xc0 ? 2 : (lead & 0xf0) == 0xe0 ? 3 : (lead & 0xf8) == 0xf0 ? 4 : 1;
        cursor += width;
        if (cursor > end) cursor = end;
        count++;
    }
    return (int64_t)count;
}

char *cs_utf8_case_convert(const char *text, int uppercase) {
    if (text == NULL) return NULL;
    size_t length = strlen(text);
    char *result = (char *)malloc(length + 1);
    if (result == NULL) return NULL;
    for (size_t index = 0; index < length; index++) {
        unsigned char value = (unsigned char)text[index];
        if (value < 0x80) result[index] = (char)(uppercase ? toupper(value) : tolower(value));
        else result[index] = (char)value;
    }
    result[length] = '\0';
    return result;
}

char *cs_utf8_case_convert_owned(char *text, int uppercase) {
    char *result = cs_utf8_case_convert(text, uppercase);
    free(text);
    return result;
}
char *cs_utf8_substring_dynamic(const char *text, double start_value, double end_value);

char *cs_utf8_substring_dynamic_owned(char *text, double start, double end) {
    char *result = cs_utf8_substring_dynamic(text, start, end);
    free(text);
    return result;
}
int64_t cs_utf8_index_of_owned(char *text, char *needle) {
    int64_t result = cs_utf8_index_of(text, needle);
    free(text);
    free(needle);
    return result;
}
int64_t cs_utf8_index_of_receiver_owned(char *text, const char *needle) {
    int64_t result = cs_utf8_index_of(text, needle);
    free(text);
    return result;
}
int64_t cs_utf8_index_of_needle_owned(const char *text, char *needle) {
    int64_t result = cs_utf8_index_of(text, needle);
    free(needle);
    return result;
}

size_t cs_utf8_length(const char *text) { return text == NULL ? 0 : cs_utf8_character_count(text); }
double cs_utf8_length_owned(char *text) {
    if (text == NULL) return 0.0;
    size_t length = cs_utf8_length(text);
    free(text);
    return (double)length;
}
char *cs_utf8_character_at(const char *text, size_t index) {
    if (text == NULL) return NULL;
    return cs_utf8_slice(text, index, index + 1);
}

char *cs_utf8_character_at_dynamic(const char *text, double index) {
    if (!isfinite(index) || index < 0.0 || trunc(index) != index || index >= (double)SIZE_MAX) return NULL;
    return cs_utf8_character_at(text, (size_t)index);
}

char *cs_utf8_character_at_dynamic_owned(char *text, double index) {
    char *result = cs_utf8_character_at_dynamic(text, index);
    free(text);
    return result;
}
char *cs_utf8_substring_dynamic(const char *text, double start_value, double end_value) {
    if (text == NULL || !isfinite(start_value) || !isfinite(end_value) && !isnan(end_value)) return NULL;
    size_t count = cs_utf8_character_count(text);
    double start_number = trunc(start_value);
    double end_number = isnan(end_value) ? (double)count : trunc(end_value);
    if (start_number < 0) start_number += (double)count;
    if (end_number < 0) end_number += (double)count;
    if (start_number < 0) start_number = 0;
    if (end_number < 0) end_number = 0;
    if (start_number > (double)count) start_number = (double)count;
    if (end_number > (double)count) end_number = (double)count;
    size_t start = (size_t)start_number, end = (size_t)end_number;
    if (end < start) end = start;
    return cs_utf8_slice(text, start, end);
}

char *cs_utf8_substring(const char *text, size_t start, size_t end) {
    if (text == NULL) return NULL;
    size_t count = cs_utf8_character_count(text);
    if (start > count) start = count;
    if (end > count) end = count;
    return cs_utf8_slice(text, start, end);
}

char *cs_array_build(const char *const *items, size_t count);

char *cs_array_build_owned(char **items, size_t count) {
    char *result = cs_array_build((const char *const *)items, count);
    if (items != NULL) {
        for (size_t index = 0; index < count; index++) free(items[index]);
    }
    return result;
}

static size_t cs_array_count(const char *encoded) {
    if (encoded == NULL) return 0;
    if ((unsigned char)*encoded == 0x1b || (unsigned char)*encoded == 0x1c) encoded++;
    if (*encoded == '\0') return 0;
    size_t count = 1;
    for (const char *cursor = encoded; *cursor != '\0'; cursor++) {
        if (*cursor == '\x1d' && cursor[1] != '\0') { cursor++; continue; }
        if (*cursor == '\x1f') count++;
    }
    return count;
}
size_t cs_array_length(const char *encoded) { return cs_array_count(encoded); }
char *cs_array_get(const char *encoded, size_t wanted) {
    if (encoded == NULL || *encoded == '\0') return NULL;
    const char *cursor = encoded;
    if (wanted == 0 && ((unsigned char)*cursor == 0x1b || (unsigned char)*cursor == 0x1c)) cursor++;
    if (*cursor == '\0') return NULL;
    size_t index = 0;
    while (index < wanted) {
        if (*cursor == '\0') return NULL;
        if (*cursor == '\x1d' && cursor[1] != '\0') { cursor += 2; continue; }
        if (*cursor == '\x1f') index++;
        cursor++;
    }
    const char *start = cursor;
    while (*cursor != '\0') {
        if (*cursor == '\x1d' && cursor[1] != '\0') { cursor += 2; continue; }
        if (*cursor == '\x1f') break;
        cursor++;
    }
    size_t encoded_length = (size_t)(cursor - start);
    if (encoded_length == 1 && start[0] == '\x1e') return cs_duplicate_text("");
    char *result = (char *)malloc(encoded_length + 1);
    if (result == NULL) return NULL;
    size_t output_length = 0;
    for (const char *item = start; item < cursor; item++) {
        if (*item == '\x1d' && item + 1 < cursor) item++;
        result[output_length++] = *item;
    }
    result[output_length] = '\0';
    return result;
}

char *cs_array_to_display(const char *encoded) {
    if (encoded != NULL && (unsigned char)encoded[0] == 0x1c) return cs_duplicate_text(encoded + 1);
    if (encoded != NULL && (unsigned char)encoded[0] == 0x1b) encoded++;
    size_t count = cs_array_count(encoded);
    char **items = count == 0 ? NULL : (char **)calloc(count, sizeof(char *));
    if (count != 0 && items == NULL) return NULL;
    size_t total = 3;
    for (size_t index = 0; index < count; index++) {
        items[index] = cs_array_get(encoded, index);
        if (items[index] == NULL) {
            for (size_t cleanup = 0; cleanup < index; cleanup++) free(items[cleanup]);
            free(items);
            return NULL;
        }
        if ((unsigned char)items[index][0] == 0x1b) {
            char *nested_display = cs_array_to_display(items[index]);
            free(items[index]);
            items[index] = nested_display;
            if (items[index] == NULL) {
                for (size_t cleanup = 0; cleanup < index; cleanup++) free(items[cleanup]);
                free(items);
                return NULL;
            }
        }
        size_t length = strlen(items[index]);
        size_t separator = index == 0 ? 0u : 2u;
        if (separator > SIZE_MAX - total || length > SIZE_MAX - total - separator) {
            for (size_t cleanup = 0; cleanup <= index; cleanup++) free(items[cleanup]);
            free(items);
            return NULL;
        }
        total += separator + length;
    }
    char *result = (char *)malloc(total);
    if (result == NULL) {
        for (size_t index = 0; index < count; index++) free(items[index]);
        free(items);
        return NULL;
    }
    size_t offset = 0;
    result[offset++] = '[';
    for (size_t index = 0; index < count; index++) {
        if (index != 0) { result[offset++] = ','; result[offset++] = ' '; }
        size_t length = strlen(items[index]);
        memcpy(result + offset, items[index], length);
        offset += length;
        free(items[index]);
    }
    result[offset++] = ']';
    result[offset] = '\0';
    free(items);
    return result;
}

char *cs_array_to_display_owned(char *encoded) {
    char *result = cs_array_to_display(encoded);
    free(encoded);
    return result;
}

int64_t cs_array_index_of(const char *encoded, const char *needle) {
    if (needle == NULL) return -1;
    size_t count = cs_array_count(encoded);
    for (size_t index = 0; index < count; index++) {
        char *item = cs_array_get(encoded, index);
        if (item == NULL) continue;
        int matches = strcmp(item, needle) == 0;
        free(item);
        if (matches) return (int64_t)index;
    }
    return -1;
}
int32_t cs_array_contains(const char *encoded, const char *needle) { return cs_array_index_of(encoded, needle) >= 0; }

char *cs_array_get_dynamic(const char *encoded, double wanted) {
    if (!isfinite(wanted) || wanted < 0.0 || trunc(wanted) != wanted || wanted >= (double)SIZE_MAX) return NULL;
    return cs_array_get(encoded, (size_t)wanted);
}

char *cs_array_get_dynamic_owned(char *encoded, double wanted) {
    char *result = cs_array_get_dynamic(encoded, wanted);
    free(encoded);
    return result;
}

char *cs_array_mark_nested_owned(char *encoded) {
    if (encoded == NULL || (unsigned char)encoded[0] == 0x1b) return encoded;
    size_t length = strlen(encoded);
    if (length > SIZE_MAX - 2) { free(encoded); return NULL; }
    char *marked = (char *)malloc(length + 2);
    if (marked == NULL) { free(encoded); return NULL; }
    marked[0] = (char)0x1b;
    memcpy(marked + 1, encoded, length + 1);
    free(encoded);
    return marked;
}

char *cs_array_build(const char *const *items, size_t count) {
    size_t total = 1;
    for (size_t index = 0; index < count; index++) {
        if (items == NULL || items[index] == NULL) return NULL;
        size_t length = strlen(items[index]);
        size_t escaped_length = length == 0 ? 1u : length;
        if (length != 0) {
            for (const unsigned char *cursor = (const unsigned char *)items[index]; *cursor != 0; cursor++) {
                if (*cursor == 0x1b || *cursor == 0x1c || *cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) {
                    if (escaped_length == SIZE_MAX) return NULL;
                    escaped_length++;
                }
            }
        }
        size_t separator = index != 0 ? 1u : 0u;
        if (separator > SIZE_MAX - total || escaped_length > SIZE_MAX - total - separator) return NULL;
        total += escaped_length + separator;
    }
    char *result = (char *)malloc(total);
    if (result == NULL) return NULL;
    size_t offset = 0;
    for (size_t index = 0; index < count; index++) {
        if (index != 0) result[offset++] = '\x1f';
        const unsigned char *cursor = (const unsigned char *)items[index];
        if (*cursor == 0) {
            result[offset++] = '\x1e';
            continue;
        }
        while (*cursor != 0) {
            if (*cursor == 0x1b || *cursor == 0x1c || *cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) result[offset++] = '\x1d';
            result[offset++] = (char)*cursor++;
        }
    }
    result[offset] = '\0';
    return result;
}

static char *cs_array_insert(const char *encoded, const char *const *items, size_t count, int32_t prepend) {
    if (encoded == NULL || (count != 0 && items == NULL)) return NULL;
    size_t existing_count = cs_array_count(encoded);
    if (count > SIZE_MAX - existing_count) return NULL;
    size_t total_count = existing_count + count;
    char **combined = total_count == 0 ? NULL : (char **)calloc(total_count, sizeof(char *));
    if (total_count != 0 && combined == NULL) return NULL;
    size_t owned_start = prepend ? count : 0;
    size_t output_index = 0;
    if (prepend) {
        for (size_t index = 0; index < count; index++) {
            if (items[index] == NULL) { free(combined); return NULL; }
            combined[output_index++] = (char *)items[index];
        }
    }
    for (size_t index = 0; index < existing_count; index++) {
        combined[output_index] = cs_array_get(encoded, index);
        if (combined[output_index] == NULL) {
            for (size_t cleanup = owned_start; cleanup < output_index; cleanup++) free(combined[cleanup]);
            free(combined);
            return NULL;
        }
        output_index++;
    }
    if (!prepend) {
        for (size_t index = 0; index < count; index++) {
            if (items[index] == NULL) {
                for (size_t cleanup = owned_start; cleanup < output_index; cleanup++) free(combined[cleanup]);
                free(combined);
                return NULL;
            }
            combined[output_index++] = (char *)items[index];
        }
    }
    char *result = cs_array_build((const char *const *)combined, total_count);
    for (size_t index = owned_start; index < owned_start + existing_count; index++) free(combined[index]);
    free(combined);
    return result;
}

char *cs_array_append(const char *encoded, const char *const *items, size_t count) {
    return cs_array_insert(encoded, items, count, 0);
}

char *cs_array_prepend(const char *encoded, const char *const *items, size_t count) {
    return cs_array_insert(encoded, items, count, 1);
}

char *cs_array_remove(const char *encoded, int32_t from_start, char **updated) {
    if (encoded == NULL || updated == NULL) return NULL;
    size_t count = cs_array_count(encoded);
    if (count == 0) {
        char *empty = cs_duplicate_text("");
        char *null_value = cs_duplicate_text("null");
        if (empty == NULL || null_value == NULL) {
            free(empty);
            free(null_value);
            return NULL;
        }
        *updated = empty;
        return null_value;
    }
    size_t removed_index = from_start ? 0 : count - 1;
    char *removed = cs_array_get(encoded, removed_index);
    if (removed == NULL) return NULL;
    const size_t remaining = count - 1;
    char **items = remaining == 0 ? NULL : (char **)calloc(remaining, sizeof(char *));
    if (remaining != 0 && items == NULL) { free(removed); return NULL; }
    size_t output_index = 0;
    for (size_t index = 0; index < count; index++) {
        if (index == removed_index) continue;
        items[output_index] = cs_array_get(encoded, index);
        if (items[output_index] == NULL) {
            for (size_t cleanup = 0; cleanup < output_index; cleanup++) free(items[cleanup]);
            free(items); free(removed); return NULL;
        }
        output_index++;
    }
    *updated = cs_array_build((const char *const *)items, remaining);
    for (size_t index = 0; index < remaining; index++) free(items[index]);
    free(items);
    if (*updated == NULL) { free(removed); return NULL; }
    return removed;
}

double cs_array_insert_owned_ref(char **encoded, char **items, size_t count, int32_t prepend) {
    if (encoded == NULL || *encoded == NULL) return NAN;
    char *updated = cs_array_insert(*encoded, (const char *const *)items, count, prepend);
    if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
    if (updated == NULL) return NAN;
    free(*encoded);
    *encoded = updated;
    return (double)cs_array_length(*encoded);
}

char *cs_array_remove_owned_ref(char **encoded, int32_t from_start) {
    if (encoded == NULL || *encoded == NULL) return NULL;
    char *updated = NULL;
    char *removed = cs_array_remove(*encoded, from_start, &updated);
    if (removed == NULL || updated == NULL) {
        free(removed);
        free(updated);
        return NULL;
    }
    free(*encoded);
    *encoded = updated;
    return removed;
}

double cs_global_array_insert_owned_ref(const char *name, char **items, size_t count, int32_t prepend) {
    char *encoded = cs_global_get_array_owned(name);
    if (encoded == NULL) return NAN;
    double length = cs_array_insert_owned_ref(&encoded, items, count, prepend);
    if (!isfinite(length)) { free(encoded); return NAN; }
    cs_global_set_array(name, encoded);
    free(encoded);
    return length;
}

char *cs_global_array_remove_owned_ref(const char *name, int32_t from_start) {
    char *encoded = cs_global_get_array_owned(name);
    if (encoded == NULL) return NULL;
    char *removed = cs_array_remove_owned_ref(&encoded, from_start);
    if (removed == NULL) { free(encoded); return NULL; }
    cs_global_set_array(name, encoded);
    free(encoded);
    return removed;
}

char *cs_array_splice(const char *encoded, double start_value, double delete_value,
                      const char *const *inserted, size_t insert_count, char **updated);

char *cs_global_array_splice_owned_ref(const char *name, double start, double remove_count, char **items, size_t count) {
    char *encoded = cs_global_get_array_owned(name);
    if (encoded == NULL) {
        if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
        return NULL;
    }
    char *updated = NULL;
    char *removed = cs_array_splice(encoded, start, remove_count, (const char *const *)items, count, &updated);
    if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
    free(encoded);
    if (removed == NULL || updated == NULL) {
        free(removed);
        free(updated);
        return NULL;
    }
    cs_global_set_array(name, updated);
    free(updated);
    return removed;
}

static size_t cs_array_normalize_position(double value, size_t count) {
    if (value < 0.0) {
        double distance = -value;
        if (distance >= (double)count) return 0;
        return count - (size_t)distance;
    }
    if (value >= (double)count) return count;
    return (size_t)value;
}

char *cs_array_slice(const char *encoded, double start_value, double end_value) {
    if (encoded == NULL || !isfinite(start_value) || trunc(start_value) != start_value ||
        fabs(start_value) >= (double)SIZE_MAX) return NULL;
    if (!isnan(end_value) && (!isfinite(end_value) || trunc(end_value) != end_value ||
        fabs(end_value) >= (double)SIZE_MAX)) return NULL;
    size_t count = cs_array_count(encoded);
    size_t start = cs_array_normalize_position(start_value, count);
    size_t end = isnan(end_value) ? count : cs_array_normalize_position(end_value, count);
    if (end < start) end = start;
    size_t length = end - start;
    char **items = length == 0 ? NULL : (char **)calloc(length, sizeof(char *));
    if (length != 0 && items == NULL) return NULL;
    for (size_t index = 0; index < length; index++) {
        items[index] = cs_array_get(encoded, start + index);
        if (items[index] == NULL) {
            for (size_t cleanup = 0; cleanup < index; cleanup++) free(items[cleanup]);
            free(items);
            return NULL;
        }
    }
    char *result = cs_array_build((const char *const *)items, length);
    for (size_t index = 0; index < length; index++) free(items[index]);
    free(items);
    return result;
}

char *cs_array_slice_owned(char *encoded, double start, double end) {
    char *result = cs_array_slice(encoded, start, end);
    free(encoded);
    return result;
}

double cs_array_length_owned(char *encoded) {
    double result = (double)cs_array_length(encoded);
    free(encoded);
    return result;
}

double cs_array_index_of_owned(char *encoded, char *needle) {
    double result = (double)cs_array_index_of(encoded, needle);
    free(encoded);
    free(needle);
    return result;
}

double cs_array_index_of_receiver_owned(char *encoded, const char *needle) {
    double result = (double)cs_array_index_of(encoded, needle);
    free(encoded);
    return result;
}

double cs_array_index_of_needle_owned(const char *encoded, char *needle) {
    double result = (double)cs_array_index_of(encoded, needle);
    free(needle);
    return result;
}

int32_t cs_array_contains_owned(char *encoded, char *needle) {
    int32_t result = cs_array_contains(encoded, needle);
    free(encoded);
    free(needle);
    return result;
}

int32_t cs_array_contains_receiver_owned(char *encoded, const char *needle) {
    int32_t result = cs_array_contains(encoded, needle);
    free(encoded);
    return result;
}

int32_t cs_array_contains_needle_owned(const char *encoded, char *needle) {
    int32_t result = cs_array_contains(encoded, needle);
    free(needle);
    return result;
}

char *cs_array_append_owned(char *encoded, char **items, size_t count) {
    char *result = cs_array_append(encoded, (const char *const *)items, count);
    free(encoded);
    if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
    return result;
}

char *cs_array_prepend_owned(char *encoded, char **items, size_t count) {
    char *result = cs_array_prepend(encoded, (const char *const *)items, count);
    free(encoded);
    if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
    return result;
}

char *cs_array_splice(const char *encoded, double start_value, double delete_value,
                      const char *const *inserted, size_t insert_count, char **updated) {
    if (encoded == NULL || updated == NULL || !isfinite(start_value) || !isfinite(delete_value) ||
        trunc(start_value) != start_value || trunc(delete_value) != delete_value ||
        fabs(start_value) >= (double)SIZE_MAX || delete_value < 0.0 || delete_value >= (double)SIZE_MAX) return NULL;
    size_t count = cs_array_count(encoded);
    size_t start = cs_array_normalize_position(start_value, count);
    size_t remove_count = (size_t)delete_value;
    if (remove_count > count - start) remove_count = count - start;
    if (insert_count > SIZE_MAX - (count - remove_count)) return NULL;
    size_t removed_count = remove_count;
    char **removed_items = removed_count == 0 ? NULL : (char **)calloc(removed_count, sizeof(char *));
    if (removed_count != 0 && removed_items == NULL) return NULL;
    for (size_t index = 0; index < removed_count; index++) {
        removed_items[index] = cs_array_get(encoded, start + index);
        if (removed_items[index] == NULL) {
            for (size_t cleanup = 0; cleanup < index; cleanup++) free(removed_items[cleanup]);
            free(removed_items);
            return NULL;
        }
    }
    char *removed = cs_array_build((const char *const *)removed_items, removed_count);
    for (size_t index = 0; index < removed_count; index++) free(removed_items[index]);
    free(removed_items);
    if (removed == NULL) return NULL;

    size_t updated_count = count - remove_count + insert_count;
    char **updated_items = updated_count == 0 ? NULL : (char **)calloc(updated_count, sizeof(char *));
    if (updated_count != 0 && updated_items == NULL) { free(removed); return NULL; }
    size_t output_index = 0;
    for (size_t index = 0; index < start; index++) {
        updated_items[output_index] = cs_array_get(encoded, index);
        if (updated_items[output_index++] == NULL) goto splice_failure;
    }
    for (size_t index = 0; index < insert_count; index++) {
        if (inserted == NULL || inserted[index] == NULL) goto splice_failure;
        updated_items[output_index] = cs_duplicate_text(inserted[index]);
        if (updated_items[output_index++] == NULL) goto splice_failure;
    }
    for (size_t index = start + remove_count; index < count; index++) {
        updated_items[output_index] = cs_array_get(encoded, index);
        if (updated_items[output_index++] == NULL) goto splice_failure;
    }
    *updated = cs_array_build((const char *const *)updated_items, updated_count);
    for (size_t index = 0; index < updated_count; index++) free(updated_items[index]);
    free(updated_items);
    if (*updated == NULL) { free(removed); return NULL; }
    return removed;

splice_failure:
    for (size_t index = 0; index < output_index; index++) free(updated_items[index]);
    free(updated_items);
    free(removed);
    return NULL;
}

int32_t cs_file_is_dir(const char *path) {
    if (path == NULL) return 0;
#ifdef _WIN32
    int length = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (length <= 0) return 0;
    wchar_t *wide = (wchar_t *)calloc((size_t)length, sizeof(wchar_t));
    if (wide == NULL) return 0;
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, length) <= 0) { free(wide); return 0; }
    DWORD attributes = GetFileAttributesW(wide);
    free(wide);
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
#else
    struct stat info;
    return stat(path, &info) == 0 && S_ISDIR(info.st_mode);
#endif
}

int32_t cs_file_is_dir_owned_path(char *path) {
    if (path == NULL) return 0;
    int32_t result = cs_file_is_dir(path);
    free(path);
    return result;
}

static int cs_append_key(char **buffer, size_t *length, size_t *capacity, const char *key) {
    size_t key_length = strlen(key);
    size_t encoded_length = key_length == 0 ? 1u : key_length;
    for (const unsigned char *cursor = (const unsigned char *)key; *cursor != 0; cursor++) {
        if (*cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) {
            if (encoded_length == SIZE_MAX) return -1;
            encoded_length++;
        }
    }
    size_t separator = *length != 0 ? 1u : 0u;
    if (*length > SIZE_MAX - separator - 1 ||
        encoded_length > SIZE_MAX - *length - separator - 1) return -1;
    size_t needed = *length + separator + encoded_length + 1;
    if (needed > *capacity) {
        size_t next = *capacity == 0 ? 128 : *capacity;
        while (next < needed) {
            if (next > SIZE_MAX / 2) { next = needed; break; }
            next *= 2;
        }
        char *resized = (char *)realloc(*buffer, next);
        if (resized == NULL) return -1;
        *buffer = resized; *capacity = next;
    }
    if (separator != 0) (*buffer)[(*length)++] = '\x1f';
    if (key_length == 0) {
        (*buffer)[(*length)++] = '\x1e';
    } else {
        for (const unsigned char *cursor = (const unsigned char *)key; *cursor != 0; cursor++) {
            if (*cursor == 0x1d || *cursor == 0x1e || *cursor == 0x1f) (*buffer)[(*length)++] = '\x1d';
            (*buffer)[(*length)++] = (char)*cursor;
        }
    }
    (*buffer)[*length] = '\0';
    return 0;
}

#ifdef _WIN32
char *cs_array_splice_owned_ref(char **encoded, double start, double remove_count, char **items, size_t count) {
    if (encoded == NULL || *encoded == NULL) return NULL;
    char *updated = NULL;
    char *removed = cs_array_splice(*encoded, start, remove_count, (const char *const *)items, count, &updated);
    if (items != NULL) for (size_t index = 0; index < count; index++) free(items[index]);
    if (removed == NULL || updated == NULL) {
        free(removed);
        free(updated);
        return NULL;
    }
    free(*encoded);
    *encoded = updated;
    return removed;
}


char *cs_get_key(void) {
    if (GetForegroundWindow() != GetConsoleWindow()) return cs_duplicate_text("");
    static const struct { int code; const char *name; } keys[] = {
        {VK_UP,"up"},{VK_DOWN,"down"},{VK_LEFT,"left"},{VK_RIGHT,"right"},
        {VK_RETURN,"enter"},{VK_ESCAPE,"esc"},{VK_SPACE,"space"},{VK_BACK,"backspace"},
        {VK_TAB,"tab"},{VK_SHIFT,"shift"},{VK_CONTROL,"ctrl"},{VK_MENU,"alt"}
    };
    char *result = NULL; size_t length = 0, capacity = 0;
    for (size_t index = 0; index < sizeof(keys)/sizeof(keys[0]); index++) {
        if ((GetAsyncKeyState(keys[index].code) & 0x8000) != 0 && cs_append_key(&result, &length, &capacity, keys[index].name) != 0) { free(result); return NULL; }
    }
    for (int key = 'A'; key <= 'Z'; key++) {
        if ((GetAsyncKeyState(key) & 0x8000) != 0) {
            char name[2] = {(char)(key + ('a' - 'A')), '\0'};
            if (cs_append_key(&result, &length, &capacity, name) != 0) { free(result); return NULL; }
        }
    }
    if (result == NULL) return cs_duplicate_text("");
    return result;
}
#else
char *cs_get_key(void) {
    if (!cs_isatty(STDIN_FILENO)) return cs_duplicate_text("");
    if (!cs_terminal_raw) {
        if (tcgetattr(STDIN_FILENO, &cs_original_terminal) != 0) return cs_duplicate_text("");
        struct termios raw = cs_original_terminal;
        raw.c_lflag &= (tcflag_t)~(ICANON | ECHO);
        raw.c_cc[VMIN] = 0; raw.c_cc[VTIME] = 0;
        if (tcsetattr(STDIN_FILENO, TCSAFLUSH, &raw) != 0) return cs_duplicate_text("");
        cs_terminal_raw = 1;
    }
    char input[64]; size_t input_length = 0;
    for (;;) {
        fd_set read_set; FD_ZERO(&read_set); FD_SET(STDIN_FILENO, &read_set);
        struct timeval timeout = {0, 0};
        int ready = select(STDIN_FILENO + 1, &read_set, NULL, NULL, &timeout);
        if (ready <= 0) break;
        ssize_t count = read(STDIN_FILENO, input + input_length, sizeof(input) - input_length);
        if (count <= 0) break;
        input_length += (size_t)count;
        if (input_length == sizeof(input)) break;
    }
    char *result = NULL; size_t length = 0, capacity = 0;
    for (size_t index = 0; index < input_length; index++) {
        const char *name = NULL; char single[2] = {0,0};
        unsigned char key = (unsigned char)input[index];
        if (key == 0x1b && index + 2 < input_length && input[index + 1] == '[') {
            switch (input[index + 2]) { case 'A': name="up"; break; case 'B': name="down"; break; case 'C': name="right"; break; case 'D': name="left"; break; default: break; }
            index += 2;
        } else if (key == '\r' || key == '\n') name = "enter";
        else if (key == 0x1b) name = "esc";
        else if (key == ' ') name = "space";
        else if (key == 0x7f || key == 0x08) name = "backspace";
        else if (key == '\t') name = "tab";
        else if (key >= 'A' && key <= 'Z') { single[0] = (char)(key + ('a' - 'A')); name = single; }
        else if (key >= 'a' && key <= 'z') { single[0] = (char)key; name = single; }
        if (name != NULL && cs_append_key(&result, &length, &capacity, name) != 0) { free(result); return NULL; }
    }
    if (result == NULL) return cs_duplicate_text("");
    return result;
}
#endif

double cs_string_to_number(const char *text) {
    if (text == NULL) cs_runtime_fail("stringToNumber received null");
    errno = 0;
    char *end = NULL;
    double value = strtod(text, &end);
    if (end == text || errno == ERANGE || !isfinite(value)) cs_runtime_fail("stringToNumber could not parse the supplied value");
    while (*end != 0 && isspace((unsigned char)*end)) end++;
    if (*end != 0) cs_runtime_fail("stringToNumber could not parse the supplied value");
    return value;
}

double cs_hex_to_number(const char *text) {
    if (text == NULL || *text == '\0' || *text == '-') return NAN;
    char *end = NULL;
    unsigned long long value = strtoull(text, &end, 16);
    if (end == text || *end != '\0') return NAN;
    return (double)value;
}

char *cs_number_to_hex(double value) {
    if (!isfinite(value) || value < 0.0 || floor(value) != value || value >= 18446744073709551616.0) {
        cs_runtime_fail("numberToHexString expects a non-negative whole number");
    }
    char buffer[32];
    int written = snprintf(buffer, sizeof(buffer), "%llx", (unsigned long long)value);
    if (written < 0 || (size_t)written >= sizeof(buffer)) cs_runtime_fail("numberToHexString failed");
    size_t length = (size_t)written;
    char *result = (char *)malloc(length + 1);
    if (result == NULL) cs_runtime_fail("numberToHexString failed");
    memcpy(result, buffer, length + 1);
    return result;
}

char *cs_file_read_text(const char *path) {
    if (path == NULL) { return NULL; }
    FILE *stream = fopen(path, "rb");
    if (stream == NULL) { return NULL; }
    if (fseek(stream, 0, SEEK_END) != 0) { fclose(stream); return NULL; }
    long length = ftell(stream);
    if (length < 0 || (unsigned long long)length >= (unsigned long long)SIZE_MAX) {
        fclose(stream);
        return NULL;
    }
    if (fseek(stream, 0, SEEK_SET) != 0) { fclose(stream); return NULL; }
    char *contents = (char *)malloc((size_t)length + 1);
    if (contents == NULL) { fclose(stream); return NULL; }
    size_t received = fread(contents, 1, (size_t)length, stream);
    int failed = ferror(stream);
    int close_failed = fclose(stream) != 0;
    if (failed || close_failed || received != (size_t)length) {
        free(contents);
        return NULL;
    }
    contents[received] = '\0';
    return contents;
}

char *cs_file_read_text_checked(const char *path) {
    char *contents = cs_file_read_text(path);
    if (contents == NULL) cs_runtime_fail("file.read failed");
    return contents;
}

char *cs_file_read_checked_owned_path(char *path) {
    if (path == NULL) cs_runtime_fail("file.read path is null");
    char *contents = cs_file_read_text(path);
    free(path);
    if (contents == NULL) cs_runtime_fail("file.read failed");
    return contents;
}

char *cs_file_read_owned_path(char *path) {
    return cs_file_read_checked_owned_path(path);
}

char *cs_number_to_string(double value) {
    char buffer[128];
    int length = snprintf(buffer, sizeof(buffer), "%.17g", value);
    if (length < 0 || (size_t)length >= sizeof(buffer)) cs_runtime_fail("numberToString failed");
    char *result = (char *)malloc((size_t)length + 1);
    if (result == NULL) cs_runtime_fail("numberToString failed");
    memcpy(result, buffer, (size_t)length + 1);
    return result;
}

int32_t cs_sleep_milliseconds(double milliseconds) {
    if (!isfinite(milliseconds) || milliseconds < 0.0 ||
        milliseconds > 4294967295.0 || trunc(milliseconds) != milliseconds) {
        cs_runtime_fail("time.sleep expects a non-negative whole number of milliseconds that fits in 32 bits");
    }
#ifdef _WIN32
    Sleep((DWORD)milliseconds);
#else
    struct timespec remaining = {
        .tv_sec = (time_t)(milliseconds / 1000.0),
        .tv_nsec = (long)fmod(milliseconds, 1000.0) * 1000000L
    };
    while (nanosleep(&remaining, &remaining) != 0) {
        if (errno != EINTR) cs_runtime_fail("time.sleep failed");
    }
#endif
    return 0;
}

char *cs_native_call(uint32_t operation, const char *argument1, const char *argument2, const char *argument3) {
    if (operation == 19) {
        const char *value = argument1 == NULL ? NULL : getenv(argument1);
        if (value == NULL) cs_runtime_fail("env.get could not find the requested variable");
        return cs_duplicate_text(value);
    }
    if (operation == 9) {
        return cs_list_input(argument1);
    }
    if (operation == 17) {
        char *result = cs_file_list(argument1);
        if (result == NULL) cs_runtime_fail("file.list failed");
        return result;
    }
    if (operation == 18) return cs_get_key();
    if (operation == 20 || operation == 21) {
        if (fputs(operation == 20 ? "\x1b[?25l" : "\x1b[?25h", stdout) == EOF || fflush(stdout) != 0) return NULL;
        return cs_duplicate_text("");
    }
    if (operation == 12) {
        if (cs_write_styled(stdout, argument1) != 0 || fputs(" ", stdout) == EOF || fflush(stdout) != 0) return NULL;
        return cs_stdin_read();
    }
    if (operation == 13) {
        if (cs_isatty(cs_stdout_fd()) && fputs("\x1b[2J\x1b[H", stdout) == EOF) return NULL;
        return cs_duplicate_text("");
    }
    if (operation == 15 || operation == 16) {
        FILE *stream = stderr;
        const char *prefix = operation == 15 ? "Warning: " : "Info: ";
        if (fputs(prefix, stream) == EOF || cs_write_styled(stream, argument1) != 0 || fputc('\n', stream) == EOF) return NULL;
        return cs_duplicate_text("");
    }
    if (operation == 14) {
        unsigned int columns = 0, rows = 0;
#ifdef _WIN32
        CONSOLE_SCREEN_BUFFER_INFO info;
        HANDLE output = GetStdHandle(STD_OUTPUT_HANDLE);
        if (output != INVALID_HANDLE_VALUE && GetConsoleScreenBufferInfo(output, &info)) {
            columns = (unsigned int)(info.srWindow.Right - info.srWindow.Left + 1);
            rows = (unsigned int)(info.srWindow.Bottom - info.srWindow.Top + 1);
        }
#else
        struct winsize size;
        memset(&size, 0, sizeof(size));
        if (ioctl(STDOUT_FILENO, TIOCGWINSZ, &size) == 0) {
            columns = (unsigned int)size.ws_col;
            rows = (unsigned int)size.ws_row;
        }
#endif
        char result[64];
        if (strcmp(argument1, "x") == 0) snprintf(result, sizeof(result), "%u", columns);
        else if (strcmp(argument1, "y") == 0) snprintf(result, sizeof(result), "%u", rows);
        else if (argument1[0] == '\0') snprintf(result, sizeof(result), "%ux%u", columns, rows);
        else return NULL;
        return cs_duplicate_text(result);
    }
    if (operation == 10) {
        if (cs_isatty(cs_stdout_fd()) && fputs("\x1b[2J\x1b[H", stdout) == EOF) return NULL;
        return cs_duplicate_text(argument1);
    }

    if (operation == 1) {
#ifdef _WIN32
        SYSTEM_INFO info;
        char hostname[MAX_COMPUTERNAME_LENGTH + 1] = "unknown";
        DWORD hostname_length = (DWORD)sizeof(hostname);
        GetNativeSystemInfo(&info);
        GetComputerNameA(hostname, &hostname_length);
        char output[512];
        snprintf(output, sizeof(output), "OS: Windows\nArchitecture: %s\nProcessors: %lu\nComputer: %s",
                 info.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_AMD64 ? "x64" :
                 info.wProcessorArchitecture == PROCESSOR_ARCHITECTURE_ARM64 ? "ARM64" : "x86",
                 (unsigned long)info.dwNumberOfProcessors, hostname);
        return cs_duplicate_text(output);
#else
        struct utsname info;
        if (uname(&info) != 0) return NULL;
        char output[1024];
        long processors = sysconf(_SC_NPROCESSORS_ONLN);
        snprintf(output, sizeof(output), "OS: %s\nRelease: %s\nVersion: %s\nArchitecture: %s\nProcessors: %ld\nHostname: %s",
                 info.sysname, info.release, info.version, info.machine, processors > 0 ? processors : 0L, info.nodename);
        return cs_duplicate_text(output);
#endif
    }

    if (operation == 2) {
#ifdef _WIN32
        CONSOLE_SCREEN_BUFFER_INFO info;
        HANDLE output = GetStdHandle(STD_OUTPUT_HANDLE);
        char result[256];
        if (output == INVALID_HANDLE_VALUE || !GetConsoleScreenBufferInfo(output, &info))
            return cs_duplicate_text("interactive: false\ncolumns: 0\nrows: 0");
        snprintf(result, sizeof(result), "interactive: true\ncolumns: %d\nrows: %d",
                 (int)(info.srWindow.Right - info.srWindow.Left + 1),
                 (int)(info.srWindow.Bottom - info.srWindow.Top + 1));
        return cs_duplicate_text(result);
#else
        struct winsize size;
        char result[512];
        int interactive = isatty(STDOUT_FILENO);
        memset(&size, 0, sizeof(size));
        if (ioctl(STDOUT_FILENO, TIOCGWINSZ, &size) != 0) memset(&size, 0, sizeof(size));
        snprintf(result, sizeof(result), "interactive: %s\ncolumns: %u\nrows: %u\nTERM: %s",
                 interactive ? "true" : "false", (unsigned int)size.ws_col,
                 (unsigned int)size.ws_row, getenv("TERM") != NULL ? getenv("TERM") : "");
        return cs_duplicate_text(result);
#endif
    }

    if (operation == 3) {
#ifdef _WIN32
        HANDLE directory = CreateFileA(argument1, FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS, NULL);
        if (directory == INVALID_HANDLE_VALUE) return NULL;
        unsigned char buffer[4096];
        DWORD received = 0;
        BOOL ok = ReadDirectoryChangesW(directory, buffer, sizeof(buffer), TRUE,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_SIZE |
            FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_CREATION,
            &received, NULL, NULL);
        CloseHandle(directory);
        if (!ok || received == 0) return NULL;
        FILE_NOTIFY_INFORMATION *event = (FILE_NOTIFY_INFORMATION *)buffer;
        const char *kind = event->Action == FILE_ACTION_ADDED ? "created" :
            event->Action == FILE_ACTION_REMOVED ? "deleted" :
            event->Action == FILE_ACTION_RENAMED_OLD_NAME || event->Action == FILE_ACTION_RENAMED_NEW_NAME ? "renamed" : "modified";
        return cs_duplicate_text(kind);
#elif defined(__APPLE__)
        int directory = open(argument1, O_RDONLY);
        if (directory < 0) return NULL;
        int watcher = kqueue();
        if (watcher < 0) { close(directory); return NULL; }
        struct kevent change;
        EV_SET(&change, (uintptr_t)directory, EVFILT_VNODE, EV_ADD | EV_CLEAR,
               NOTE_WRITE | NOTE_DELETE | NOTE_RENAME | NOTE_ATTRIB, 0, NULL);
        if (kevent(watcher, &change, 1, NULL, 0, NULL) < 0) {
            close(watcher); close(directory); return NULL;
        }
        struct kevent event;
        int count;
        do { count = kevent(watcher, NULL, 0, &event, 1, NULL); } while (count < 0 && errno == EINTR);
        close(watcher);
        close(directory);
        if (count <= 0) return NULL;
        const char *kind = (event.fflags & NOTE_DELETE) ? "deleted" :
            (event.fflags & NOTE_RENAME) ? "renamed" : "modified";
        return cs_duplicate_text(kind);
#elif defined(__linux__)
        int watcher = inotify_init1(0);
        if (watcher < 0) return NULL;
        int watch = inotify_add_watch(watcher, argument1, IN_CREATE | IN_MODIFY | IN_DELETE | IN_MOVED_FROM | IN_MOVED_TO | IN_ATTRIB);
        if (watch < 0) { close(watcher); return NULL; }
        unsigned char buffer[sizeof(struct inotify_event) + NAME_MAX + 1];
        ssize_t count;
        do { count = read(watcher, buffer, sizeof(buffer)); } while (count < 0 && errno == EINTR);
        inotify_rm_watch(watcher, watch);
        close(watcher);
        if (count < (ssize_t)sizeof(struct inotify_event)) return NULL;
        struct inotify_event *event = (struct inotify_event *)buffer;
        const char *kind = (event->mask & (IN_DELETE | IN_MOVED_FROM)) ? "deleted" :
            (event->mask & (IN_CREATE | IN_MOVED_TO)) ? "created" : "modified";
        return cs_duplicate_text(kind);
#else
        return NULL;
#endif
    }

    if (operation == 4 || operation == 5) {
        char *end = NULL;
        unsigned long baud = strtoul(argument2, &end, 10);
        if (end == argument2 || *end != '\0' || baud == 0) return NULL;
        unsigned long maximum = 0;
        if (operation == 4) {
            maximum = strtoul(argument3, &end, 10);
            if (end == argument3 || *end != '\0' || maximum == 0 || maximum > 1048576UL) return NULL;
        }
#ifdef _WIN32
        HANDLE port = CreateFileA(argument1, GENERIC_READ | GENERIC_WRITE, 0, NULL, OPEN_EXISTING, 0, NULL);
        if (port == INVALID_HANDLE_VALUE) return NULL;
        DCB settings;
        ZeroMemory(&settings, sizeof(settings)); settings.DCBlength = sizeof(settings);
        if (!GetCommState(port, &settings)) { CloseHandle(port); return NULL; }
        settings.BaudRate = cs_serial_speed((unsigned int)baud);
        settings.ByteSize = 8; settings.Parity = NOPARITY; settings.StopBits = ONESTOPBIT;
        if (!SetCommState(port, &settings)) { CloseHandle(port); return NULL; }
        if (operation == 5) {
            DWORD written = 0; BOOL ok = WriteFile(port, argument3, (DWORD)strlen(argument3), &written, NULL);
            CloseHandle(port);
            return ok && written == strlen(argument3) ? cs_duplicate_text("written") : NULL;
        }
        char *data = (char *)calloc(maximum + 1, 1); if (data == NULL) { CloseHandle(port); return NULL; }
        DWORD received = 0; BOOL ok = ReadFile(port, data, (DWORD)maximum, &received, NULL);
        CloseHandle(port); if (!ok) { free(data); return NULL; } data[received] = '\0'; return data;
#else
        speed_t speed = cs_serial_speed((unsigned int)baud);
        if (speed == 0) return NULL;
        int port = open(argument1, O_RDWR | O_NOCTTY);
        if (port < 0) return NULL;
        struct termios settings;
        if (tcgetattr(port, &settings) != 0) { close(port); return NULL; }
        settings.c_iflag = 0; settings.c_oflag = 0; settings.c_lflag = 0;
        settings.c_cflag &= ~(CSIZE | PARENB | CSTOPB); settings.c_cflag |= CS8 | CLOCAL | CREAD;
        cfsetispeed(&settings, speed); cfsetospeed(&settings, speed);
        settings.c_cc[VMIN] = 0; settings.c_cc[VTIME] = 10;
        if (tcsetattr(port, TCSANOW, &settings) != 0) { close(port); return NULL; }
        if (operation == 5) {
            size_t length = strlen(argument3), sent = 0;
            while (sent < length) { ssize_t amount = write(port, argument3 + sent, length - sent); if (amount < 0 && errno == EINTR) continue; if (amount <= 0) { close(port); return NULL; } sent += (size_t)amount; }
            close(port); return cs_duplicate_text("written");
        }
        char *data = (char *)calloc(maximum + 1, 1); if (data == NULL) { close(port); return NULL; }
        ssize_t received; do { received = read(port, data, maximum); } while (received < 0 && errno == EINTR);
        close(port); if (received < 0) { free(data); return NULL; } data[received] = '\0'; return data;
#endif
    }

    if (operation == 6) {
#ifdef _WIN32
        BLUETOOTH_DEVICE_SEARCH_PARAMS search;
        BLUETOOTH_DEVICE_INFO device;
        ZeroMemory(&search, sizeof(search)); search.dwSize = sizeof(search);
        search.fReturnAuthenticated = TRUE; search.fReturnRemembered = TRUE;
        search.fReturnUnknown = TRUE; search.fReturnConnected = TRUE;
        search.fIssueInquiry = TRUE; search.cTimeoutMultiplier = 2;
        ZeroMemory(&device, sizeof(device)); device.dwSize = sizeof(device);
        HBLUETOOTH_DEVICE_FIND found = BluetoothFindFirstDevice(&search, &device);
        char *result = (char *)calloc(16384, 1); if (result == NULL) return NULL;
        if (found == NULL) return result;
        do {
            char line[512];
            char device_name[256] = "";
            WideCharToMultiByte(CP_UTF8, 0, device.szName, -1, device_name, (int)sizeof(device_name), NULL, NULL);
            snprintf(line, sizeof(line), "%s (%02X:%02X:%02X:%02X:%02X:%02X)\n", device_name,
                     device.Address.rgBytes[5], device.Address.rgBytes[4], device.Address.rgBytes[3],
                     device.Address.rgBytes[2], device.Address.rgBytes[1], device.Address.rgBytes[0]);
            if (strlen(result) + strlen(line) + 1 < 16384) strcat(result, line);
            ZeroMemory(&device, sizeof(device)); device.dwSize = sizeof(device);
        } while (BluetoothFindNextDevice(found, &device));
        BluetoothFindDeviceClose(found); return result;
#elif defined(__APPLE__)
        FILE *devices = popen("system_profiler SPBluetoothDataType -detailLevel mini 2>/dev/null", "r");
        if (devices == NULL) return NULL;
        char *result = (char *)calloc(16384, 1); if (result == NULL) { pclose(devices); return NULL; }
        size_t used = 0;
        while (used < 16000 && fgets(result + used, (int)(16384 - used), devices) != NULL) used = strlen(result);
        int status = pclose(devices);
        if (status != 0 && used == 0) { free(result); return NULL; }
        return result;
#else
        FILE *devices = popen("bluetoothctl --timeout 8 scan on >/dev/null 2>&1; bluetoothctl devices", "r");
        if (devices == NULL) return NULL;
        char *result = (char *)calloc(16384, 1); if (result == NULL) { pclose(devices); return NULL; }
        size_t used = 0;
        while (used < 16000 && fgets(result + used, (int)(16384 - used), devices) != NULL) used = strlen(result);
        int status = pclose(devices);
        if (status != 0 && used == 0) { free(result); return NULL; }
        return result;
#endif
    }

    if (operation == 8) {
#ifdef _WIN32
        char compact_address[13];
        size_t address_length = 0;
        for (const char *character = argument1; *character != '\0'; character++) {
            if (*character == ':' || *character == '-') continue;
            if (!isxdigit((unsigned char)*character) || address_length >= 12) return NULL;
            compact_address[address_length++] = *character;
        }
        compact_address[address_length] = '\0';
        if (address_length != 12) return NULL;
        BLUETOOTH_ADDRESS requested_address;
        ZeroMemory(&requested_address, sizeof(requested_address));
        for (size_t byte = 0; byte < 6; byte++) {
            char pair[3] = {compact_address[byte * 2], compact_address[byte * 2 + 1], '\0'};
            requested_address.rgBytes[5 - byte] = (BYTE)strtoul(pair, NULL, 16);
        }
        BLUETOOTH_DEVICE_SEARCH_PARAMS search;
        BLUETOOTH_DEVICE_INFO device;
        ZeroMemory(&search, sizeof(search)); search.dwSize = sizeof(search);
        search.fReturnAuthenticated = TRUE; search.fReturnRemembered = TRUE;
        search.fReturnUnknown = TRUE; search.fReturnConnected = TRUE;
        ZeroMemory(&device, sizeof(device)); device.dwSize = sizeof(device);
        HBLUETOOTH_DEVICE_FIND found = BluetoothFindFirstDevice(&search, &device);
        if (found == NULL) return NULL;
        DWORD status = ERROR_NOT_FOUND;
        do {
            if (device.Address.ullLong == requested_address.ullLong) {
                status = BluetoothAuthenticateDevice(NULL, NULL, &device, NULL, MITMProtectionNotRequired);
                break;
            }
            ZeroMemory(&device, sizeof(device)); device.dwSize = sizeof(device);
        } while (BluetoothFindNextDevice(found, &device));
        BluetoothFindDeviceClose(found);
        return status == ERROR_SUCCESS ? cs_duplicate_text("paired") : NULL;
#elif defined(__APPLE__)
        (void)argument1;
        return NULL;
#else
        pid_t child = -1;
        char *const arguments[] = {"bluetoothctl", "pair", (char *)argument1, NULL};
        if (posix_spawnp(&child, "bluetoothctl", NULL, NULL, arguments, environ) != 0) return NULL;
        int status = 0;
        if (waitpid(child, &status, 0) < 0 || !WIFEXITED(status) || WEXITSTATUS(status) != 0) return NULL;
        return cs_duplicate_text("paired");
#endif
    }

    if (operation == 7) {
#ifdef _WIN32
        if (strcmp(argument1, "interrupt") != 0 && strcmp(argument1, "break") != 0) return NULL;
        if (!SetConsoleCtrlHandler(cs_console_signal_handler, TRUE)) return NULL;
        InterlockedExchange(&cs_console_signal_received, 0);
        while (InterlockedCompareExchange(&cs_console_signal_received, 0, 0) == 0) Sleep(100);
        SetConsoleCtrlHandler(cs_console_signal_handler, FALSE);
        return cs_duplicate_text(argument1);
#else
        int signal_number = cs_signal_number(argument1);
        if (signal_number == 0) return NULL;
        struct sigaction action;
        sigset_t blocked_signals, previous_mask, wait_mask;
        sigemptyset(&blocked_signals); sigaddset(&blocked_signals, signal_number);
        if (sigprocmask(SIG_BLOCK, &blocked_signals, &previous_mask) != 0) return NULL;
        memset(&action, 0, sizeof(action)); action.sa_handler = cs_signal_handler; sigemptyset(&action.sa_mask);
        if (sigaction(signal_number, &action, NULL) != 0) {
            sigprocmask(SIG_SETMASK, &previous_mask, NULL);
            return NULL;
        }
        cs_received_signal = 0;
        wait_mask = previous_mask; sigdelset(&wait_mask, signal_number);
        while (cs_received_signal == 0) sigsuspend(&wait_mask);
        sigprocmask(SIG_SETMASK, &previous_mask, NULL);
        return cs_duplicate_text(argument1);
#endif
    }
    return NULL;
}

char *cs_input_prompt(const char *prompt) {
    if (prompt == NULL || cs_write_styled(stdout, prompt) != 0 ||
        fputs(" ", stdout) == EOF || fflush(stdout) != 0) {
        cs_runtime_fail("input prompt failed");
    }
    char *result = cs_stdin_read();
    if (result == NULL) cs_runtime_fail("input read failed");
    return result;
}

char *cs_input_prompt_owned(char *prompt) {
    if (prompt == NULL) cs_runtime_fail("input prompt is null");
    char *result = cs_input_prompt(prompt);
    free(prompt);
    return result;
}

char *cs_native_env_get_owned(char *name) {
    if (name == NULL) cs_runtime_fail("env.get received a null name");
    char *result = cs_native_call(19, name, "", "");
    free(name);
    if (result == NULL) cs_runtime_fail("env.get could not find the requested variable");
    return result;
}


double cs_string_to_number_owned(char *text) {
    if (text == NULL) return NAN;
    double value = cs_string_to_number(text);
    free(text);
    return value;
}

double cs_hex_to_number_owned(char *text) {
    if (text == NULL) return NAN;
    double value = cs_hex_to_number(text);
    free(text);
    return value;
}


char *cs_native_call_checked0(uint32_t operation) {
    char *result = cs_native_call(operation, "", "", "");
    if (result == NULL) cs_runtime_fail("native operation failed");
    return result;
}

double cs_native_stream_write_owned(int use_stderr, char *text) {
    if (text == NULL) cs_runtime_fail("stdout.write/stderr.write expects a string");
    FILE *stream = use_stderr ? stderr : stdout;
    if (cs_write_styled(stream, text) != 0 || fflush(stream) != 0) {
        free(text);
        cs_runtime_fail(use_stderr ? "stderr.write failed" : "stdout.write failed");
    }
    free(text);
    return 0.0;
}

void cs_file_write_owned(char *path, char *contents, int append) {
    if (path == NULL || contents == NULL) {
        free(path);
        free(contents);
        cs_runtime_fail("file.write received a null path or contents");
    }
    FILE *file = fopen(path, append ? "ab" : "wb");
    if (file == NULL) {
        free(path);
        free(contents);
        cs_runtime_fail("file.write failed to open the file");
    }
    size_t length = strlen(contents);
    int failed = fwrite(contents, 1, length, file) != length;
    if (fclose(file) != 0) failed = 1;
    free(path);
    free(contents);
    if (failed) cs_runtime_fail("file.write failed");
}

void cs_file_create_owned(char *path) {
    if (path == NULL) cs_runtime_fail("file.create received a null path");
    FILE *file = fopen(path, "ab");
    if (file == NULL) {
        free(path);
        cs_runtime_fail("file.create failed");
    }
    int failed = fclose(file) != 0;
    free(path);
    if (failed) cs_runtime_fail("file.create failed");
}

void cs_file_delete_owned(char *path) {
    if (path == NULL) cs_runtime_fail("file.delete received a null path");
    int failed = remove(path) != 0;
    free(path);
    if (failed) cs_runtime_fail("file.delete failed");
}

void cs_file_rename_owned(char *source, char *destination) {
    if (source == NULL || destination == NULL) {
        free(source);
        free(destination);
        cs_runtime_fail("file.rename received a null path");
    }
    int failed = rename(source, destination) != 0;
    free(source);
    free(destination);
    if (failed) cs_runtime_fail("file.rename failed");
}


char *cs_random_secure_checked(double byte_count) {
    if (!isfinite(byte_count) || byte_count < 1.0 || byte_count > 1048576.0 || trunc(byte_count) != byte_count) {
        cs_runtime_fail("random.secure expects a whole byte count from 1 to 1048576");
    }
    char *result = cs_random_secure((uint32_t)byte_count);
    if (result == NULL) cs_runtime_fail("random.secure failed");
    return result;
}

char *cs_native_file_list_owned(char *path) {
    if (path == NULL) cs_runtime_fail("file.list path is null");
    char *result = cs_native_call(17, path, "", "");
    free(path);
    if (result == NULL) cs_runtime_fail("file.list failed");
    return result;
}

char *cs_native_call_owned1(uint32_t operation, char *argument1) {
    if (argument1 == NULL) cs_runtime_fail("native operation argument is null");
    char *result = cs_native_call(operation, argument1, "", "");
    free(argument1);
    if (result == NULL) cs_runtime_fail("native operation failed");
    return result;
}

char *cs_native_call_owned2(uint32_t operation, char *argument1, char *argument2) {
    if (argument1 == NULL || argument2 == NULL) { free(argument1); free(argument2); cs_runtime_fail("native operation argument is null"); }
    char *result = cs_native_call(operation, argument1, argument2, "");
    free(argument1); free(argument2);
    if (result == NULL) cs_runtime_fail("native operation failed");
    return result;
}

char *cs_native_call_owned3(uint32_t operation, char *argument1, char *argument2, char *argument3) {
    if (argument1 == NULL || argument2 == NULL || argument3 == NULL) {
        free(argument1); free(argument2); free(argument3); cs_runtime_fail("native operation argument is null");
    }
    char *result = cs_native_call(operation, argument1, argument2, argument3);
    free(argument1); free(argument2); free(argument3);
    if (result == NULL) cs_runtime_fail("native operation failed");
    return result;
}

char *cs_native_env_set_owned(char *name, char *value) {
    if (name == NULL || value == NULL) {
        free(name);
        free(value);
        cs_runtime_fail("env.set received a null name or value");
    }
#ifdef _WIN32
    int status = _putenv_s(name, value);
#else
    int status = setenv(name, value, 1);
#endif
    free(name);
    free(value);
    if (status != 0) cs_runtime_fail("env.set failed");
    return cs_duplicate_text("");
}

char *cs_native_env_remove_owned(char *name) {
    if (name == NULL) cs_runtime_fail("env.remove received a null name");
    if (getenv(name) == NULL) { free(name); cs_runtime_fail("env.remove could not find the requested variable"); }
#ifdef _WIN32
    int status = _putenv_s(name, "");
#else
    int status = unsetenv(name);
#endif
    free(name);
    if (status != 0) cs_runtime_fail("env.remove failed");
    return cs_duplicate_text("");
}

intptr_t cs_tcp_connect_owned_host(char *host, double port) {
    if (host == NULL) return (intptr_t)-1;
    intptr_t handle = cs_tcp_connect_dynamic(host, port);
    free(host);
    return handle;
}
int32_t cs_tcp_send_owned_text(double value, char *text) {
    intptr_t handle = 0;
    if (text == NULL) return -1;
    int32_t result = cs_network_handle_from_number(value, &handle) == 0 && cs_resource_valid(handle, CS_RESOURCE_TCP) ? cs_tcp_send(handle, text) : -1;
    free(text);
    return result;
}
int32_t cs_udp_send_owned_text_host(double value, char *text, char *host, double port) {
    if (text == NULL || host == NULL) { free(text); free(host); return -1; }
    int32_t result = cs_udp_send_dynamic(value, text, host, port);
    free(text);
    free(host);
    return result;
}

intptr_t cs_process_start_with_args_owned(char *path, char **arguments, uint32_t argument_count) {
    if (path == NULL || (argument_count > 0 && arguments == NULL)) {
        free(path);
        if (arguments != NULL) {
            for (uint32_t index = 0; index < argument_count; index++) free(arguments[index]);
        }
        cs_runtime_fail("process.start received invalid arguments");
    }
    intptr_t handle = cs_process_start_with_args(path, (const char *const *)arguments, argument_count);
    free(path);
    for (uint32_t index = 0; index < argument_count; index++) free(arguments[index]);
    if (handle == (intptr_t)-1) cs_runtime_fail("process.start could not launch the executable");
    if (cs_resource_register(handle, CS_RESOURCE_PROCESS) != 0) {
        (void)cs_process_kill(handle);
        (void)cs_process_wait(handle);
        cs_runtime_fail("process.start could not register the process handle");
    }
    return handle;
}

void cs_native_error_owned(char *message) {
    char detail[4096];
    (void)snprintf(detail, sizeof(detail), "%s", message == NULL ? "native operation failed" : message);
    free(message);
    cs_runtime_fail(detail);
}
