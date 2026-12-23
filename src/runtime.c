#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif

#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <ctype.h>
#ifdef _WIN32
#include <conio.h>
#include <io.h>
#define cs_isatty(fd) _isatty(fd)
#define cs_stdout_fd() _fileno(stdout)
#else
#define cs_isatty(fd) isatty(fd)
#define cs_stdout_fd() STDOUT_FILENO
#endif

#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <bcrypt.h>
#include <bluetoothapis.h>
#else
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
#if defined(__APPLE__)
#include <sys/event.h>
#elif defined(__linux__)
#include <sys/inotify.h>
#endif
#include <termios.h>
#include <limits.h>
#include <unistd.h>
#endif

char *cs_stdin_read(void) {
    size_t capacity = 128;
    size_t length = 0;
    char *buffer = (char *)malloc(capacity);
    if (buffer == NULL) return NULL;
    int character;
    while ((character = getchar()) != EOF && character != '\n') {
        if (length + 1 >= capacity) {
            size_t next_capacity = capacity * 2;
            char *next = (char *)realloc(buffer, next_capacity);
            if (next == NULL) {
                free(buffer);
                return NULL;
            }
            buffer = next;
            capacity = next_capacity;
        }
        buffer[length++] = (char)character;
    }
    buffer[length] = '\0';
    return buffer;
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
    while (*text != '\0') {
        int matched = 0;
        if (*text == '<') {
            if (text[1] == '#') {
                int background = text[2] == '#';
                const char *digits = text + (background ? 3 : 2);
                const char *end = strchr(digits, '>');
                if (end != NULL && end - digits == 6) {
                    int valid = 1;
                    for (int index = 0; index < 6; index++) {
                        if (!isxdigit((unsigned char)digits[index])) valid = 0;
                    }
                    if (valid) {
                        char colour[40];
                        unsigned int red = 0, green = 0, blue = 0;
                        char component[3] = {digits[0], digits[1], '\0'};
                        red = (unsigned int)strtoul(component, NULL, 16);
                        component[0] = digits[2]; component[1] = digits[3];
                        green = (unsigned int)strtoul(component, NULL, 16);
                        component[0] = digits[4]; component[1] = digits[5];
                        blue = (unsigned int)strtoul(component, NULL, 16);
                        snprintf(colour, sizeof(colour), "\x1b[%d;2;%u;%u;%um", background ? 48 : 38, red, green, blue);
                        if (fputs(colour, stream) == EOF) return -1;
                        text = end + 1;
                        matched = 1;
                    }
                }
            }
            for (size_t index = 0; !matched && index < sizeof(tags) / sizeof(tags[0]); index++) {
                size_t length = strlen(tags[index].tag);
                if (strncmp(text, tags[index].tag, length) == 0) {
                    if (fputs(tags[index].ansi, stream) == EOF) return -1;
                    text += length;
                    matched = 1;
                    break;
                }
            }
        }
        if (!matched) {
            if (fputc((unsigned char)*text, stream) == EOF) return -1;
            text++;
        }
    }
    return ferror(stream) ? -1 : 0;
}

int32_t cs_print(const char *text) {
    if (cs_write_styled(stdout, text) != 0) return -1;
    return fputc('\n', stdout) == EOF ? -1 : 0;
}

int32_t cs_stdout_write(const char *text) {
    return cs_write_styled(stdout, text);
}

int32_t cs_stderr_write(const char *text) {
    return cs_write_styled(stderr, text);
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
    return cs_random_secure((uint32_t)count);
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
        closesocket(