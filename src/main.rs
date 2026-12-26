mod parser;

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCP(code_page: u32) -> i32;
    fn SetConsoleOutputCP(code_page: u32) -> i32;
    fn GetStdHandle(handle: u32) -> *mut core::ffi::c_void;
    fn GetConsoleMode(handle: *mut core::ffi::c_void, mode: *mut u32) -> i32;
    fn SetConsoleMode(handle: *mut core::ffi::c_void, mode: u32) -> i32;
}

#[cfg(target_os = "windows")]
fn enable_unicode_console() {
    unsafe {
        const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
        SetConsoleCP(65001);
        SetConsoleOutputCP(65001);
        for id in [(-11i32) as u32, (-12i32) as u32] {
            let handle = GetStdHandle(id);
            let mut mode = 0;
            if !handle.is_null() && GetConsoleMode(handle, &mut mode) != 0 {
                let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn enable_unicode_console() {}

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use cranelift_codegen::{
    ir::{
        AbiParam, Block, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, Type, UserFuncName, Value as IrValue,
        condcodes::{FloatCC, IntCC}, types,
    },
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};

fn reset_compiler_terminal() {
    if io::stdout().is_terminal() { print!("\x1b[0m"); let _ = io::stdout().flush(); }
    if io::stderr().is_terminal() { eprint!("\x1b[0m"); let _ = io::stderr().flush(); }
}

fn main() {
    enable_unicode_console();
    if let Err(error) = run() {
        eprintln!("\x1b[91mCeescript compiler error: {error}\x1b[0m");
        reset_compiler_terminal();
        std::process::exit(1);
    }
    reset_compiler_terminal();
}

fn run() -> Result<(), String> {
    print_update_banner();
    let mut args = env::args().skip(1).peekable();
    if args.peek().is_none() {
        println!("{}", usage());
        return Ok(());
    }
    if args.peek().is_some_and(|arg| arg == "--version" || arg == "--v") {
        println!("CSC {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{}", usage());
        return Ok(());
    }

    let mut input = None::<PathBuf>;
    let mut output = None::<PathBuf>;
    let mut opt_level = "2".to_owned();
    let mut metadata = AppMetadata::default();
    let mut reload_remote_modules = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--reload" => reload_remote_modules = true,
            "-o" | "--output" => {
                output = Some(PathBuf::from(
                    args.next().ok_or("Expected a path after --output")?,
                ));
            }
            "-ol" | "--opt-level" => {
                opt_level = args
                    .next()
                    .ok_or("Expected 0, 1, 2, or 3 after --opt-level")?;
                if !matches!(opt_level.as_str(), "0" | "1" | "2" | "3") {
                    return Err("Optimization level must be 0, 1, 2, or 3".into());
                }
            }
            "--target" | "--t" => {
                let target = args
                    .next()
                    .ok_or("Expected a target triple after --target")?;
                return Err(format!(
                    "Cross-target compilation for '{target}' is not implemented yet; this build targets the host platform."
                ));
            }
            "--app-name" | "--an" => {
                metadata.name = Some(args.next().ok_or("Expected a value after --app-name")?)
            }
            "--app-version" | "--av" => {
                metadata.version = Some(args.next().ok_or("Expected a value after --app-version")?)
            }
            "--app-description" | "--ad" => {
                metadata.description = Some(
                    args.next()
                        .ok_or("Expected a value after --app-description")?,
                )
            }
            "--app-author" | "--aa" => {
                metadata.author = Some(args.next().ok_or("Expected a value after --app-author")?)
            }
            "--icon" | "--i" => {
                metadata.icon = Some(PathBuf::from(
                    args.next().ok_or("Expected a path after --icon")?,
                ))
            }
            "--version" | "--v" => {
                println!("CSC {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            other if other.starts_with('-') => {
                return Err(format!("Unknown option: {other}\n{}", usage()));
            }
            other => {
                if input.replace(PathBuf::from(other)).is_some() {
                    return Err(format!(
                        "Only one source file can be compiled.\n{}",
                        usage()
                    ));
                }
            }
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        let _ = (input, output, opt_level, metadata);
        return Err(
            "Compiling Ceescript applications for Windows ARM64 is not supported yet.".into(),
        );
    }

    #[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
    {
        let source_path = input.ok_or_else(usage)?;
    let spinner = CompilationSpinner::start();

    let source = fs::read_to_string(&source_path)
        .map_err(|e| format!("Could not read '{}': {e}", source_path.display()))?;
    let source = namespace_private_symbols(&source, &private_namespace(&source_path.to_string_lossy()));
    let expanded_source = expand_imports(&source, &source_path, reload_remote_modules)?;
    let standard_library = namespace_private_symbols(include_str!("../libs.ces"), "standard_library");
    let source = format!("{standard_library}\n{expanded_source}");
    let program = parser::parse(&source)?;

    let requested_output = output.unwrap_or_else(|| {
        let mut path = source_path.with_extension("");
        path.set_extension(if cfg!(windows) { "exe" } else { "out" });
        path
    });

    #[cfg(target_os = "macos")]
    let (output_path, executable_path) = if metadata.has_values() {
        let bundle_path = if requested_output.extension().is_some_and(|ext| ext == "app") {
            requested_output.clone()
        } else {
            requested_output.with_extension("app")
        };
        let executable_name = requested_output
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("CeescriptApp");
        let executable_path = bundle_path
            .join("Contents")
            .join("MacOS")
            .join(executable_name);
        fs::create_dir_all(executable_path.parent().unwrap())
            .map_err(|e| format!("Could not create macOS app bundle: {e}"))?;
        (bundle_path, executable_path)
    } else {
        (requested_output.clone(), requested_output.clone())
    };
    #[cfg(not(target_os = "macos"))]
    let (output_path, executable_path) = (requested_output.clone(), requested_output);

    let object_path = executable_path.with_extension(if cfg!(windows) { "obj" } else { "o" });
    let (runtime_source_path, runtime_object_path) = compile_runtime_support(&object_path, &program, &opt_level)?;

    #[cfg(target_os = "windows")]
    let resource_path = if metadata.has_values() {
        Some(compile_windows_resources(&executable_path, &metadata)?)
    } else {
        None
    };
    #[cfg(not(target_os = "windows"))]
    let resource_path: Option<PathBuf> = None;

    link_object(
        &runtime_object_path,
        &executable_path,
        resource_path.as_deref(),
        None,
    )?;
    let _ = fs::remove_file(&object_path);
    let _ = fs::remove_file(&runtime_source_path);
    let _ = fs::remove_file(&runtime_object_path);
    if let Some(resource) = resource_path {
        let _ = fs::remove_file(resource);
    }

    if metadata.has_values() {
        write_application_metadata(&output_path, &metadata)?;
    }

    spinner.finish();
    println!(
        "Compiled {} -> {}",
        source_path.display(),
        output_path.display()
    );
    Ok(())
    }
}

#[derive(Clone)]
enum ImportBase {
    Local(PathBuf),
    Remote(url::Url),
}

fn remote_cache_directory() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir);
    #[cfg(target_os = "macos")]
    let base = env::var_os("HOME").map(PathBuf::from).unwrap_or_else(env::temp_dir).join("Library").join("Caches");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| {
        env::var_os("HOME").map(PathBuf::from).unwrap_or_else(env::temp_dir).join(".cache")
    });
    base.join("Ceescript").join("remote-modules")
}

fn remote_module_cache_path(url: &url::Url) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.as_str().hash(&mut hasher);
    remote_cache_directory().join(format!("{:016x}.ces", hasher.finish()))
}

fn fetch_remote_module(url: &url::Url, reload: bool) -> Result<String, String> {
    let cache_path = remote_module_cache_path(url);
    if !reload {
        if let Ok(contents) = fs::read_to_string(&cache_path) {
            return Ok(contents);
        }
    }
    let response = ureq::get(url.as_str()).call().map_err(|error| match error {
        ureq::Error::Status(status, _) => format!("Could not import '{url}': HTTP status {status} (expected 200)"),
        ureq::Error::Transport(error) => format!("Could not fetch '{url}': {error}"),
    })?;
    if response.status() != 200 {
        return Err(format!("Could not import '{url}': HTTP status {} (expected 200)", response.status()));
    }
    let contents = response.into_string().map_err(|error| format!("Could not read response from '{url}': {error}"))?;
    fs::create_dir_all(&cache_path.parent().unwrap()).map_err(|error| format!("Could not create remote module cache: {error}"))?;
    fs::write(&cache_path, &contents).map_err(|error| format!("Could not cache remote module '{url}': {error}"))?;
    Ok(contents)
}

fn import_target(specifier: &str, base: &ImportBase) -> Result<(String, ImportBase, bool), String> {
    if specifier.starts_with("https://") || specifier.starts_with("http://") {
        let url = url::Url::parse(specifier).map_err(|error| format!("Invalid import URL '{specifier}': {error}"))?;
        return Ok((url.to_string(), ImportBase::Remote(url), true));
    }
    match base {
        ImportBase::Remote(base_url) => {
            let url = base_url.join(specifier).map_err(|error| format!("Could not resolve remote import '{specifier}' against '{base_url}': {error}"))?;
            Ok((url.to_string(), ImportBase::Remote(url), true))
        }
        ImportBase::Local(directory) => {
            let path = directory.join(specifier);
            let canonical = path.canonicalize().map_err(|error| format!("Could not resolve import '{}': {error}", path.display()))?;
            let child_base = ImportBase::Local(canonical.parent().unwrap_or(Path::new(".")).to_path_buf());
            Ok((canonical.to_string_lossy().into_owned(), child_base, false))
        }
    }
}

fn namespace_private_symbols(source: &str, namespace: &str) -> String {
    let chars = source.chars().collect::<Vec<_>>();
    let mut symbols = HashSet::<String>::new();
    let mut i = 0usize;
    let mut in_comment = false;
    let mut tokens = Vec::<(String, usize, usize)>::new();
    while i < chars.len() {
        let ch = chars[i];
        if in_comment { if ch == '#' { in_comment = false; } i += 1; continue; }
        if ch == '"' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '"' { i += 1; break; }
                if chars[i] == '/' && i + 1 < chars.len() { i += 2; } else { i += 1; }
            }
            continue;
        }
        if ch == '#' { in_comment = true; i += 1; continue; }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i; i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') { i += 1; }
            tokens.push((chars[start..i].iter().collect(), start, i));
        } else { i += 1; }
    }
    let private_function_keywords = ["privatefunction", "privatefunc", "privatefn", "pfunction", "pfunc", "pfn"];
    for pair in tokens.windows(2) {
        if pair[0].1 < pair[1].1 && (pair[0].0 == "pvar" || pair[0].0 == "privatevar" || private_function_keywords.contains(&pair[0].0.as_str())) {
            symbols.insert(pair[1].0.clone());
        }
    }
    if symbols.is_empty() { return source.to_owned(); }
    let mut mapping = HashMap::new();
    for symbol in &symbols {
        mapping.insert(symbol.clone(), format!("__cs_private_{namespace}_{symbol}"));
    }
    let mut output = String::with_capacity(source.len() + symbols.len() * 16);
    let mut i = 0usize;
    in_comment = false;
    while i < chars.len() {
        let ch = chars[i];
        if in_comment { output.push(ch); if ch == '#' { in_comment = false; } i += 1; continue; }
        if ch == '"' {
            output.push(ch); i += 1;
            while i < chars.len() {
                let current = chars[i];
                if current == '"' { output.push(current); i += 1; break; }
                if current == '/' && i + 1 < chars.len() { output.push(chars[i]); output.push(chars[i + 1]); i += 2; continue; }
                if current == '(' {
                    let mut end = i + 1;
                    while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') { end += 1; }
                    if end > i + 1 && end < chars.len() && chars[end] == ')' {
                        let name = chars[i + 1..end].iter().collect::<String>();
                        output.push('('); output.push_str(mapping.get(&name).map(String::as_str).unwrap_or(&name)); output.push(')');
                        i = end + 1; continue;
                    }
                }
                output.push(current); i += 1;
            }
            continue;
        }
        if ch == '#' { output.push(ch); in_comment = true; i += 1; continue; }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = i; i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') { i += 1; }
            let name = chars[start..i].iter().collect::<String>();
            output.push_str(mapping.get(&name).map(String::as_str).unwrap_or(&name));
        } else { output.push(ch); i += 1; }
    }
    output
}

fn private_namespace(key: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn expand_imports(source: &str, source_path: &Path, reload: bool) -> Result<String, String> {
    let base = ImportBase::Local(source_path.canonicalize().unwrap_or_else(|_| source_path.to_path_buf()).parent().unwrap_or(Path::new(".")).to_path_buf());
    let mut visited = HashSet::new();
    expand_imports_inner(source, &base, reload, &mut visited)
}

fn expand_imports_inner(source: &str, base: &ImportBase, reload: bool, visited: &mut HashSet<String>) -> Result<String, String> {
    let mut expanded = String::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("from ") {
            if let Some(after_quote) = rest.strip_prefix('"') {
                if let Some((specifier, tail)) = after_quote.split_once('"') {
                    let tail = tail.trim();
                    if let Some(imports) = tail.strip_prefix("import ") {
                        let (selection, remainder) = imports.split_once(';').ok_or_else(|| format!("Expected ';' after import from '{specifier}'"))?;
                        if selection.trim().is_empty() {
                            return Err(format!("Import from '{specifier}' must name at least one symbol or '*'"));
                        }
                        let (key, child_base, remote) = import_target(specifier, base)?;
                        if visited.insert(key.clone()) {
                            let contents = if remote {
                                let url = url::Url::parse(&key).map_err(|error| format!("Invalid import URL '{key}': {error}"))?;
                                fetch_remote_module(&url, reload)?
                            } else {
                                fs::read_to_string(&key).map_err(|error| format!("Could not read imported module '{}': {error}", key))?
                            };
                            expanded.push_str(&format!("\n# Imported module: {key} #\n"));
                            let contents = namespace_private_symbols(&contents, &private_namespace(&key));
                            expanded.push_str(&expand_imports_inner(&contents, &child_base, reload, visited)?);
                            expanded.push('\n');
                        }
                        if !remainder.trim().is_empty() {
                            expanded.push_str(remainder);
                            expanded.push('\n');
                        }
                        continue;
                    }
                }
            }
        }
        expanded.push_str(line);
        expanded.push('\n');
    }
    Ok(expanded)
}

struct CompilationSpinner {
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CompilationSpinner {
    fn start() -> Self {
        let terminal = io::stderr().is_terminal();
        let running = Arc::new(AtomicBool::new(terminal));
        let worker = if terminal {
            let running = Arc::clone(&running);
            let spinner = rattles::presets::braille::dots();
            {
                let mut stderr = io::stderr().lock();
                let _ = write!(stderr, "\r{} Compiling...", spinner.current_frame());
                let _ = stderr.flush();
            }
            Some(thread::spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(80));
                    if !running.load(Ordering::Relaxed) {
                        break;
                    }

                    let mut stderr = io::stderr().lock();
                    let _ = write!(stderr, "\r{} Compiling...", spinner.current_frame());
                    let _ = stderr.flush();
                }

                let mut stderr = io::stderr().lock();
                let _ = write!(stderr, "\r\x1b[2K");
                let _ = stderr.flush();
            }))
        } else {
            eprintln!("Compiling...");
            None
        };

        Self { running, worker }
    }

    fn finish(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for CompilationSpinner {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct AppMetadata {
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    author: Option<String>,
    icon: Option<PathBuf>,
}

impl AppMetadata {
    fn has_values(&self) -> bool {
        self.name.is_some()
            || self.version.is_some()
            || self.description.is_some()
            || self.author.is_some()
            || self.icon.is_some()
    }
}

#[cfg(target_os = "linux")]
fn write_application_metadata(output: &Path, metadata: &AppMetadata) -> Result<(), String> {
    let output = output
        .canonicalize()
        .map_err(|e| format!("Could not resolve output path: {e}"))?;
    let name = metadata.name.as_deref().unwrap_or_else(|| {
        output
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("CSC application")
    });
    let icon_value = if let Some(icon) = &metadata.icon {
        let icon = icon
            .canonicalize()
            .map_err(|e| format!("Could not read icon '{}': {e}", icon.display()))?;
        if !icon.is_file() {
            return Err(format!("Icon path '{}' is not a file", icon.display()));
        }
        Some(icon.to_string_lossy().into_owned())
    } else {
        None
    };
    let desktop_path = output.with_extension("desktop");
    let mut desktop = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTryExec={}\nTerminal=true\n",
        desktop_escape(name),
        desktop_exec_escape(&output),
        desktop_exec_escape(&output)
    );
    if let Some(icon) = icon_value {
        desktop.push_str(&format!("Icon={}\n", desktop_escape(&icon)));
    }
    if let Some(version) = &metadata.version {
        desktop.push_str(&format!("X-App-Version={}\n", desktop_escape(version)));
    }
    if let Some(description) = &metadata.description {
        desktop.push_str(&format!("Comment={}\n", desktop_escape(description)));
    }
    if let Some(author) = &metadata.author {
        desktop.push_str(&format!("X-App-Author={}\n", desktop_escape(author)));
    }
    fs::write(&desktop_path, desktop).map_err(|e| {
        format!(
            "Could not write desktop metadata '{}': {e}",
            desktop_path.display()
        )
    })?;
    println!("Wrote application metadata -> {}", desktop_path.display());
    Ok(())
}

#[cfg(target_os = "windows")]
fn compile_windows_resources(output: &Path, metadata: &AppMetadata) -> Result<PathBuf, String> {
    let rc_path = output.with_extension("ceescript.rc");
    let resource_path = output.with_extension("ceescript.res");
    let mut rc = String::from("#pragma code_page(65001)\n#include <windows.h>\n");
    if let Some(icon) = &metadata.icon {
        let icon = icon
            .canonicalize()
            .map_err(|e| format!("Could not read icon '{}': {e}", icon.display()))?;
        if icon
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("ico"))
        {
            return Err("Windows application icons must be .ico files".into());
        }
        rc.push_str(&format!("1 ICON \"{}\"\n", rc_path_escape(&icon)));
    }

    if metadata.name.is_some()
        || metadata.version.is_some()
        || metadata.description.is_some()
        || metadata.author.is_some()
    {
        let version = metadata.version.as_deref().unwrap_or("1.0.0.0");
        let numeric_version = windows_numeric_version(version);
        let app_name = metadata.name.as_deref().unwrap_or("CSC application");
        let description = metadata.description.as_deref().unwrap_or(app_name);
        let author = metadata.author.as_deref().unwrap_or("");
        rc.push_str(&format!(
            "VS_VERSION_INFO VERSIONINFO\n FILEVERSION {numeric_version}\n PRODUCTVERSION {numeric_version}\n FILEFLAGSMASK 0x3fL\n FILEFLAGS 0x0L\n FILEOS 0x40004L\n FILETYPE 0x1L\n FILESUBTYPE 0x0L\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"FileDescription\", \"{}\\0\"\n   VALUE \"ProductName\", \"{}\\0\"\n   VALUE \"CompanyName\", \"{}\\0\"\n   VALUE \"FileVersion\", \"{}\\0\"\n   VALUE \"ProductVersion\", \"{}\\0\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
            rc_string_escape(description), rc_string_escape(app_name), rc_string_escape(author),
            rc_string_escape(version), rc_string_escape(version)
        ));
    }
    if rc.is_empty() {
        return Err("No Windows application resources were specified".into());
    }
    fs::write(&rc_path, rc).map_err(|e| format!("Could not write Windows resource script: {e}"))?;

    let (tool, args, output_file) = if command_exists("llvm-rc") {
        (
            "llvm-rc",
            vec![
                "/fo".into(),
                resource_path.as_os_str().to_owned(),
                rc_path.as_os_str().to_owned(),
            ],
            resource_path.clone(),
        )
    } else {
        return Err("Windows metadata needs LLVM MinGW's llvm-rc on PATH. Install the LLVM MinGW/UCRT package and add its bin directory to PATH.".into());
    };
    let result = Command::new(tool)
        .args(&args)
        .output()
        .map_err(|e| format!("Could not start Windows resource compiler '{tool}': {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "Windows resource compiler failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let _ = fs::remove_file(&rc_path);
    Ok(output_file)
}

#[cfg(target_os = "windows")]
fn command_exists(command: &str) -> bool {
    Command::new("where.exe")
        .arg(command)
        .output()
        .is_ok_and(|result| result.status.success())
}

#[cfg(target_os = "windows")]
fn rc_path_escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

#[cfg(target_os = "windows")]
fn rc_string_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "")
}

#[cfg(target_os = "windows")]
fn windows_numeric_version(version: &str) -> String {
    let parts: Vec<u32> = version
        .split('.')
        .take(4)
        .map(|part| {
            let digits: String = part.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            digits.parse::<u32>().unwrap_or(0).min(65535)
        })
        .collect();
    let mut parts = parts;
    while parts.len() < 4 {
        parts.push(0);
    }
    parts
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(target_os = "windows")]
fn write_application_metadata(_output: &Path, _metadata: &AppMetadata) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_application_metadata(bundle: &Path, metadata: &AppMetadata) -> Result<(), String> {
    let contents = bundle.join("Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(&resources)
        .map_err(|e| format!("Could not create app bundle resources: {e}"))?;
    let executable_name = bundle
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("CeescriptApp");
    let app_name = metadata.name.as_deref().unwrap_or(executable_name);
    let mut plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n <key>CFBundleName</key><string>{}</string>\n <key>CFBundleDisplayName</key><string>{}</string>\n <key>CFBundleExecutable</key><string>{}</string>\n <key>CFBundleIdentifier</key><string>{}</string>\n <key>CFBundlePackageType</key><string>APPL</string>\n <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>\n",
        plist_escape(app_name),
        plist_escape(app_name),
        plist_escape(executable_name),
        bundle_identifier(app_name)
    );
if let Some(version) = &metadata.version {
        let numeric_version = macos_numeric_version(version);
        plist.push_str(&format!(" <key>CFBundleShortVersionString</key><string>{numeric_version}</string>\n <key>CFBundleVersion</key><string>{numeric_version}</string>\n <key>CSCApplicationVersion</key><string>{}</string>\n", plist_escape(version)));
    }
    if let Some(description) = &metadata.description {
        plist.push_str(&format!(
            " <key>CFBundleGetInfoString</key><string>{}</string>\n",
            plist_escape(description)
        ));
    }
    if let Some(author) = &metadata.author {
        plist.push_str(&format!(
            " <key>CSCApplicationAuthor</key><string>{}</string>\n",
            plist_escape(author)
        ));
    }
    if let Some(icon) = &metadata.icon {
        let icon = icon
            .canonicalize()
            .map_err(|e| format!("Could not read icon '{}': {e}", icon.display()))?;
        if icon
            .extension()
            .is_none_or(|ext| !ext.eq_ignore_ascii_case("icns"))
        {
            return Err("macOS application icons must be .icns files".into());
        }
        fs::copy(icon, resources.join("AppIcon.icns"))
            .map_err(|e| format!("Could not copy macOS app icon: {e}"))?;
        plist.push_str(" <key>CFBundleIconFile</key><string>AppIcon</string>\n");
    }
    plist.push_str("</dict>\n</plist>\n");
    fs::write(contents.join("Info.plist"), plist)
        .map_err(|e| format!("Could not write Info.plist: {e}"))?;
    fs::write(contents.join("PkgInfo"), b"APPL????")
        .map_err(|e| format!("Could not write PkgInfo: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_numeric_version(version: &str) -> String {
    let mut parts: Vec<String> = version
        .split('.')
        .take(3)
        .map(|part| {
            part.chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>()
        })
        .collect();
    while parts.len() < 3 {
        parts.push("0".to_owned());
    }
    if parts.iter().any(String::is_empty) {
        "1.0.0".to_owned()
    } else {
        parts.join(".")
    }
}

#[cfg(target_os = "macos")]
fn plist_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
fn bundle_identifier(name: &str) -> String {
    let slug = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "dev.ceebug.csc".to_owned()
    } else if slug.as_bytes()[0].is_ascii_alphabetic() {
        format!("dev.ceebug.csc.{slug}")
    } else {
        format!("dev.ceebug.csc-{slug}")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn write_application_metadata(_output: &Path, _metadata: &AppMetadata) -> Result<(), String> {
    Err("Native application metadata is not supported on this operating system yet".into())
}

#[cfg(target_os = "linux")]
fn desktop_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

#[cfg(target_os = "linux")]
fn desktop_exec_escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
        .replace('\t', "\\t")
}

#[derive(Clone)]
enum RuntimeStringSource {
    Literal(String),
    FileRead(Box<RuntimeStringSource>),
    EnvironmentGet(String),
    Argument(u32),
    ArgumentDynamic(Box<RuntimeNumberSource>),
    StdinRead,
    Variable(String),
    TcpReceive {
        variable: String,
        maximum: u32,
    },
    TcpReceiveDynamic { variable: String, maximum: Box<RuntimeNumberSource> },
    UdpReceive {
        variable: String,
        maximum: u32,
    },
    UdpReceiveDynamic { variable: String, maximum: Box<RuntimeNumberSource> },
    SecureRandom(u32),
    SecureRandomFrom(Box<RuntimeStringSource>),
    ArrayBuild(Vec<StringOperand>),
    ArrayAppend { source: Box<RuntimeStringSource>, values: Vec<StringOperand> },
    ArrayPrepend { source: Box<RuntimeStringSource>, values: Vec<StringOperand> },
    ArrayItemDynamic { source: Box<RuntimeStringSource>, index: Box<RuntimeNumberSource> },
    NativeCall {
        operation: u32,
        arguments: Vec<String>,
    },
    NativeCallRuntime {
        operation: u32,
        arguments: Vec<RuntimeStringSource>,
    },
    UserFunctionCall { symbol: String },
    UserFunctionNumberCall { symbol: String, arguments: Vec<RuntimeNumberOperand> },
    UserFunctionStringCall { symbol: String, arguments: Vec<StringOperand> },
    UserFunctionMixedCall { symbol: String, arguments: Vec<RuntimeFunctionArgument> },
    Concat(Vec<RuntimeStringPart>),
    Boolean(Box<RuntimeComparison>),
    BooleanVariable(String),
    NumberToString(Box<RuntimeNumberSource>),
    NumberToHex(Box<RuntimeNumberSource>),
    ListInput(Box<RuntimeStringSource>),
    CharacterAt { source: Box<RuntimeStringSource>, index: usize },
    ArrayItem { source: Box<RuntimeStringSource>, index: usize },
    Slice { source: Box<RuntimeStringSource>, start: usize, end: Option<usize> },
    SliceDynamic { source: Box<RuntimeStringSource>, start: RuntimeNumberOperand, end: Option<RuntimeNumberOperand> },
    ArraySliceDynamic { source: Box<RuntimeStringSource>, start: RuntimeNumberOperand, end: Option<RuntimeNumberOperand> },
    CaseConvert { source: Box<RuntimeStringSource>, uppercase: bool },
}

fn runtime_dotted_method_expression(
    name: &str,
    arguments: &[parser::Expression],
) -> Option<parser::Expression> {
    let (receiver, method) = name.rsplit_once('.')?;
    if !matches!(method, "slice" | "length" | "indexof" | "tolowercase" | "touppercase" | "contains" | "includes" | "append" | "prepend" | "pop" | "shift" | "splice" | "push" | "unshift") {
        return None;
    }
    Some(parser::Expression::MethodCall {
        receiver: Box::new(parser::Expression::Variable(receiver.to_owned())),
        name: method.to_owned(),
        arguments: arguments.to_vec(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FunctionReturnKind {
    Number,
    Boolean,
    String,
}

#[derive(Clone)]
struct UserFunction {
    parameters: Vec<String>,
    body: Vec<parser::Statement>,
    runtime_kind: Option<FunctionReturnKind>,
    runtime_string_parameters: Vec<bool>,
    runtime_boolean_parameters: Vec<bool>,
    runtime_array_parameters: Vec<bool>,
    runtime_array_parameter_depths: Vec<usize>,
    runtime_array_return: bool,
    runtime_array_return_depth: usize,
    runtime_alias_target: Option<String>,
    runtime_global_types: HashMap<String, FunctionReturnKind>,
    runtime_global_arrays: HashSet<String>,
    runtime_parameters_known: bool,
}

fn runtime_function_shape(statements: &[parser::Statement]) -> String {
    fn expression_shape(expression: &parser::Expression, features: &mut Vec<String>) {
        match expression {
            parser::Expression::Number(_) => features.push("number".into()),
            parser::Expression::Boolean(_) => features.push("boolean".into()),
            parser::Expression::Null => features.push("null".into()),
            parser::Expression::String(_) => features.push("string".into()),
            parser::Expression::Variable(_) => features.push("variable".into()),
            parser::Expression::Array(items) => {
                features.push("array".into());
                for item in items { expression_shape(item, features); }
            }
            parser::Expression::Index(array, index) => {
                features.push("index".into());
                expression_shape(array, features);
                expression_shape(index, features);
            }
            parser::Expression::FileRead(path) => {
                features.push("file.read".into());
                expression_shape(path, features);
            }
            parser::Expression::Call { name, arguments } => {
                features.push("call".into());
                for argument in arguments { expression_shape(argument, features); }
            }
            parser::Expression::MethodCall { receiver, name, arguments } => {
                features.push("method".into());
                expression_shape(receiver, features);
                for argument in arguments { expression_shape(argument, features); }
            }
            parser::Expression::Property { receiver, name } => {
                features.push("property".into());
                expression_shape(receiver, features);
            }
            parser::Expression::UnaryMinus(value) => {
                features.push("unary_minus".into());
                expression_shape(value, features);
            }
            parser::Expression::Binary { left, op, right } => {
                features.push(format!("binary:{op:?}"));
                expression_shape(left, features);
                expression_shape(right, features);
            }
        }
    }
    fn visit(statements: &[parser::Statement], features: &mut Vec<String>) {
        for statement in statements {
            match statement {
                parser::Statement::Print(value) => { features.push("print".into()); expression_shape(value, features); }
                parser::Statement::Expression(value) => { features.push("expression_statement".into()); expression_shape(value, features); }
                parser::Statement::FileWrite { path, contents, .. } => { features.push("file.write".into()); expression_shape(path, features); expression_shape(contents, features); }
                parser::Statement::FileCreate(value) => { features.push("file.create".into()); expression_shape(value, features); }
                parser::Statement::FileDelete(value) => { features.push("file.delete".into()); expression_shape(value, features); }
                parser::Statement::FileRename { source, destination } => { features.push("file.rename".into()); expression_shape(source, features); expression_shape(destination, features); }
                parser::Statement::Assign { value, .. } => { features.push("assign".into()); expression_shape(value, features); }
                parser::Statement::PrivateAssign { value, .. } => { features.push("private_assign".into()); expression_shape(value, features); }
                parser::Statement::Exit(value) => { features.push("exit".into()); expression_shape(value, features); }
                parser::Statement::ExitApp(value) => { features.push("exitapp".into()); expression_shape(value, features); }
                parser::Statement::Return(value) => { features.push("return".into()); expression_shape(value, features); }
                parser::Statement::Function { .. } => features.push("nested_function".into()),
                parser::Statement::FunctionAlias { .. } => features.push("function_alias".into()),
                parser::Statement::Break => features.push("break".into()),
                parser::Statement::Continue => features.push("continue".into()),
                parser::Statement::Increment { .. } => features.push("increment".into()),
                parser::Statement::CompoundAssign { value, .. } => { features.push("compound_assign".into()); expression_shape(value, features); }
                parser::Statement::While { condition, body } => { features.push("while".into()); expression_shape(condition, features); visit(body, features); }
                parser::Statement::If { condition, then_branch, else_branch } => { features.push("if".into()); expression_shape(condition, features); visit(then_branch, features); visit(else_branch, features); }
            }
        }
    }
    let mut features = Vec::new();
    visit(statements, &mut features);
    features.sort();
    features.dedup();
    features.join(", ")
}

#[derive(Clone)]
enum RuntimeStringPart {
    Static(String),
    Dynamic(RuntimeStringSource),
}

#[derive(Clone)]
enum Value {
    Number(f64),
    Boolean(bool),
    Null,
    String(String),
    Array(Vec<Value>),
    RuntimeString(RuntimeStringSource),
    RuntimeArray(RuntimeStringSource),
    RuntimeBoolean(RuntimeBooleanSource),
    RuntimeNumber(RuntimeNumberSource),
    ProcessHandle(String),
    NetworkHandle(String),
}

fn encode_runtime_array_item(value: &str) -> String {
    if value.is_empty() {
        return "\u{1e}".to_owned();
    }
    let mut encoded = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '\u{1d}' | '\u{1e}' | '\u{1f}') {
            encoded.push('\u{1d}');
        }
        encoded.push(character);
    }
    encoded
}

fn value_to_runtime_array_encoding(value: &Value) -> Result<String, String> {
    let Value::Array(values) = value else {
        return Err("Only arrays can be encoded as runtime arrays".into());
    };
    let items = values.iter().map(|value| match value {
        Value::Null => Ok("null".to_owned()),
        Value::Boolean(value) => Ok(value.to_string()),
        Value::Number(value) if value.is_finite() => Ok(value.to_string()),
        Value::Number(_) => Err("Runtime arrays cannot contain non-finite numbers".into()),
        Value::String(value) => Ok(value.clone()),
        Value::Array(nested) => value_to_runtime_array_encoding(&Value::Array(nested.clone())),
        _ => Err("Runtime arrays cannot contain unresolved values during static argument encoding".into()),
    }).collect::<Result<Vec<_>, String>>()?;
    Ok(items.iter().map(|item| encode_runtime_array_item(item)).collect::<Vec<_>>().join("\u{1f}"))
}

#[derive(Clone)]
enum StreamKind {
    Stdout,
    Stderr,
}

#[derive(Clone)]
enum StringOperand {
    Static(String),
    Runtime(RuntimeStringSource),
}

#[derive(Clone)]
struct RuntimeComparison {
    left: StringOperand,
    right: StringOperand,
    operator: parser::BinaryOp,
}

#[derive(Clone)]
enum RuntimeNumberSource {
    ParseString(RuntimeStringSource),
    ParseHexString(RuntimeStringSource),
    Variable(String),
    Constant(f64),
    UnaryMath { operation: String, value: Box<RuntimeNumberSource> },
    Power { base: RuntimeNumberOperand, exponent: RuntimeNumberOperand },
    StringLength(Box<RuntimeStringSource>),
    StringIndexOf { source: Box<RuntimeStringSource>, value: StringOperand },
    ArrayLength(Box<RuntimeStringSource>),
    ArrayIndexOf { source: Box<RuntimeStringSource>, value: StringOperand },
    Binary { left: RuntimeNumberOperand, operator: parser::BinaryOp, right: RuntimeNumberOperand },
    UserFunctionCall { symbol: String, arguments: Vec<RuntimeNumberOperand> },
    UserFunctionStringCall { symbol: String, arguments: Vec<StringOperand> },
    UserFunctionMixedCall { symbol: String, arguments: Vec<RuntimeFunctionArgument> },
}

#[derive(Clone)]
enum RuntimeNumberOperand {
    Static(f64),
    Runtime(Box<RuntimeNumberSource>),
}

#[derive(Clone)]
enum RuntimeFunctionArgument {
    String(StringOperand),
    Array(StringOperand),
    Number(RuntimeNumberOperand),
}

#[derive(Clone)]
enum RuntimeBooleanSource {
    Constant(bool),
    And(Box<RuntimeBooleanSource>, Box<RuntimeBooleanSource>),
    Or(Box<RuntimeBooleanSource>, Box<RuntimeBooleanSource>),
    Comparison(RuntimeComparison),
    NumberComparison { left: RuntimeNumberOperand, operator: parser::BinaryOp, right: RuntimeNumberOperand },
    ArrayIncludes { source: Box<RuntimeStringSource>, value: StringOperand },
    FileIsDir(RuntimeStringSource),
    Variable(String),
    UserFunctionCall { symbol: String, arguments: Vec<RuntimeNumberOperand> },
    UserFunctionStringCall { symbol: String, arguments: Vec<StringOperand> },
    UserFunctionMixedCall { symbol: String, arguments: Vec<RuntimeFunctionArgument> },
}

fn runtime_function_symbol(name: &str) -> String {
    let encoded = name.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    format!("csc_user_fn_{encoded}")
}

fn runtime_boolean_string_operand(value: RuntimeBooleanSource) -> Result<StringOperand, String> {
    match value {
        RuntimeBooleanSource::Constant(value) => Ok(StringOperand::Static(value.to_string())),
        RuntimeBooleanSource::Comparison(comparison) => Ok(StringOperand::Runtime(
            RuntimeStringSource::Boolean(Box::new(comparison)),
        )),
        RuntimeBooleanSource::Variable(name) => Ok(StringOperand::Runtime(
            RuntimeStringSource::BooleanVariable(name),
        )),
        _ => Err("This runtime boolean expression cannot be converted to an array string value".into()),
    }
}

enum CompiledAction {
    Print {
        contents: String,
    },
    PrintRuntimeString {
        source: RuntimeStringSource,
    },
    LoadRuntimeString {
        name: String,
        source: RuntimeStringSource,
        global: bool,
    },
    LoadRuntimeBoolean {
        name: String,
        source: RuntimeBooleanSource,
        global: bool,
    },
    GlobalConstant { name: String },
    PrintRuntimeBoolean {
        source: RuntimeBooleanSource,
    },
    LoadRuntimeNumber { name: String, source: RuntimeNumberSource, global: bool },
    ArrayRemove { array_variable: String, result_variable: String, from_start: bool },
    ArraySplice { array_variable: String, result_variable: String, start: RuntimeNumberOperand, delete_count: RuntimeNumberOperand, inserted: Vec<StringOperand> },
    PrintRuntimeNumber { source: RuntimeNumberSource },
    ExitRuntime { code: RuntimeNumberSource },
    BranchIfFalse {
        id: usize,
        condition: RuntimeBooleanSource,
    },
    BranchElse { id: usize },
    BranchEnd { id: usize },
    LoopBegin { id: usize, condition: RuntimeBooleanSource },
    LoopEnd { id: usize },
    LoopBreak { id: usize },
    LoopContinue { id: usize },
    StreamWrite {
        stream: StreamKind,
        contents: StringOperand,
    },
    RaiseError { message: StringOperand },
    Write {
        path: String,
        contents: String,
        mode: parser::WriteMode,
    },
    WriteRuntimeString {
        path: StringOperand,
        source: RuntimeStringSource,
        mode: parser::WriteMode,
    },
    Create {
        path: String,
    }, 
    CreateRuntime { path: RuntimeStringSource },
    Delete {
        path: String,
    }, 
    DeleteRuntime { path: RuntimeStringSource },
    Rename {
        source: String,
        destination: String,
    }, 
    RenameRuntime { source: RuntimeStringSource, destination: RuntimeStringSource },
    Sleep {
        milliseconds: u32,
    },
    SleepRuntime { milliseconds: RuntimeNumberSource },
    EnvironmentSet {
        name: String,
        value: String,
    },
    EnvironmentRemove {
        name: String,
    },
    EnvironmentSetRuntime { name: StringOperand, value: StringOperand },
    EnvironmentRemoveRuntime { name: StringOperand },

    ProcessStart {
        variable: String,
        path: String,
        arguments: Vec<StringOperand>,
    },
    ProcessStartRuntime {
        variable: String,
        source: RuntimeStringSource,
        arguments: Vec<StringOperand>,
    },
    ProcessWait {
        variable: String,
        result: Option<String>,
    },
    ProcessKill {
        variable: String,
    },
    TcpConnect {
        variable: String,
        host: String,
        port: u32,
    },
    TcpConnectRuntime { variable: String, host: RuntimeStringSource, port: RuntimeNumberSource },
    TcpSend {
        variable: String,
        contents: StringOperand,
    },
    TcpClose {
        variable: String,
    },
    UdpOpen {
        variable: String,
        port: u32,
    },
    UdpOpenRuntime { variable: String, port: RuntimeNumberSource },
    UdpSend {
        variable: String,
        contents: StringOperand,
        host: String,
        port: u32,
    },
    UdpSendRuntime { variable: String, contents: StringOperand, host: RuntimeStringSource, port: RuntimeNumberSource },
}

fn collect_functions(
    statements: &[parser::Statement],
    variables: &HashMap<String, Value>,
) -> Result<HashMap<String, UserFunction>, String> {
    let mut functions = HashMap::new();
    let mut aliases = Vec::new();
    for statement in statements {
        match statement {
            parser::Statement::Function {
                name,
                parameters,
                body,
                private,
            } => {
                let _is_private_function = *private;
                if variables.contains_key(name) {
                    return Err(format!("Function '{name}' conflicts with a variable"));
                }
                if functions
                    .insert(
                        name.clone(),
                        UserFunction {
                            parameters: parameters.clone(),
                            body: body.clone(),
                            runtime_kind: None,
                            runtime_string_parameters: Vec::new(),
                            runtime_boolean_parameters: Vec::new(),
                            runtime_array_parameters: Vec::new(),
                            runtime_array_parameter_depths: Vec::new(),
                            runtime_array_return: false,
                            runtime_array_return_depth: 0,
                            runtime_alias_target: None,
                            runtime_global_types: HashMap::new(),
                            runtime_global_arrays: HashSet::new(),
                            runtime_parameters_known: false,
                        },
                    )
                    .is_some()
                {
                    return Err(format!("Function '{name}' is already declared"));
                }
            }
            parser::Statement::FunctionAlias { alias, target } => {
                aliases.push((alias.clone(), target.clone()))
            }
            _ => {}
        }
    }
    let mut pending = aliases;
    while !pending.is_empty() {
        let previous_count = pending.len();
        let mut unresolved = Vec::new();
        for (alias, target) in pending {
            if variables.contains_key(&alias) {
                return Err(format!(
                    "Function alias '{alias}' conflicts with a variable"
                ));
            }
            if functions.contains_key(&alias) {
                return Err(format!("Function '{alias}' is already declared"));
            }
            if let Some(mut function) = functions.get(&target).cloned() {
                function.runtime_alias_target = Some(target.clone());
                functions.insert(alias, function);
            } else {
                unresolved.push((alias, target));
            }
        }
        if unresolved.len() == previous_count {
            let (alias, target) = &unresolved[0];
            return Err(format!(
                "Cannot alias unknown function '{target}' for alias '{alias}'"
            ));
        }
        pending = unresolved;
    }
    infer_runtime_function_kinds(&mut functions, statements);
    Ok(functions)
}

fn collect_runtime_constant_names(statements: &[parser::Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    for statement in statements {
        match statement {
            parser::Statement::Assign { name, constant: true, .. } => { names.insert(name.clone()); }
            parser::Statement::If { then_branch, else_branch, .. } => {
                names.extend(collect_runtime_constant_names(then_branch));
                names.extend(collect_runtime_constant_names(else_branch));
            }
            parser::Statement::While { body, .. } => names.extend(collect_runtime_constant_names(body)),
            _ => {}
        }
    }
    names
}

fn collect_runtime_private_names(statements: &[parser::Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    for statement in statements {
        match statement {
            parser::Statement::PrivateAssign { name, .. } => { names.insert(name.clone()); }
            parser::Statement::Assign { name, constant: true, .. } => { names.insert(name.clone()); }
            parser::Statement::If { then_branch, else_branch, .. } => {
                names.extend(collect_runtime_private_names(then_branch));
                names.extend(collect_runtime_private_names(else_branch));
            }
            parser::Statement::While { body, .. } => names.extend(collect_runtime_private_names(body)),
            _ => {}
        }
    }
    names
}

fn add_runtime_global_locals(
    locals: &mut HashSet<String>,
    global_types: &HashMap<String, FunctionReturnKind>,
    global_arrays: &HashSet<String>,
    parameters: &[String],
) {
    for (name, kind) in global_types {
        if parameters.contains(name) { continue; }
        locals.insert(name.clone());
        if global_arrays.contains(name) {
            locals.insert(format!("@globalarray:{name}"));
        } else {
            match kind {
                FunctionReturnKind::String => { locals.insert(format!("@globalstring:{name}")); }
                FunctionReturnKind::Boolean => { locals.insert(format!("@globalboolean:{name}")); }
                FunctionReturnKind::Number => { locals.insert(format!("@globalnumber:{name}")); }
            }
        }
    }
}

fn runtime_local_is_string(locals: &HashSet<String>, name: &str) -> bool {
    locals.contains(&format!("@string:{name}")) || locals.contains(&format!("@array:{name}")) || locals.contains(&format!("@globalstring:{name}")) || locals.contains(&format!("@globalarray:{name}"))
}

fn runtime_local_is_array(locals: &HashSet<String>, name: &str) -> bool {
    locals.contains(&format!("@array:{name}")) || locals.contains(&format!("@globalarray:{name}"))
}

fn runtime_local_is_boolean(locals: &HashSet<String>, name: &str) -> bool {
    locals.contains(&format!("@boolean:{name}")) || locals.contains(&format!("@globalboolean:{name}"))
}

fn runtime_expression_is_string_for_function(
    expression: &parser::Expression,
    parameters: &[String],
    parameter_types: &[bool],
    string_locals: &HashSet<String>,
    known: &HashMap<String, FunctionReturnKind>,
) -> bool {
    match expression {
        parser::Expression::Null | parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => true,
        parser::Expression::Variable(name) =>
            runtime_parameter_is_string(parameters, parameter_types, name)
                || string_locals.contains(name)
                || known.get(name) == Some(&FunctionReturnKind::String),
        parser::Expression::Binary { left, op: parser::BinaryOp::Add, right } =>
            runtime_expression_is_string_for_function(left, parameters, parameter_types, string_locals, known)
                || runtime_expression_is_string_for_function(right, parameters, parameter_types, string_locals, known),
        parser::Expression::MethodCall { name, .. } =>
            matches!(name.as_str(), "slice" | "tolowercase" | "touppercase" | "pop" | "shift" | "splice"),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                runtime_expression_is_string_for_function(&method, parameters, parameter_types, string_locals, known)
            } else {
                matches!(name.as_str(), "input" | "args.get" | "env.get" | "getconsolesize" | "stdin.read" | "rpls" | "replacescreen" | "rplacescreen" | "numbertostring" | "numbertohexstring" | "random.secure" | "system.info" | "terminal.info" | "getconsolesize" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "net.receive" | "net.udp.receive" | "env.set" | "env.remove")
                    || known.get(name) == Some(&FunctionReturnKind::String)
            }
        },
        _ => false,
    }
}

fn runtime_expression_is_boolean_for_function(
    expression: &parser::Expression,
    boolean_locals: &HashSet<String>,
    known: &HashMap<String, FunctionReturnKind>,
) -> bool {
    match expression {
        parser::Expression::Boolean(_) => true,
        parser::Expression::Variable(name) =>
            boolean_locals.contains(name)
                || boolean_locals.contains(&format!("@boolean:{name}"))
                || known.get(name) == Some(&FunctionReturnKind::Boolean),
        parser::Expression::Binary { op, .. } => matches!(op,
            parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater
            | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual
            | parser::BinaryOp::And | parser::BinaryOp::Or),
        parser::Expression::MethodCall { name, .. } => matches!(name.as_str(), "contains" | "includes"),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                runtime_expression_is_boolean_for_function(&method, boolean_locals, known)
            } else {
                name == "file.isdir" || known.get(name) == Some(&FunctionReturnKind::Boolean)
            }
        },
        _ => false,
    }
}

fn collect_runtime_boolean_private_names(
    statements: &[parser::Statement],
    known: &HashMap<String, FunctionReturnKind>,
) -> HashSet<String> {
    let private_names = collect_runtime_private_names(statements);
    let mut boolean_names = HashSet::new();
    let mut other_names = HashSet::new();
    fn visit(
        statements: &[parser::Statement],
        private_names: &HashSet<String>,
        known: &HashMap<String, FunctionReturnKind>,
        booleans: &mut HashSet<String>,
        others: &mut HashSet<String>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::PrivateAssign { name, value }
                | parser::Statement::Assign { name, value, .. } if private_names.contains(name) => {
                    if runtime_expression_is_boolean_for_function(value, booleans, known) {
                        booleans.insert(name.clone());
                    } else {
                        others.insert(name.clone());
                    }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, private_names, known, booleans, others);
                    visit(else_branch, private_names, known, booleans, others);
                }
                parser::Statement::While { body, .. } =>
                    visit(body, private_names, known, booleans, others),
                _ => {}
            }
        }
    }
    visit(statements, &private_names, known, &mut boolean_names, &mut other_names);
    boolean_names.retain(|name| !other_names.contains(name));
    boolean_names
}

fn collect_runtime_string_private_names(
    statements: &[parser::Statement],
    parameters: &[String],
    parameter_types: &[bool],
    known: &HashMap<String, FunctionReturnKind>,
) -> HashSet<String> {
    let private_names = collect_runtime_private_names(statements);
    let mut string_names = HashSet::new();
    let mut other_names = HashSet::new();
    fn visit(
        statements: &[parser::Statement],
        private_names: &HashSet<String>,
        parameters: &[String],
        parameter_types: &[bool],
        known: &HashMap<String, FunctionReturnKind>,
        strings: &mut HashSet<String>,
        others: &mut HashSet<String>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::PrivateAssign { name, value }
                | parser::Statement::Assign { name, value, .. } if private_names.contains(name) => {
                    if runtime_expression_is_string_for_function(value, parameters, parameter_types, strings, known) {
                        strings.insert(name.clone());
                    } else {
                        others.insert(name.clone());
                    }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, private_names, parameters, parameter_types, known, strings, others);
                    visit(else_branch, private_names, parameters, parameter_types, known, strings, others);
                }
                parser::Statement::While { body, .. } =>
                    visit(body, private_names, parameters, parameter_types, known, strings, others),
                _ => {}
            }
        }
    }
    visit(statements, &private_names, parameters, parameter_types, known, &mut string_names, &mut other_names);
    fn mark_string_slice_comparisons(
        expression: &parser::Expression,
        private_names: &HashSet<String>,
        forced_strings: &mut HashSet<String>,
    ) {
        match expression {
            parser::Expression::Binary { left, op, right } => {
                if matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual) {
                    let is_string_slice = |candidate: &parser::Expression| match candidate {
                        parser::Expression::MethodCall { receiver, name, .. } if name == "slice" => matches!(receiver.as_ref(), parser::Expression::Variable(variable) if private_names.contains(variable)),
                        parser::Expression::Call { name, arguments } => runtime_dotted_method_expression(name, arguments).is_some_and(|method| matches!(method, parser::Expression::MethodCall { receiver, name, .. } if name == "slice" && matches!(*receiver, parser::Expression::Variable(ref variable) if private_names.contains(variable)))),
                        _ => false,
                    };
                    if (is_string_slice(left) && matches!(right.as_ref(), parser::Expression::String(_)))
                        || (is_string_slice(right) && matches!(left.as_ref(), parser::Expression::String(_))) {
                        let receiver_name = match if is_string_slice(left) { left.as_ref() } else { right.as_ref() } {
                            parser::Expression::MethodCall { receiver, .. } => match receiver.as_ref() { parser::Expression::Variable(name) => Some(name.clone()), _ => None },
                            parser::Expression::Call { name, arguments } => runtime_dotted_method_expression(name, arguments).and_then(|method| match method { parser::Expression::MethodCall { receiver, .. } => match *receiver { parser::Expression::Variable(name) => Some(name), _ => None }, _ => None }),
                            _ => None,
                        };
                        if let Some(name) = receiver_name { forced_strings.insert(name); }
                    }
                }
                mark_string_slice_comparisons(left, private_names, forced_strings);
                mark_string_slice_comparisons(right, private_names, forced_strings);
            }
            parser::Expression::MethodCall { receiver, arguments, .. } => {
                mark_string_slice_comparisons(receiver, private_names, forced_strings);
                for argument in arguments { mark_string_slice_comparisons(argument, private_names, forced_strings); }
            }
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) { mark_string_slice_comparisons(&method, private_names, forced_strings); }
                else { for argument in arguments { mark_string_slice_comparisons(argument, private_names, forced_strings); } }
            }
            _ => {}
        }
    }
    fn visit_forced_string_comparisons(
        statements: &[parser::Statement],
        private_names: &HashSet<String>,
        forced_strings: &mut HashSet<String>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::If { condition, then_branch, else_branch } => {
                    mark_string_slice_comparisons(condition, private_names, forced_strings);
                    visit_forced_string_comparisons(then_branch, private_names, forced_strings);
                    visit_forced_string_comparisons(else_branch, private_names, forced_strings);
                }
                parser::Statement::While { condition, body } => {
                    mark_string_slice_comparisons(condition, private_names, forced_strings);
                    visit_forced_string_comparisons(body, private_names, forced_strings);
                }
                parser::Statement::Print(expression) | parser::Statement::Expression(expression) | parser::Statement::Return(expression) | parser::Statement::Exit(expression) | parser::Statement::ExitApp(expression) => mark_string_slice_comparisons(expression, private_names, forced_strings),
                parser::Statement::Assign { value, .. } | parser::Statement::PrivateAssign { value, .. } | parser::Statement::CompoundAssign { value, .. } => mark_string_slice_comparisons(value, private_names, forced_strings),
                _ => {}
            }
        }
    }
    let mut forced_strings = HashSet::new();
    visit_forced_string_comparisons(statements, &private_names, &mut forced_strings);
    fn propagate_string_sources(statements: &[parser::Statement], forced_strings: &mut HashSet<String>) {
        for statement in statements {
            match statement {
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } if forced_strings.contains(name) => {
                    if let parser::Expression::Variable(source) = value { forced_strings.insert(source.clone()); }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    propagate_string_sources(then_branch, forced_strings);
                    propagate_string_sources(else_branch, forced_strings);
                }
                parser::Statement::While { body, .. } => propagate_string_sources(body, forced_strings),
                _ => {}
            }
        }
    }
    propagate_string_sources(statements, &mut forced_strings);
    for name in forced_strings { string_names.insert(name.clone()); other_names.remove(&name); }
    string_names.retain(|name| !other_names.contains(name));
    string_names
}

fn collect_runtime_array_private_names(
    statements: &[parser::Statement],
    parameters: &[String],
    parameter_types: &[bool],
    known: &HashMap<String, FunctionReturnKind>,
    known_arrays: &HashSet<String>,
) -> HashSet<String> {
    let private_names = collect_runtime_private_names(statements);
    let mut arrays = known_arrays.clone();
    fn visit(
        statements: &[parser::Statement],
        private_names: &HashSet<String>,
        parameters: &[String],
        parameter_types: &[bool],
        known: &HashMap<String, FunctionReturnKind>,
        known_arrays: &HashSet<String>,
        arrays: &mut HashSet<String>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::PrivateAssign { name, value }
                | parser::Statement::Assign { name, value, .. } if private_names.contains(name) => {
                    let is_array = match value {
                        parser::Expression::Array(_) => true,
                        parser::Expression::Call { name, arguments } => {
                            if let Some(parser::Expression::MethodCall { receiver, name: method, .. }) = runtime_dotted_method_expression(name, arguments) {
                                matches!(method.as_str(), "slice" | "splice") && match *receiver {
                                    parser::Expression::Variable(variable) => arrays.contains(&variable),
                                    parser::Expression::Array(_) => true,
                                    _ => false,
                                }
                            } else {
                                matches!(name.as_str(), "file.list" | "getkey") || known_arrays.contains(name)
                            }
                        },
                        parser::Expression::Variable(variable) => arrays.contains(variable),
                        parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") => {
                            if let parser::Expression::Variable(variable) = &**receiver { arrays.contains(variable) } else { matches!(&**receiver, parser::Expression::Array(_)) }
                        }
                        _ => false,
                    };
                    if is_array { arrays.insert(name.clone()); } else { arrays.remove(name); }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, private_names, parameters, parameter_types, known, known_arrays, arrays);
                    visit(else_branch, private_names, parameters, parameter_types, known, known_arrays, arrays);
                }
                parser::Statement::While { body, .. } =>
                    visit(body, private_names, parameters, parameter_types, known, known_arrays, arrays),
                _ => {}
            }
        }
    }
    visit(statements, &private_names, parameters, parameter_types, known, known_arrays, &mut arrays);
    arrays
}

fn collect_runtime_array_depth_private_names(
    statements: &[parser::Statement],
    parameters: &[String],
    array_parameter_depths: &[usize],
    known_array_depths: &HashMap<String, usize>,
) -> HashMap<String, usize> {
    let private_names = collect_runtime_private_names(statements);
    let mut depths = HashMap::new();
    for (index, parameter) in parameters.iter().enumerate() {
        let depth = array_parameter_depths.get(index).copied().unwrap_or(0);
        if depth > 0 { depths.insert(parameter.clone(), depth); }
    }
    fn expression_depth(
        expression: &parser::Expression,
        depths: &HashMap<String, usize>,
        known_array_depths: &HashMap<String, usize>,
    ) -> usize {
        match expression {
            parser::Expression::Array(items) => {
                if items.is_empty() { return 1; }
                let child_depths = items.iter().map(|item| expression_depth(item, depths, known_array_depths)).collect::<Vec<_>>();
                if child_depths.iter().all(|depth| *depth > 0) {
                    1 + child_depths.into_iter().min().unwrap_or(0)
                } else {
                    1
                }
            }
            parser::Expression::Variable(name) =>
                depths.get(name).copied().or_else(|| known_array_depths.get(name).copied()).unwrap_or(0),
            parser::Expression::Index(receiver, _) => expression_depth(receiver, depths, known_array_depths).saturating_sub(1),
            parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") =>
                expression_depth(receiver, depths, known_array_depths),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_depth(&method, depths, known_array_depths)
                } else if matches!(name.as_str(), "file.list" | "getkey") {
                    1
                } else {
                    known_array_depths.get(name).copied().unwrap_or(0)
                }
            }
            _ => 0,
        }
    }
    fn visit(
        statements: &[parser::Statement],
        private_names: &HashSet<String>,
        known_array_depths: &HashMap<String, usize>,
        depths: &mut HashMap<String, usize>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value }
                    if private_names.contains(name) => {
                    let depth = expression_depth(value, depths, known_array_depths);
                    if depth == 0 { depths.remove(name); } else { depths.insert(name.clone(), depth); }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, private_names, known_array_depths, depths);
                    visit(else_branch, private_names, known_array_depths, depths);
                }
                parser::Statement::While { body, .. } =>
                    visit(body, private_names, known_array_depths, depths),
                _ => {}
            }
        }
    }
    visit(statements, &private_names, known_array_depths, &mut depths);
    depths
}

fn strip_runtime_array_marker(local: &str) -> Option<&str> {
    if let Some(name) = local.strip_prefix("@array:") {
        return Some(name);
    }
    let rest = local.strip_prefix("@array")?;
    let (depth, name) = rest.split_once(':')?;
    (depth.parse::<usize>().ok().is_some_and(|depth| depth >= 2)).then_some(name)
}

fn c_runtime_array_depth(
    expression: &parser::Expression,
    locals: &HashMap<String, String>,
    functions: &HashMap<String, UserFunction>,
) -> usize {
    match expression {
        parser::Expression::Array(items) => {
            if items.is_empty() { return 1; }
            let depths = items.iter().map(|item| c_runtime_array_depth(item, locals, functions)).collect::<Vec<_>>();
            if depths.iter().all(|depth| *depth > 0) { 1 + depths.into_iter().min().unwrap_or(0) } else { 1 }
        }
        parser::Expression::Variable(name) => locals.get(name).and_then(|local| {
            if local.starts_with("@globalarray:") || local.starts_with("@array:") {
                Some(1)
            } else {
                let rest = local.strip_prefix("@array")?;
                let (depth, _) = rest.split_once(':')?;
                depth.parse::<usize>().ok().filter(|depth| *depth >= 2)
            }
        }).unwrap_or(0),
        parser::Expression::Index(receiver, _) => c_runtime_array_depth(receiver, locals, functions).saturating_sub(1),
        parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") =>
            c_runtime_array_depth(receiver, locals, functions),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                c_runtime_array_depth(&method, locals, functions)
            } else if matches!(name.as_str(), "file.list" | "getkey")
                || functions.get(name).is_some_and(|function| function.runtime_array_return_depth > 0) {
                functions.get(name).map(|function| function.runtime_array_return_depth).filter(|depth| *depth > 0).unwrap_or(1)
            } else {
                0
            }
        }
        _ => 0,
    }
}

fn runtime_parameter_is_string(parameters: &[String], parameter_types: &[bool], name: &str) -> bool {
    parameters.iter().position(|parameter| parameter == name)
        .and_then(|index| parameter_types.get(index))
        .copied()
        .unwrap_or(false)
}

fn runtime_c_parameter_is_string(parameters: &HashMap<String, usize>, parameter_types: &[bool], name: &str) -> bool {
    parameters.get(name)
        .and_then(|index| parameter_types.get(*index))
        .copied()
        .unwrap_or(false)
}

fn infer_runtime_string_parameters(
    function: &UserFunction,
    callsite_types: Option<&Vec<Option<bool>>>,
    conflicting_calls: bool,
 ) -> Option<Vec<bool>> {
    if function.parameters.is_empty() { return Some(Vec::new()); }
    let mut string_parameters = HashSet::new();
    let mut other_parameters: HashSet<String> = HashSet::new();

    fn mark_non_string(expression: &parser::Expression, parameters: &[String], marked: &mut HashSet<String>) {
        match expression {
            parser::Expression::Variable(name) if parameters.contains(name) => { marked.insert(name.clone()); }
            parser::Expression::Binary { left, right, .. } => {
                mark_non_string(left, parameters, marked);
                mark_non_string(right, parameters, marked);
            }
            parser::Expression::UnaryMinus(value) => mark_non_string(value, parameters, marked),
            parser::Expression::Call { arguments, .. } | parser::Expression::Array(arguments) => {
                for argument in arguments { mark_non_string(argument, parameters, marked); }
            }
            _ => {}
        }
    }

    fn visit_expression(expression: &parser::Expression, parameters: &[String], strings: &mut HashSet<String>, others: &mut HashSet<String>) {
        match expression {
            parser::Expression::Binary { left, op, right } => {
                if *op == parser::BinaryOp::Add {
                    match (&**left, &**right) {
                        (parser::Expression::Variable(name), parser::Expression::String(_))
                        | (parser::Expression::String(_), parser::Expression::Variable(name))
                            if parameters.contains(name) => { strings.insert(name.clone()); }
                        // Addition of two parameters is type-ambiguous. Let call-site
                        // inference decide whether they are strings or numbers.
                        (parser::Expression::Variable(_), parser::Expression::Variable(_)) => {}
                        (parser::Expression::Variable(name), parser::Expression::Call { .. })
                        | (parser::Expression::Call { .. }, parser::Expression::Variable(name))
                            if parameters.contains(name) => { strings.insert(name.clone()); }
                        (parser::Expression::Call { .. }, parser::Expression::String(_))
                        | (parser::Expression::String(_), parser::Expression::Call { .. })
                        | (parser::Expression::FileRead(_), parser::Expression::String(_))
                        | (parser::Expression::String(_), parser::Expression::FileRead(_)) => {}
                        _ => mark_non_string(expression, parameters, others),
                    }
                    visit_expression(left, parameters, strings, others);
                    visit_expression(right, parameters, strings, others);
                    return;
                }
                let string_comparison = matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual);
                if string_comparison {
                    match (&**left, &**right) {
                        (parser::Expression::Variable(name), parser::Expression::String(_))
                        | (parser::Expression::String(_), parser::Expression::Variable(name))
                            if parameters.contains(name) => { strings.insert(name.clone()); }
                        (parser::Expression::Variable(left), parser::Expression::Variable(right))
                            if parameters.contains(left) && parameters.contains(right) => {
                                strings.insert(left.clone());
                                strings.insert(right.clone());
                            }
                        _ => mark_non_string(expression, parameters, others),
                    }
                } else {
                    mark_non_string(expression, parameters, others);
                }
                visit_expression(left, parameters, strings, others);
                visit_expression(right, parameters, strings, others);
            }
            parser::Expression::UnaryMinus(value) => {
                mark_non_string(value, parameters, others);
                visit_expression(value, parameters, strings, others);
            }
            parser::Expression::Call { name, arguments } if name == "file.isdir" || name == "input" || name == "env.get" || name == "listinput" || name == "stringtonumber" || name == "hexstringtonumber" || name == "warn" || name == "info" => {
                for argument in arguments {
                    if let parser::Expression::Variable(variable) = argument {
                        if parameters.contains(variable) { strings.insert(variable.clone()); }
                    } else {
                        visit_expression(argument, parameters, strings, others);
                    }
                }
            }
            parser::Expression::Call { name, arguments } if matches!(name.as_str(),
                "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow"
                | "numbertostring" | "numbertohexstring" | "time.sleep" | "random.secure"
            ) => {
                for argument in arguments {
                    mark_non_string(argument, parameters, others);
                    visit_expression(argument, parameters, strings, others);
                }
            }
            parser::Expression::Call { arguments, .. } => {
                for argument in arguments { visit_expression(argument, parameters, strings, others); }
            }
            parser::Expression::Array(arguments) => {
                for argument in arguments {
                    mark_non_string(argument, parameters, others);
                    visit_expression(argument, parameters, strings, others);
                }
            }
            parser::Expression::Index(receiver, index) => {
                if let parser::Expression::Variable(name) = &**receiver {
                    if parameters.contains(name) { strings.insert(name.clone()); }
                } else {
                    visit_expression(receiver, parameters, strings, others);
                }
                mark_non_string(index, parameters, others);
                visit_expression(index, parameters, strings, others);
            }
            parser::Expression::MethodCall { receiver, name, arguments } => {
                if let parser::Expression::Variable(variable) = &**receiver {
                    if parameters.contains(variable) { strings.insert(variable.clone()); }
                } else {
                    visit_expression(receiver, parameters, strings, others);
                }
                if name == "indexof" {
                    for argument in arguments {
                        if let parser::Expression::Variable(variable) = argument {
                            if parameters.contains(variable) { strings.insert(variable.clone()); }
                        } else {
                            visit_expression(argument, parameters, strings, others);
                        }
                    }
                } else {
                    for argument in arguments { mark_non_string(argument, parameters, others); }
                }
            }
            parser::Expression::Property { receiver, name } if name == "length" => {
                if let parser::Expression::Variable(variable) = &**receiver {
                    if parameters.contains(variable) { strings.insert(variable.clone()); }
                    else { mark_non_string(receiver, parameters, others); }
                } else {
                    visit_expression(receiver, parameters, strings, others);
                }
            }
            parser::Expression::Property { receiver, .. } => mark_non_string(receiver, parameters, others),
            parser::Expression::FileRead(receiver) => {
                if let parser::Expression::Variable(name) = &**receiver {
                    if parameters.contains(name) { strings.insert(name.clone()); }
                }
                visit_expression(receiver, parameters, strings, others);
            }
            _ => {}
        }
    }

    fn visit_statements(statements: &[parser::Statement], parameters: &[String], strings: &mut HashSet<String>, others: &mut HashSet<String>) {
        for statement in statements {
            match statement {
                parser::Statement::Return(expression) | parser::Statement::Exit(expression) | parser::Statement::ExitApp(expression)
                | parser::Statement::Expression(expression) => visit_expression(expression, parameters, strings, others),
                parser::Statement::Print(expression) => visit_expression(expression, parameters, strings, others),
                parser::Statement::Assign { value, .. } | parser::Statement::PrivateAssign { value, .. } => visit_expression(value, parameters, strings, others),
                parser::Statement::CompoundAssign { name, op, value } => {
                    if parameters.contains(name) {
                        if *op == parser::BinaryOp::Add
                            && (matches!(value, parser::Expression::String(_) | parser::Expression::FileRead(_))
                                || matches!(value, parser::Expression::Call { .. })
                                || matches!(value, parser::Expression::Variable(parameter) if strings.contains(parameter))) {
                            strings.insert(name.clone());
                        } else {
                            others.insert(name.clone());
                        }
                    }
                    visit_expression(value, parameters, strings, others);
                }
                parser::Statement::Increment { name, .. } => { if parameters.contains(name) { others.insert(name.clone()); } }
                parser::Statement::If { condition, then_branch, else_branch } => {
                    visit_expression(condition, parameters, strings, others);
                    visit_statements(then_branch, parameters, strings, others);
                    visit_statements(else_branch, parameters, strings, others);
                }
                parser::Statement::While { condition, body } => {
                    visit_expression(condition, parameters, strings, others);
                    visit_statements(body, parameters, strings, others);
                }
                parser::Statement::FileWrite { path, contents, .. } => {
                    visit_expression(path, parameters, strings, others);
                    visit_expression(contents, parameters, strings, others);
                }
                parser::Statement::FileCreate(path) | parser::Statement::FileDelete(path) => visit_expression(path, parameters, strings, others),
                parser::Statement::FileRename { source, destination } => {
                    visit_expression(source, parameters, strings, others);
                    visit_expression(destination, parameters, strings, others);
                }
                _ => {}
            }
        }
    }

    fn string_slice_receiver(expression: &parser::Expression) -> Option<String> {
        match expression {
            parser::Expression::MethodCall { receiver, name, .. } if name == "slice" => match receiver.as_ref() { parser::Expression::Variable(name) => Some(name.clone()), _ => None },
            parser::Expression::Call { name, arguments } => runtime_dotted_method_expression(name, arguments).and_then(|method| match method { parser::Expression::MethodCall { receiver, name, .. } if name == "slice" => match *receiver { parser::Expression::Variable(name) => Some(name), _ => None }, _ => None }),
            _ => None,
        }
    }
    fn collect_string_slice_receivers(expression: &parser::Expression, receivers: &mut HashSet<String>) {
        match expression {
            parser::Expression::Binary { left, op, right } => {
                if matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual) {
                    if matches!(right.as_ref(), parser::Expression::String(_)) { if let Some(name) = string_slice_receiver(left) { receivers.insert(name); } }
                    if matches!(left.as_ref(), parser::Expression::String(_)) { if let Some(name) = string_slice_receiver(right) { receivers.insert(name); } }
                }
                collect_string_slice_receivers(left, receivers);
                collect_string_slice_receivers(right, receivers);
            }
            parser::Expression::MethodCall { receiver, arguments, .. } => { collect_string_slice_receivers(receiver, receivers); for argument in arguments { collect_string_slice_receivers(argument, receivers); } }
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) { collect_string_slice_receivers(&method, receivers); }
                else { for argument in arguments { collect_string_slice_receivers(argument, receivers); } }
            }
            _ => {}
        }
    }
    fn propagate_string_slice_parameters(
        statements: &[parser::Statement], receivers: &HashSet<String>, parameters: &[String], string_parameters: &mut HashSet<String>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } if receivers.contains(name) => {
                    if let parser::Expression::Variable(source) = value { if parameters.contains(source) { string_parameters.insert(source.clone()); } }
                }
                parser::Statement::If { condition, then_branch, else_branch } => {
                    let mut nested = HashSet::new(); collect_string_slice_receivers(condition, &mut nested);
                    propagate_string_slice_parameters(then_branch, &nested, parameters, string_parameters);
                    propagate_string_slice_parameters(else_branch, &nested, parameters, string_parameters);
                }
                parser::Statement::While { condition, body } => {
                    let mut nested = HashSet::new(); collect_string_slice_receivers(condition, &mut nested);
                    propagate_string_slice_parameters(body, &nested, parameters, string_parameters);
                }
                _ => {}
            }
        }
    }
    let mut slice_receivers = HashSet::new();
    fn collect_statement_slice_receivers(statements: &[parser::Statement], receivers: &mut HashSet<String>) {
        for statement in statements {
            match statement {
                parser::Statement::If { condition, then_branch, else_branch } => { collect_string_slice_receivers(condition, receivers); collect_statement_slice_receivers(then_branch, receivers); collect_statement_slice_receivers(else_branch, receivers); }
                parser::Statement::While { condition, body } => { collect_string_slice_receivers(condition, receivers); collect_statement_slice_receivers(body, receivers); }
                _ => {}
            }
        }
    }
    collect_statement_slice_receivers(&function.body, &mut slice_receivers);
    for receiver in &slice_receivers { if function.parameters.contains(receiver) { string_parameters.insert(receiver.clone()); } }
    propagate_string_slice_parameters(&function.body, &slice_receivers, &function.parameters, &mut string_parameters);
    let mut parameter_types = Vec::with_capacity(function.parameters.len());
    for (index, parameter) in function.parameters.iter().enumerate() {
        let body_has_type = string_parameters.contains(parameter) || other_parameters.contains(parameter);
        if conflicting_calls && !body_has_type {
            parameter_types.push(true);
            continue;
        }
        let callsite_type = if conflicting_calls {
            None
        } else {
            callsite_types.and_then(|types| types.get(index)).copied().flatten()
        };
        let is_string = string_parameters.contains(parameter) || callsite_type == Some(true);
        let is_other = other_parameters.contains(parameter) || callsite_type == Some(false);
        if is_string && is_other {
            parameter_types.push(true);
        } else {
            parameter_types.push(is_string);
        }
    }
    Some(parameter_types)
}

fn infer_callsite_parameter_types(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
) -> (HashMap<String, Vec<Option<bool>>>, HashSet<String>) {
    fn expression_type(
        expression: &parser::Expression,
        functions: &HashMap<String, UserFunction>,
        variables: &HashMap<String, bool>,
    ) -> Option<bool> {
        match expression {
            parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => Some(true),
            parser::Expression::Number(_) => Some(false),
            parser::Expression::Variable(name) => variables.get(name).copied(),
            parser::Expression::UnaryMinus(value) => (expression_type(value, functions, variables) == Some(false)).then_some(false),
            parser::Expression::Binary { left, op, right } => {
                let left_type = expression_type(left, functions, variables);
                let right_type = expression_type(right, functions, variables);
                match op {
                    parser::BinaryOp::Add if left_type == Some(true) || right_type == Some(true) => Some(true),
                    parser::BinaryOp::Add if left_type == Some(false) && right_type == Some(false) => Some(false),
                    parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder
                        if left_type == Some(false) && right_type == Some(false) => Some(false),
                    _ => None,
                }
            }
            parser::Expression::Property { .. } => Some(false),
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "slice" | "tolowercase" | "touppercase") => Some(true),
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "length" | "indexof" | "contains" | "includes") => Some(false),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_type(&method, functions, variables)
                } else {
                    functions.get(name)
                        .and_then(|function| function.runtime_kind)
                        .and_then(|kind| match kind {
                            FunctionReturnKind::String => Some(true),
                            FunctionReturnKind::Number => Some(false),
                            FunctionReturnKind::Boolean => None,
                        })
                        .or_else(|| matches!(name.as_str(),
                            "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send"
                        ).then_some(false))
                        .or_else(|| matches!(name.as_str(),
                            "input" | "numbertohexstring" | "numbertostring" | "rpls" | "replacescreen" | "rplacescreen"
                            | "system.info" | "terminal.info" | "getconsolesize" | "random.secure" | "stdin.read" | "args.get" | "env.get"
                            | "net.receive" | "net.udp.receive" | "cursor.hide" | "cursor.show"
                        ).then_some(true))
                }
            },
            _ => None,
        }
    }

    fn collect_top_level_variable_types(
        statements: &[parser::Statement],
        functions: &HashMap<String, UserFunction>,
    ) -> HashMap<String, bool> {
        let mut variables = HashMap::new();
        let mut conflicts = HashSet::new();
        for statement in statements {
            let assignment = match statement {
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } => Some((name, value)),
                _ => None,
            };
            if let Some((name, value)) = assignment {
                let Some(value_type) = expression_type(value, functions, &variables) else {
                    variables.remove(name);
                    conflicts.insert(name.clone());
                    continue;
                };
                if conflicts.contains(name) { continue; }
                match variables.get(name) {
                    Some(previous) if *previous != value_type => {
                        variables.remove(name);
                        conflicts.insert(name.clone());
                    }
                    _ => { variables.insert(name.clone(), value_type); }
                }
            }
        }
        variables
    }

    fn visit_expression(
        expression: &parser::Expression,
        functions: &HashMap<String, UserFunction>,
        variables: &HashMap<String, bool>,
        hints: &mut HashMap<String, Vec<Option<bool>>>,
        conflicts: &mut HashSet<String>,
    ) {
        match expression {
            parser::Expression::Call { name, arguments } => {
                if let Some(function) = functions.get(name) {
                    let mut aliases = vec![name.clone()];
                    let mut target = function.runtime_alias_target.clone();
                    while let Some(alias_target) = target {
                        if aliases.contains(&alias_target) { break; }
                        aliases.push(alias_target.clone());
                        target = functions.get(&alias_target).and_then(|function| function.runtime_alias_target.clone());
                    }
                    for function_name in aliases {
                        let Some(aliased_function) = functions.get(&function_name) else { continue; };
                        let entry = hints.entry(function_name.clone()).or_insert_with(|| vec![None; aliased_function.parameters.len()]);
                        for (index, argument) in arguments.iter().enumerate().take(entry.len()) {
                            if let Some(argument_type) = expression_type(argument, functions, variables) {
                                match entry[index] {
                                    None => entry[index] = Some(argument_type),
                                    Some(previous) if previous != argument_type => { conflicts.insert(function_name.clone()); }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                for argument in arguments {
                    visit_expression(argument, functions, variables, hints, conflicts);
                }
            }
            parser::Expression::Array(items) => {
                for item in items { visit_expression(item, functions, variables, hints, conflicts); }
            }
            parser::Expression::Index(receiver, index) => {
                visit_expression(receiver, functions, variables, hints, conflicts);
                visit_expression(index, functions, variables, hints, conflicts);
            }
            parser::Expression::FileRead(path) | parser::Expression::UnaryMinus(path) => {
                visit_expression(path, functions, variables, hints, conflicts);
            }
            parser::Expression::MethodCall { receiver, arguments, .. } => {
                visit_expression(receiver, functions, variables, hints, conflicts);
                for argument in arguments { visit_expression(argument, functions, variables, hints, conflicts); }
            }
            parser::Expression::Property { receiver, .. } => visit_expression(receiver, functions, variables, hints, conflicts),
            parser::Expression::Binary { left, right, .. } => {
                visit_expression(left, functions, variables, hints, conflicts);
                visit_expression(right, functions, variables, hints, conflicts);
            }
            _ => {}
        }
    }

    fn visit_statements(
        statements: &[parser::Statement],
        functions: &HashMap<String, UserFunction>,
        variables: &HashMap<String, bool>,
        hints: &mut HashMap<String, Vec<Option<bool>>>,
        conflicts: &mut HashSet<String>,
    ) {
        let mut current_variables = variables.clone();
        for statement in statements {
            match statement {
                parser::Statement::Print(expression) | parser::Statement::Expression(expression)
                | parser::Statement::Return(expression) | parser::Statement::Exit(expression)
                | parser::Statement::ExitApp(expression) => visit_expression(expression, functions, &current_variables, hints, conflicts),
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } => {
                    visit_expression(value, functions, &current_variables, hints, conflicts);
                    if let Some(value_type) = expression_type(value, functions, &current_variables) {
                        current_variables.insert(name.clone(), value_type);
                    } else {
                        current_variables.remove(name);
                    }
                }
                parser::Statement::CompoundAssign { name, value, .. } => {
                    visit_expression(value, functions, &current_variables, hints, conflicts);
                    if let Some(value_type) = expression_type(value, functions, &current_variables) { current_variables.insert(name.clone(), value_type); }
                }
                parser::Statement::FileWrite { path, contents, .. } => {
                    visit_expression(path, functions, &current_variables, hints, conflicts);
                    visit_expression(contents, functions, &current_variables, hints, conflicts);
                }
                parser::Statement::FileCreate(path) | parser::Statement::FileDelete(path) => visit_expression(path, functions, &current_variables, hints, conflicts),
                parser::Statement::FileRename { source, destination } => {
                    visit_expression(source, functions, &current_variables, hints, conflicts);
                    visit_expression(destination, functions, &current_variables, hints, conflicts);
                }
                parser::Statement::If { condition, then_branch, else_branch } => {
                    visit_expression(condition, functions, &current_variables, hints, conflicts);
                    let mut then_variables = current_variables.clone();
                    let mut else_variables = current_variables.clone();
                    visit_statements(then_branch, functions, &then_variables, hints, conflicts);
                    visit_statements(else_branch, functions, &else_variables, hints, conflicts);
                    current_variables.retain(|name, value_type| then_variables.get(name) == Some(value_type) && else_variables.get(name) == Some(value_type));
                }
                parser::Statement::While { condition, body } => {
                    visit_expression(condition, functions, &current_variables, hints, conflicts);
                    let mut body_variables = current_variables.clone();
                    visit_statements(body, functions, &body_variables, hints, conflicts);
                }
                parser::Statement::Function { parameters: function_parameters, body, .. } => {
                    let mut function_variables = current_variables.clone();
                    for parameter in function_parameters { function_variables.remove(parameter); }
                    visit_statements(body, functions, &function_variables, hints, conflicts);
                }
                _ => {}
            }
        }
    }

    let variables = collect_top_level_variable_types(statements, functions);
    let mut hints = HashMap::new();
    let mut conflicts = HashSet::new();
    visit_statements(statements, functions, &variables, &mut hints, &mut conflicts);
    (hints, conflicts)
}

fn infer_callsite_array_parameter_depths(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
) -> HashMap<String, Vec<usize>> {
    fn expression_depth(
        expression: &parser::Expression,
        arrays: &HashMap<String, usize>,
        functions: &HashMap<String, UserFunction>,
    ) -> usize {
        match expression {
            parser::Expression::Array(items) => {
                if items.is_empty() { return 1; }
                let depths = items.iter().map(|item| expression_depth(item, arrays, functions)).collect::<Vec<_>>();
                if depths.iter().all(|depth| *depth > 0) { 1 + depths.into_iter().min().unwrap_or(0) } else { 1 }
            }
            parser::Expression::Variable(name) => arrays.get(name).copied().unwrap_or(0),
            parser::Expression::Index(receiver, _) => expression_depth(receiver, arrays, functions).saturating_sub(1),
            parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") =>
                expression_depth(receiver, arrays, functions),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_depth(&method, arrays, functions)
                } else if matches!(name.as_str(), "file.list" | "getkey")
                    || functions.get(name).is_some_and(|function| function.runtime_array_return_depth > 0) {
                    functions.get(name).map(|function| function.runtime_array_return_depth).filter(|depth| *depth > 0).unwrap_or(1)
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
    fn collect_expression(
        expression: &parser::Expression,
        arrays: &HashMap<String, usize>,
        functions: &HashMap<String, UserFunction>,
        observations: &mut HashMap<String, Vec<Vec<usize>>>,
    ) {
        match expression {
            parser::Expression::Call { name, arguments } => {
                if let Some(function) = functions.get(name) {
                    let values = arguments.iter().map(|argument| expression_depth(argument, arrays, functions)).collect::<Vec<_>>();
                    let mut aliases = vec![name.clone()];
                    let mut target = function.runtime_alias_target.clone();
                    while let Some(alias_target) = target {
                        if aliases.contains(&alias_target) { break; }
                        aliases.push(alias_target.clone());
                        target = functions.get(&alias_target).and_then(|function| function.runtime_alias_target.clone());
                    }
                    for function_name in aliases {
                        observations.entry(function_name).or_default().push(values.clone());
                    }
                }
                for argument in arguments { collect_expression(argument, arrays, functions, observations); }
            }
            parser::Expression::MethodCall { receiver, arguments, .. } => {
                collect_expression(receiver, arrays, functions, observations);
                for argument in arguments { collect_expression(argument, arrays, functions, observations); }
            }
            parser::Expression::Array(items) => {
                for item in items { collect_expression(item, arrays, functions, observations); }
            }
            parser::Expression::Index(receiver, index) | parser::Expression::Binary { left: receiver, right: index, .. } => {
                collect_expression(receiver, arrays, functions, observations);
                collect_expression(index, arrays, functions, observations);
            }
            parser::Expression::FileRead(path) | parser::Expression::UnaryMinus(path) =>
                collect_expression(path, arrays, functions, observations),
            parser::Expression::Property { receiver, .. } =>
                collect_expression(receiver, arrays, functions, observations),
            _ => {}
        }
    }
    fn collect_statements(
        statements: &[parser::Statement],
        arrays: &mut HashMap<String, usize>,
        functions: &HashMap<String, UserFunction>,
        observations: &mut HashMap<String, Vec<Vec<usize>>>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Print(value) | parser::Statement::Expression(value)
                | parser::Statement::Exit(value) | parser::Statement::ExitApp(value)
                | parser::Statement::Return(value) | parser::Statement::FileCreate(value)
                | parser::Statement::FileDelete(value) => collect_expression(value, arrays, functions, observations),
                parser::Statement::FileWrite { path, contents, .. } => {
                    collect_expression(path, arrays, functions, observations);
                    collect_expression(contents, arrays, functions, observations);
                }
                parser::Statement::FileRename { source, destination } => {
                    collect_expression(source, arrays, functions, observations);
                    collect_expression(destination, arrays, functions, observations);
                }
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } => {
                    collect_expression(value, arrays, functions, observations);
                    let depth = expression_depth(value, arrays, functions);
                    if depth == 0 { arrays.remove(name); } else { arrays.insert(name.clone(), depth); }
                }
                parser::Statement::CompoundAssign { value, .. } => collect_expression(value, arrays, functions, observations),
                parser::Statement::If { condition, then_branch, else_branch } => {
                    collect_expression(condition, arrays, functions, observations);
                    let mut then_arrays = arrays.clone();
                    let mut else_arrays = arrays.clone();
                    collect_statements(then_branch, &mut then_arrays, functions, observations);
                    collect_statements(else_branch, &mut else_arrays, functions, observations);
                    arrays.retain(|name, _| then_arrays.contains_key(name) && else_arrays.contains_key(name));
                    for (name, depth) in then_arrays {
                        if let Some(other_depth) = else_arrays.get(&name) {
                            arrays.insert(name, depth.min(*other_depth));
                        }
                    }
                }
                parser::Statement::While { condition, body } => {
                    collect_expression(condition, arrays, functions, observations);
                    let mut body_arrays = arrays.clone();
                    collect_statements(body, &mut body_arrays, functions, observations);
                    for (name, depth) in body_arrays {
                        if let Some(previous) = arrays.get(&name).copied() {
                            arrays.insert(name, previous.min(depth));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut arrays = HashMap::new();
    let mut observations = HashMap::new();
    collect_statements(statements, &mut arrays, functions, &mut observations);
    for function in functions.values() {
        let mut function_arrays = arrays.clone();
        for (index, parameter) in function.parameters.iter().enumerate() {
            let depth = function.runtime_array_parameter_depths.get(index).copied().unwrap_or(0);
            if depth > 0 { function_arrays.insert(parameter.clone(), depth); }
        }
        collect_statements(&function.body, &mut function_arrays, functions, &mut observations);
    }
    observations.into_iter().map(|(name, calls)| {
        let count = functions.get(&name).map_or(0, |function| function.parameters.len());
        let mut result = vec![0usize; count];
        for index in 0..count {
            let depths = calls.iter().map(|call| call.get(index).copied().unwrap_or(0)).collect::<Vec<_>>();
            if !depths.is_empty() && depths.iter().all(|depth| *depth > 0) {
                result[index] = depths.into_iter().min().unwrap_or(0);
            }
        }
        (name, result)
    }).collect()
}

fn infer_function_array_return(
    function: &UserFunction,
    known_arrays: &HashSet<String>,
) -> bool {
    let known_array_depths = known_arrays.iter()
        .map(|name| (name.clone(), 1usize))
        .collect::<HashMap<_, _>>();
    infer_function_array_return_depth(function, &known_array_depths) > 0
}

fn collect_runtime_global_types(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
) -> HashMap<String, FunctionReturnKind> {
    fn collect(
        statements: &[parser::Statement],
        current_function: Option<&str>,
        assignments: &mut Vec<(String, parser::Expression, Option<String>)>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Assign { name, value, .. } => {
                    assignments.push((name.clone(), value.clone(), current_function.map(str::to_owned)));
                }
                parser::Statement::PrivateAssign { name, value } if current_function.is_none() => {
                    assignments.push((name.clone(), value.clone(), None));
                }
                parser::Statement::Function { name, body, .. } => collect(body, Some(name), assignments),
                parser::Statement::If { then_branch, else_branch, .. } => {
                    collect(then_branch, current_function, assignments);
                    collect(else_branch, current_function, assignments);
                }
                parser::Statement::While { body, .. } => collect(body, current_function, assignments),
                _ => {}
            }
        }
    }
    let mut assignments = Vec::new();
    collect(statements, None, &mut assignments);
    let known_functions = functions.iter()
        .filter_map(|(name, function)| function.runtime_kind.map(|kind| (name.clone(), kind)))
        .collect::<HashMap<_, _>>();
    let mut types = HashMap::<String, FunctionReturnKind>::new();
    for _ in 0..assignments.len().max(1) {
        let mut changed = false;
        for (name, expression, function_name) in &assignments {
            if types.contains_key(name) { continue; }
            let (parameters, string_parameters, mut locals) = if let Some(function_name) = function_name {
                if let Some(function) = functions.get(function_name) {
                    let mut locals = collect_runtime_private_names(&function.body);
                    for (index, parameter) in function.parameters.iter().enumerate() {
                        if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                            locals.insert(format!("@array:{parameter}"));
                        }
                    }
                    for local in collect_runtime_string_private_names(
                        &function.body,
                        &function.parameters,
                        &function.runtime_string_parameters,
                        &known_functions,
                    ) {
                        locals.insert(format!("@string:{local}"));
                    }
                    for local in collect_runtime_boolean_private_names(&function.body, &known_functions) {
                        locals.insert(format!("@boolean:{local}"));
                    }
                    for local in collect_runtime_array_private_names(
                        &function.body,
                        &function.parameters,
                        &function.runtime_string_parameters,
                        &known_functions,
                        &HashSet::new(),
                    ) {
                        locals.insert(format!("@array:{local}"));
                    }
                    (function.parameters.as_slice(), function.runtime_string_parameters.as_slice(), locals)
                } else {
                    (&[][..], &[][..], HashSet::new())
                }
            } else {
                (&[][..], &[][..], HashSet::new())
            };
            for (global, kind) in &types {
                locals.insert(global.clone());
                match kind {
                    FunctionReturnKind::String => { locals.insert(format!("@string:{global}")); }
                    FunctionReturnKind::Boolean => { locals.insert(format!("@globalboolean:{global}")); }
                    FunctionReturnKind::Number => {}
                }
            }
            let candidate = infer_function_return_kind(
                &[parser::Statement::Return(expression.clone())],
                parameters,
                &locals,
                string_parameters,
                &known_functions,
            );
            if let Some(kind) = candidate {
                types.insert(name.clone(), kind);
                changed = true;
            }
        }
        if !changed { break; }
    }
    types
}


fn collect_runtime_global_arrays(statements: &[parser::Statement]) -> HashSet<String> {
    fn collect(
        statements: &[parser::Statement],
        in_function: bool,
        assignments: &mut Vec<(String, parser::Expression)>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Assign { name, value, .. } => assignments.push((name.clone(), value.clone())),
                parser::Statement::PrivateAssign { name, value } if !in_function => assignments.push((name.clone(), value.clone())),
                parser::Statement::Function { body, .. } => collect(body, true, assignments),
                parser::Statement::If { then_branch, else_branch, .. } => {
                    collect(then_branch, in_function, assignments);
                    collect(else_branch, in_function, assignments);
                }
                parser::Statement::While { body, .. } => collect(body, in_function, assignments),
                _ => {}
            }
        }
    }
    fn is_array(expression: &parser::Expression, known: &HashSet<String>) -> bool {
        match expression {
            parser::Expression::Array(_) => true,
                        parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) { is_array(&method, known) }
                else { matches!(name.as_str(), "file.list" | "getkey") || known.contains(name) }
            }
            parser::Expression::Variable(name) => known.contains(name),
            parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") =>
                is_array(receiver, known),
            _ => false,
        }
    }
    let mut assignments = Vec::new();
    collect(statements, false, &mut assignments);
    let mut arrays = HashSet::new();
    for _ in 0..assignments.len().max(1) {
        let mut changed = false;
        for (name, expression) in &assignments {
            if !arrays.contains(name) && is_array(expression, &arrays) {
                arrays.insert(name.clone());
                changed = true;
            }
        }
        if !changed { break; }
    }
    arrays
}


fn infer_function_array_return_depth(
    function: &UserFunction,
    known_array_depths: &HashMap<String, usize>,
) -> usize {
    let locals = collect_runtime_array_depth_private_names(
        &function.body,
        &function.parameters,
        &function.runtime_array_parameter_depths,
        known_array_depths,
    );
    fn expression_depth(
        expression: &parser::Expression,
        locals: &HashMap<String, usize>,
        known_array_depths: &HashMap<String, usize>,
    ) -> usize {
        match expression {
            parser::Expression::Array(items) => {
                if items.is_empty() { return 1; }
                let depths = items.iter().map(|item| expression_depth(item, locals, known_array_depths)).collect::<Vec<_>>();
                if depths.iter().all(|depth| *depth > 0) { 1 + depths.into_iter().min().unwrap_or(0) } else { 1 }
            }
            parser::Expression::Variable(name) =>
                locals.get(name).copied().or_else(|| known_array_depths.get(name).copied()).unwrap_or(0),
            parser::Expression::Index(receiver, _) => expression_depth(receiver, locals, known_array_depths).saturating_sub(1),
            parser::Expression::MethodCall { receiver, name, .. } if matches!(name.as_str(), "slice" | "splice") =>
                expression_depth(receiver, locals, known_array_depths),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_depth(&method, locals, known_array_depths)
                } else if matches!(name.as_str(), "file.list" | "getkey") {
                    1
                } else {
                    known_array_depths.get(name).copied().unwrap_or(0)
                }
            }
            _ => 0,
        }
    }
    fn collect_returns(
        statements: &[parser::Statement],
        locals: &HashMap<String, usize>,
        known_array_depths: &HashMap<String, usize>,
        returns: &mut Vec<usize>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Return(expression) =>
                    returns.push(expression_depth(expression, locals, known_array_depths)),
                parser::Statement::If { then_branch, else_branch, .. } => {
                    collect_returns(then_branch, locals, known_array_depths, returns);
                    collect_returns(else_branch, locals, known_array_depths, returns);
                }
                parser::Statement::While { body, .. } =>
                    collect_returns(body, locals, known_array_depths, returns),
                _ => {}
            }
        }
    }
    let mut returns = Vec::new();
    collect_returns(&function.body, &locals, known_array_depths, &mut returns);
    if returns.is_empty() || returns.iter().any(|depth| *depth == 0) {
        0
    } else {
        returns.into_iter().min().unwrap_or(0)
    }
}

fn infer_callsite_boolean_parameters(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
    known: &HashMap<String, FunctionReturnKind>,
) -> HashMap<String, Vec<bool>> {
    fn is_boolean(
        expression: &parser::Expression,
        variables: &HashSet<String>,
        known: &HashMap<String, FunctionReturnKind>,
    ) -> bool {
        match expression {
            parser::Expression::Boolean(_) => true,
            parser::Expression::Variable(name) => variables.contains(name) || known.get(name) == Some(&FunctionReturnKind::Boolean),
            parser::Expression::Binary { op, .. } => matches!(op,
                parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater
                | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual
                | parser::BinaryOp::And | parser::BinaryOp::Or),
            parser::Expression::MethodCall { name, .. } => matches!(name.as_str(), "contains" | "includes"),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    is_boolean(&method, variables, known)
                } else {
                    name == "file.isdir" || known.get(name) == Some(&FunctionReturnKind::Boolean)
                }
            }
            _ => false,
        }
    }
    fn collect_expression(
        expression: &parser::Expression,
        variables: &HashSet<String>,
        functions: &HashMap<String, UserFunction>,
        known: &HashMap<String, FunctionReturnKind>,
        observations: &mut HashMap<String, Vec<Vec<bool>>>,
    ) {
        match expression {
            parser::Expression::Call { name, arguments } => {
                if let Some(function) = functions.get(name) {
                    let values = arguments.iter().map(|argument| is_boolean(argument, variables, known)).collect::<Vec<_>>();
                    let mut aliases = vec![name.clone()];
                    let mut target = function.runtime_alias_target.clone();
                    while let Some(alias_target) = target {
                        if aliases.contains(&alias_target) { break; }
                        aliases.push(alias_target.clone());
                        target = functions.get(&alias_target).and_then(|function| function.runtime_alias_target.clone());
                    }
                    for function_name in aliases {
                        observations.entry(function_name).or_default().push(values.clone());
                    }
                }
                for argument in arguments { collect_expression(argument, variables, functions, known, observations); }
            }
            parser::Expression::MethodCall { receiver, arguments, .. } => {
                collect_expression(receiver, variables, functions, known, observations);
                for argument in arguments { collect_expression(argument, variables, functions, known, observations); }
            }
            parser::Expression::Array(items) => {
                for item in items { collect_expression(item, variables, functions, known, observations); }
            }
            parser::Expression::Index(receiver, index) | parser::Expression::Binary { left: receiver, right: index, .. } => {
                collect_expression(receiver, variables, functions, known, observations);
                collect_expression(index, variables, functions, known, observations);
            }
            parser::Expression::FileRead(path) | parser::Expression::UnaryMinus(path) =>
                collect_expression(path, variables, functions, known, observations),
            parser::Expression::Property { receiver, .. } =>
                collect_expression(receiver, variables, functions, known, observations),
            _ => {}
        }
    }
    fn collect_statements(
        statements: &[parser::Statement],
        variables: &mut HashSet<String>,
        functions: &HashMap<String, UserFunction>,
        known: &HashMap<String, FunctionReturnKind>,
        observations: &mut HashMap<String, Vec<Vec<bool>>>,
    ) {
        for statement in statements {
            match statement {
                parser::Statement::Print(value) | parser::Statement::Expression(value)
                | parser::Statement::Exit(value) | parser::Statement::ExitApp(value)
                | parser::Statement::Return(value) | parser::Statement::FileCreate(value)
                | parser::Statement::FileDelete(value) => collect_expression(value, variables, functions, known, observations),
                parser::Statement::FileWrite { path, contents, .. } => {
                    collect_expression(path, variables, functions, known, observations);
                    collect_expression(contents, variables, functions, known, observations);
                }
                parser::Statement::FileRename { source, destination } => {
                    collect_expression(source, variables, functions, known, observations);
                    collect_expression(destination, variables, functions, known, observations);
                }
                parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } => {
                    collect_expression(value, variables, functions, known, observations);
                    if is_boolean(value, variables, known) { variables.insert(name.clone()); } else { variables.remove(name); }
                }
                parser::Statement::CompoundAssign { value, .. } => collect_expression(value, variables, functions, known, observations),
                parser::Statement::If { condition, then_branch, else_branch } => {
                    collect_expression(condition, variables, functions, known, observations);
                    let mut then_variables = variables.clone();
                    let mut else_variables = variables.clone();
                    collect_statements(then_branch, &mut then_variables, functions, known, observations);
                    collect_statements(else_branch, &mut else_variables, functions, known, observations);
                    *variables = then_variables.intersection(&else_variables).cloned().collect();
                }
                parser::Statement::While { condition, body } => {
                    collect_expression(condition, variables, functions, known, observations);
                    let mut body_variables = variables.clone();
                    collect_statements(body, &mut body_variables, functions, known, observations);
                }
                _ => {}
            }
        }
    }

    let mut variables = HashSet::new();
    let mut observations = HashMap::new();
    collect_statements(statements, &mut variables, functions, known, &mut observations);
    for function in functions.values() {
        let mut function_variables = variables.clone();
        for (index, parameter) in function.parameters.iter().enumerate() {
            if function.runtime_boolean_parameters.get(index).copied().unwrap_or(false) {
                function_variables.insert(parameter.clone());
            }
        }
        collect_statements(&function.body, &mut function_variables, functions, known, &mut observations);
    }
    observations.into_iter().map(|(name, calls)| {
        let count = functions.get(&name).map_or(0, |function| function.parameters.len());
        let mut result = vec![false; count];
        for index in 0..count {
            result[index] = !calls.is_empty() && calls.iter().all(|call| call.get(index).copied().unwrap_or(false));
        }
        (name, result)
    }).collect()
}

fn infer_runtime_function_kinds(functions: &mut HashMap<String, UserFunction>, statements: &[parser::Statement]) {
    fn has_function_exit(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match statement {
            parser::Statement::Exit(_) | parser::Statement::ExitApp(_) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_function_exit(then_branch) || has_function_exit(else_branch),
            parser::Statement::While { body, .. } => has_function_exit(body),
            _ => false,
        })
    }
    fn has_return(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match statement {
            parser::Statement::Return(_) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_return(then_branch) || has_return(else_branch),
            parser::Statement::While { body, .. } => has_return(body),
            _ => false,
        })
    }
    fn infer_base_return_kind(statements: &[parser::Statement], functions: &HashMap<String, UserFunction>) -> Option<FunctionReturnKind> {
        fn collect(statements: &[parser::Statement], functions: &HashMap<String, UserFunction>, kind: &mut Option<FunctionReturnKind>, has_call: &mut bool, invalid: &mut bool) {
            for statement in statements {
                match statement {
                    parser::Statement::Return(parser::Expression::Number(_)) => {
                        if kind.is_some_and(|existing| existing != FunctionReturnKind::Number) { *invalid = true; }
                        *kind = Some(FunctionReturnKind::Number);
                    }
                    parser::Statement::Return(parser::Expression::Boolean(_)) => {
                        if kind.is_some_and(|existing| existing != FunctionReturnKind::Boolean) { *invalid = true; }
                        *kind = Some(FunctionReturnKind::Boolean);
                    }
                    parser::Statement::Return(parser::Expression::String(_) | parser::Expression::Null) => {
                        if kind.is_some_and(|existing| existing != FunctionReturnKind::String) { *invalid = true; }
                        *kind = Some(FunctionReturnKind::String);
                    }
                    parser::Statement::Return(parser::Expression::Call { name, .. }) if functions.contains_key(name) => *has_call = true,
                    parser::Statement::Return(_) => *invalid = true,
                    parser::Statement::If { then_branch, else_branch, .. } => { collect(then_branch, functions, kind, has_call, invalid); collect(else_branch, functions, kind, has_call, invalid); }
                    parser::Statement::While { body, .. } => collect(body, functions, kind, has_call, invalid),
                    _ => {}
                }
            }
        }
        let mut kind = None;
        let mut has_call = false;
        let mut invalid = false;
        collect(statements, functions, &mut kind, &mut has_call, &mut invalid);
        if invalid || !has_call { None } else { kind }
    }
    fn has_numeric_base_return(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match statement {
            parser::Statement::Return(parser::Expression::Number(_)) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_numeric_base_return(then_branch) || has_numeric_base_return(else_branch),
            parser::Statement::While { body, .. } => has_numeric_base_return(body),
            _ => false,
        })
    }
    fn has_numeric_operation_return(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match statement {
            parser::Statement::Return(parser::Expression::Binary { op, .. }) => matches!(op, parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder),
            parser::Statement::If { then_branch, else_branch, .. } => has_numeric_operation_return(then_branch) || has_numeric_operation_return(else_branch),
            parser::Statement::While { body, .. } => has_numeric_operation_return(body),
            _ => false,
        })
    }
    fn recursive_numeric_assignments(function_name: &str, statements: &[parser::Statement]) -> HashSet<String> {
        fn expression_calls(expression: &parser::Expression, function_name: &str) -> bool {
            match expression {
                parser::Expression::Call { name, arguments } => name == function_name || arguments.iter().any(|argument| expression_calls(argument, function_name)),
                parser::Expression::Binary { left, right, .. } => expression_calls(left, function_name) || expression_calls(right, function_name),
                parser::Expression::UnaryMinus(value) | parser::Expression::FileRead(value) | parser::Expression::Property { receiver: value, .. } => expression_calls(value, function_name),
                parser::Expression::MethodCall { receiver, arguments, .. } => expression_calls(receiver, function_name) || arguments.iter().any(|argument| expression_calls(argument, function_name)),
                parser::Expression::Array(items) => items.iter().any(|item| expression_calls(item, function_name)),
                parser::Expression::Index(receiver, index) => expression_calls(receiver, function_name) || expression_calls(index, function_name),
                _ => false,
            }
        }
        fn visit(function_name: &str, statements: &[parser::Statement], names: &mut HashSet<String>) {
            for statement in statements {
                match statement {
                    parser::Statement::Assign { name, value, .. } | parser::Statement::PrivateAssign { name, value } if expression_calls(value, function_name) => { names.insert(name.clone()); }
                    parser::Statement::If { then_branch, else_branch, .. } => { visit(function_name, then_branch, names); visit(function_name, else_branch, names); }
                    parser::Statement::While { body, .. } => visit(function_name, body, names),
                    _ => {}
                }
            }
        }
        if !has_numeric_base_return(statements) || !has_numeric_operation_return(statements) { return HashSet::new(); }
        let mut names = HashSet::new();
        visit(function_name, statements, &mut names);
        names
    }
    let mut global_types = collect_runtime_global_types(statements, functions);
    let global_arrays = collect_runtime_global_arrays(statements);
    for name in &global_arrays {
        global_types.entry(name.clone()).or_insert(FunctionReturnKind::String);
    }
    let (callsite_types, conflicting_calls) = infer_callsite_parameter_types(statements, functions);
    let array_parameter_depths = infer_callsite_array_parameter_depths(statements, functions);
    let known_return_types = functions.iter()
        .filter_map(|(name, function)| function.runtime_kind.map(|kind| (name.clone(), kind)))
        .collect::<HashMap<_, _>>();
    let boolean_parameter_types = infer_callsite_boolean_parameters(statements, functions, &known_return_types);
    for (name, function) in functions.iter_mut() {
        function.runtime_global_types = global_types.clone();
        function.runtime_global_arrays = global_arrays.clone();
        function.runtime_array_parameter_depths = array_parameter_depths.get(name).cloned().unwrap_or_else(|| vec![0; function.parameters.len()]);
        function.runtime_array_parameters = function.runtime_array_parameter_depths.iter().map(|depth| *depth > 0).collect();
        function.runtime_boolean_parameters = boolean_parameter_types.get(name).cloned().unwrap_or_else(|| vec![false; function.parameters.len()]);
        if let Some(string_parameters) = infer_runtime_string_parameters(
            function,
            callsite_types.get(name),
            conflicting_calls.contains(name),
        ) {
            function.runtime_string_parameters = string_parameters;
            function.runtime_parameters_known = true;
        }
    }
    let mut known_arrays = HashSet::new();
    for _ in 0..functions.len().max(1) {
        let mut changed = false;
        for (name, function) in functions.iter() {
            if !known_arrays.contains(name) && infer_function_array_return(function, &known_arrays) {
                known_arrays.insert(name.clone());
                changed = true;
            }
        }
        if !changed { break; }
    }
    for (name, function) in functions.iter_mut() {
        function.runtime_array_return = known_arrays.contains(name);
        function.runtime_array_return_depth = if function.runtime_array_return { 1 } else { 0 };
    }
    let mut array_return_depths = known_arrays.iter()
        .map(|name| (name.clone(), 1usize))
        .collect::<HashMap<_, _>>();
    for name in &global_arrays { array_return_depths.entry(name.clone()).or_insert(1); }
    for _ in 0..functions.len().max(1) {
        let refined_parameters = infer_callsite_array_parameter_depths(statements, functions);
        let mut changed = false;
        for (name, function) in functions.iter_mut() {
            let depths = refined_parameters.get(name).cloned().unwrap_or_else(|| vec![0; function.parameters.len()]);
            if function.runtime_array_parameter_depths != depths {
                function.runtime_array_parameter_depths = depths;
                function.runtime_array_parameters = function.runtime_array_parameter_depths.iter().map(|depth| *depth > 0).collect();
                changed = true;
            }
        }
        let mut refined_returns = array_return_depths.clone();
        for (name, function) in functions.iter() {
            if !function.runtime_array_return { continue; }
            let depth = infer_function_array_return_depth(function, &array_return_depths);
            let previous = refined_returns.get(name).copied().unwrap_or(1);
            if depth > previous {
                refined_returns.insert(name.clone(), depth);
                changed = true;
            }
        }
        array_return_depths = refined_returns;
        for (name, function) in functions.iter_mut() {
            function.runtime_array_return_depth = array_return_depths.get(name).copied().unwrap_or(0);
        }
        if !changed { break; }
    }
    known_arrays.extend(global_arrays.iter().cloned());

    let mut inferred = global_types.clone();
    for _ in 0..functions.len().max(1) {
        let mut snapshot = inferred.clone();
        for name in &known_arrays {
            snapshot.entry(name.clone()).or_insert(FunctionReturnKind::String);
        }
        for function in functions.values() {
            for (global, kind) in &function.runtime_global_types {
                snapshot.entry(global.clone()).or_insert(*kind);
            }
        }
        let mut changed = false;
        for (name, function) in functions.iter() {
            if inferred.contains_key(name) { continue; }
            let mut locals = collect_runtime_private_names(&function.body);
            locals.extend(recursive_numeric_assignments(name, &function.body));
            for (index, parameter) in function.parameters.iter().enumerate() {
                if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                    locals.insert(format!("@array:{parameter}"));
                }
            }
            for local in collect_runtime_string_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &snapshot) {
                locals.insert(format!("@string:{local}"));
            }
            for local in collect_runtime_boolean_private_names(&function.body, &snapshot) {
                locals.insert(format!("@boolean:{local}"));
            }
            for local in collect_runtime_array_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &snapshot, &known_arrays) {
                locals.insert(format!("@array:{local}"));
            }
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.parameters);
            let kind = infer_function_return_kind(&function.body, &function.parameters, &locals, &function.runtime_string_parameters, &snapshot)
                .or_else(|| infer_base_return_kind(&function.body, functions))
                .or_else(|| (has_numeric_base_return(&function.body) && has_numeric_operation_return(&function.body)).then_some(FunctionReturnKind::Number))
                .or_else(|| (!has_return(&function.body) && has_function_exit(&function.body)).then_some(FunctionReturnKind::Number));
            if let Some(kind) = kind {
                inferred.insert(name.clone(), kind);
                changed = true;
            }
        }
        if !changed { break; }
    }

    let refined_boolean_parameters = infer_callsite_boolean_parameters(statements, functions, &inferred);
    for (name, function) in functions.iter_mut() {
        function.runtime_boolean_parameters = refined_boolean_parameters.get(name).cloned().unwrap_or_else(|| vec![false; function.parameters.len()]);
    }
    let mut refined_inferred = global_types.clone();
    for _ in 0..functions.len().max(1) {
        let mut snapshot = refined_inferred.clone();
        for name in &known_arrays {
            snapshot.entry(name.clone()).or_insert(FunctionReturnKind::String);
        }
        for function in functions.values() {
            for (global, kind) in &function.runtime_global_types {
                snapshot.entry(global.clone()).or_insert(*kind);
            }
        }
        let mut changed = false;
        for (name, function) in functions.iter() {
            if refined_inferred.contains_key(name) { continue; }
            let mut locals = collect_runtime_private_names(&function.body);
            locals.extend(recursive_numeric_assignments(name, &function.body));
            for (index, parameter) in function.parameters.iter().enumerate() {
                if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                    locals.insert(format!("@array:{parameter}"));
                }
                if function.runtime_boolean_parameters.get(index).copied().unwrap_or(false) {
                    locals.insert(format!("@boolean:{parameter}"));
                }
            }
            for local in collect_runtime_string_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &snapshot) {
                locals.insert(format!("@string:{local}"));
            }
            for local in collect_runtime_boolean_private_names(&function.body, &snapshot) {
                locals.insert(format!("@boolean:{local}"));
            }
            for local in collect_runtime_array_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &snapshot, &known_arrays) {
                locals.insert(format!("@array:{local}"));
            }
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.parameters);
            let kind = infer_function_return_kind(&function.body, &function.parameters, &locals, &function.runtime_string_parameters, &snapshot)
                .or_else(|| infer_base_return_kind(&function.body, functions))
                .or_else(|| (has_numeric_base_return(&function.body) && has_numeric_operation_return(&function.body)).then_some(FunctionReturnKind::Number))
                .or_else(|| (!has_return(&function.body) && has_function_exit(&function.body)).then_some(FunctionReturnKind::Number));
            if let Some(kind) = kind {
                refined_inferred.insert(name.clone(), kind);
                changed = true;
            }
        }
        if !changed { break; }
    }
    inferred = refined_inferred;

    loop {
        let mut rejected = Vec::new();
        for (name, function) in functions.iter() {
            let mut locals = collect_runtime_private_names(&function.body);
            locals.extend(recursive_numeric_assignments(name, &function.body));
            for (index, parameter) in function.parameters.iter().enumerate() {
                if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                    locals.insert(format!("@array:{parameter}"));
                }
            }
            for local in collect_runtime_string_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &inferred) {
                locals.insert(format!("@string:{local}"));
            }
            for local in collect_runtime_boolean_private_names(&function.body, &inferred) {
                locals.insert(format!("@boolean:{local}"));
            }
            for local in collect_runtime_array_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &inferred, &known_arrays) {
                locals.insert(format!("@array:{local}"));
            }
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.parameters);
            let shadows_parameter = locals.iter().any(|local| function.parameters.contains(local));
            let mut function_known = inferred.clone();
            if let Some(kind) = inferred.get(name).copied() { function_known.insert(name.clone(), kind); }
            if inferred.contains_key(name) && (!function.runtime_parameters_known || shadows_parameter || !runtime_function_body_supported(&function.body, &function.parameters, &locals, &function.runtime_string_parameters, &function_known)) {
                rejected.push(name.clone());
            }
        }
        if rejected.is_empty() { break; }
        for name in rejected { inferred.remove(&name); }
    }

    for (name, function) in functions.iter_mut() {
        function.runtime_kind = inferred.get(name).copied();
    }

    // Re-evaluate global assignments now that user-function return types are known.
    // This is required for globals initialized from a runtime function call; the
    // first pass cannot classify those calls before function inference completes.
    let refined_global_types = collect_runtime_global_types(statements, functions);
    let refined_global_arrays = collect_runtime_global_arrays(statements);
    for function in functions.values_mut() {
        function.runtime_global_types = refined_global_types.clone();
        function.runtime_global_arrays = refined_global_arrays.clone();
    }
    if refined_global_types != global_types || refined_global_arrays != global_arrays {
        infer_runtime_function_kinds(functions, statements);
    }
}

fn runtime_function_return_type_summary(
    function: &UserFunction,
    locals: &HashSet<String>,
    known: &HashMap<String, FunctionReturnKind>,
) -> String {
    fn kind(expression: &parser::Expression, function: &UserFunction, locals: &HashSet<String>, known: &HashMap<String, FunctionReturnKind>) -> &'static str {
        match expression {
            parser::Expression::Number(_) | parser::Expression::UnaryMinus(_) => "number",
            parser::Expression::Boolean(_) => "boolean",
            parser::Expression::Null | parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => "string/array",
            parser::Expression::Variable(name) if function.parameters.contains(name) =>
                if runtime_parameter_is_string(&function.parameters, &function.runtime_string_parameters, name) { "string" }
                else if function.runtime_array_parameters.get(function.parameters.iter().position(|parameter| parameter == name).unwrap_or(usize::MAX)).copied().unwrap_or(false) { "array" }
                else { "number" },
            parser::Expression::Variable(name) if locals.contains(name) =>
                if runtime_local_is_boolean(locals, name) { "boolean" } else if runtime_local_is_string(locals, name) { "string/array" } else { "number" },
            parser::Expression::Variable(_) => "unknown-variable",
            parser::Expression::Property { name, .. } if name == "length" => "number",
            parser::Expression::Property { .. } => "unknown-property",
            parser::Expression::Binary { op, .. } if matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual | parser::BinaryOp::And | parser::BinaryOp::Or) => "boolean",
            parser::Expression::Binary { left, op: parser::BinaryOp::Add, right } =>
                if kind(left, function, locals, known) == "string" || kind(right, function, locals, known) == "string" { "string" } else { "number" },
            parser::Expression::Binary { .. } => "number",
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "contains" | "includes") => "boolean",
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "length" | "indexof" | "append" | "prepend" | "push" | "unshift") => "number",
            parser::Expression::MethodCall { .. } => "string",
            parser::Expression::Call { name, .. } if name == "file.isdir" => "boolean",
            parser::Expression::Call { name, .. } if matches!(name.as_str(), "stringtonumber" | "hexstringtonumber" | "time.sleep" | "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow") => "number",
            parser::Expression::Call { name, .. } => match known.get(name) {
                Some(FunctionReturnKind::Number) => "number",
                Some(FunctionReturnKind::Boolean) => "boolean",
                Some(FunctionReturnKind::String) => "string/array",
                None => "unknown-call",
            },
        }
    }
    fn visit(statements: &[parser::Statement], function: &UserFunction, locals: &HashSet<String>, known: &HashMap<String, FunctionReturnKind>, output: &mut Vec<&'static str>) {
        for statement in statements {
            match statement {
                parser::Statement::Return(expression) => output.push(kind(expression, function, locals, known)),
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, function, locals, known, output);
                    visit(else_branch, function, locals, known, output);
                }
                parser::Statement::While { body, .. } => visit(body, function, locals, known, output),
                _ => {}
            }
        }
    }
    let mut kinds = Vec::new();
    visit(&function.body, function, locals, known, &mut kinds);
    kinds.sort_unstable();
    kinds.dedup();
    if kinds.is_empty() { "no recognized return expressions".into() } else { kinds.join(", ") }
}

fn contains_string_expression(
    expression: &parser::Expression,
    known: &HashMap<String, FunctionReturnKind>,
) -> bool {
    match expression {
        parser::Expression::String(_)
        | parser::Expression::FileRead(_)
        | parser::Expression::Array(_)
        | parser::Expression::Index(_, _) => true,
        parser::Expression::Variable(name) => known.get(name) == Some(&FunctionReturnKind::String),
        parser::Expression::Binary { left, op: parser::BinaryOp::Add, right } =>
            contains_string_expression(left, known) || contains_string_expression(right, known),
        parser::Expression::MethodCall { name, .. } =>
            matches!(name.as_str(), "slice" | "tolowercase" | "touppercase" | "indexof"),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                contains_string_expression(&method, known)
            } else {
                matches!(name.as_str(),
                    "input" | "args.get" | "env.get" | "env.set" | "env.remove" | "stdin.read" | "rpls" | "replacescreen" | "rplacescreen"
                    | "numbertostring" | "numbertohexstring" | "random.secure"
                    | "system.info" | "terminal.info" | "getconsolesize" | "cursor.hide" | "cursor.show"
                    | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput"
                    | "file.list" | "getkey" | "file.watch" | "serial.read"
                    | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "net.receive" | "net.udp.receive")
                    || known.get(name) == Some(&FunctionReturnKind::String)
            }
        },
        _ => false,
    }
}

fn runtime_function_rejection_reason(
    function: &UserFunction,
    functions: &HashMap<String, UserFunction>,
) -> String {
    if !function.runtime_parameters_known {
        return "parameter types are ambiguous or could not be inferred".into();
    }
    let mut known = functions.iter()
        .filter_map(|(name, function)| function.runtime_kind.map(|kind| (name.clone(), kind)))
        .collect::<HashMap<_, _>>();
    for (global, kind) in &function.runtime_global_types {
        known.entry(global.clone()).or_insert(*kind);
    }
    let mut array_returns = functions.iter()
        .filter_map(|(name, function)| function.runtime_array_return.then_some(name.clone()))
        .collect::<HashSet<_>>();
    array_returns.extend(function.runtime_global_arrays.iter().cloned());
    let mut locals = collect_runtime_private_names(&function.body);
    for local in collect_runtime_string_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &known) {
        locals.insert(format!("@string:{local}"));
    }
    for local in collect_runtime_boolean_private_names(&function.body, &known) {
        locals.insert(format!("@boolean:{local}"));
    }
    for local in collect_runtime_array_private_names(&function.body, &function.parameters, &function.runtime_string_parameters, &known, &array_returns) {
        locals.insert(format!("@array:{local}"));
    }
    add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.parameters);
    if locals.iter().any(|local| function.parameters.contains(local)) {
        return "a private local shadows a function parameter".into();
    }
    if infer_function_return_kind(&function.body, &function.parameters, &locals, &function.runtime_string_parameters, &known).is_none() {
        return format!(
            "the function return expressions do not have one supported, consistent return type (inferred categories: {})",
            runtime_function_return_type_summary(function, &locals, &known)
        );
    }
    if !runtime_function_body_supported(&function.body, &function.parameters, &locals, &function.runtime_string_parameters, &known) {
        return "one or more function body operations are not supported by native lowering".into();
    }
    format!("native lowering rejected the function; AST features: {}", runtime_function_shape(&function.body))
}

fn infer_function_return_kind(
    statements: &[parser::Statement],
    parameters: &[String],
    locals: &HashSet<String>,
    string_parameters: &[bool],
    known: &HashMap<String, FunctionReturnKind>,
) -> Option<FunctionReturnKind> {
    fn infer_expression(expression: &parser::Expression, parameters: &[String], locals: &HashSet<String>, string_parameters: &[bool], known: &HashMap<String, FunctionReturnKind>) -> Option<FunctionReturnKind> {
        match expression {
            parser::Expression::Number(_) | parser::Expression::UnaryMinus(_) => Some(FunctionReturnKind::Number),
            parser::Expression::Boolean(_) => Some(FunctionReturnKind::Boolean),
            parser::Expression::Null | parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => Some(FunctionReturnKind::String),
            parser::Expression::Variable(name) if parameters.contains(name) => Some(if runtime_local_is_boolean(locals, name) { FunctionReturnKind::Boolean } else if runtime_parameter_is_string(parameters, string_parameters, name) || runtime_local_is_array(locals, name) { FunctionReturnKind::String } else { FunctionReturnKind::Number }),
            parser::Expression::Variable(name) if locals.contains(name) => Some(if runtime_local_is_boolean(locals, name) { FunctionReturnKind::Boolean } else if runtime_local_is_string(locals, name) { FunctionReturnKind::String } else { FunctionReturnKind::Number }),
            parser::Expression::Property { name, .. } if name == "length" => Some(FunctionReturnKind::Number),
            parser::Expression::Binary { left, op, right } => match op {
                parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater
                | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual
                | parser::BinaryOp::And | parser::BinaryOp::Or => Some(FunctionReturnKind::Boolean),
                parser::BinaryOp::Add
                    if infer_expression(left, parameters, locals, string_parameters, known) == Some(FunctionReturnKind::String)
                        || infer_expression(right, parameters, locals, string_parameters, known) == Some(FunctionReturnKind::String) =>
                    Some(FunctionReturnKind::String),
                _ => Some(FunctionReturnKind::Number),
            },
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "slice" | "tolowercase" | "touppercase" | "pop" | "shift" | "splice") => Some(FunctionReturnKind::String),
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "contains" | "includes") => Some(FunctionReturnKind::Boolean),
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "length" | "indexof" | "append" | "prepend" | "push" | "unshift") => Some(FunctionReturnKind::Number),
            parser::Expression::Call { name, .. } if name == "file.isdir" => Some(FunctionReturnKind::Boolean),
            parser::Expression::Call { name, .. } if matches!(name.as_str(), "net.receive" | "net.udp.receive" | "input" | "args.get" | "env.get" | "getconsolesize" | "stdin.read" | "numbertostring" | "numbertohexstring" | "random.secure" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "env.set" | "env.remove" | "net.receive" | "net.udp.receive" | "args.get") => Some(FunctionReturnKind::String),
            parser::Expression::Call { name, .. } if matches!(name.as_str(), "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send") => Some(FunctionReturnKind::Number),
            parser::Expression::Call { name, arguments } => {
                if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") {
                    Some(FunctionReturnKind::String)
                } else if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    infer_expression(&method, parameters, locals, string_parameters, known)
                } else {
                    known.get(name).copied().or_else(|| {
                        matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow")
                            .then_some(FunctionReturnKind::Number)
                    })
                }
            },
            _ => None,
        }
    }

    fn visit(statements: &[parser::Statement], parameters: &[String], locals: &HashSet<String>, string_parameters: &[bool], known: &HashMap<String, FunctionReturnKind>, found: &mut Vec<FunctionReturnKind>) {
        for statement in statements {
            match statement {
                parser::Statement::Return(expression) => {
                    if let Some(kind) = infer_expression(expression, parameters, locals, string_parameters, known) { found.push(kind); }
                }
                parser::Statement::If { then_branch, else_branch, .. } => {
                    visit(then_branch, parameters, locals, string_parameters, known, found);
                    visit(else_branch, parameters, locals, string_parameters, known, found);
                }
                parser::Statement::While { body, .. } => visit(body, parameters, locals, string_parameters, known, found),
                _ => {}
            }
        }
    }

    let mut found = Vec::new();
    visit(statements, parameters, locals, string_parameters, known, &mut found);
    let first = *found.first()?;
    found.iter().all(|kind| *kind == first).then_some(first)
}

fn runtime_function_body_supported(
    statements: &[parser::Statement],
    parameters: &[String],
    locals: &HashSet<String>,
    string_parameters: &[bool],
    known: &HashMap<String, FunctionReturnKind>,
) -> bool {
    fn expression_returns_boolean(expression: &parser::Expression, locals: &HashSet<String>, known: &HashMap<String, FunctionReturnKind>) -> bool {
        match expression {
            parser::Expression::Boolean(_) => true,
            parser::Expression::Variable(name) => runtime_local_is_boolean(locals, name) || known.get(name) == Some(&FunctionReturnKind::Boolean),
            parser::Expression::Binary { op, .. } => matches!(op,
                parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater
                | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual
                | parser::BinaryOp::And | parser::BinaryOp::Or),
            parser::Expression::MethodCall { name, .. } => matches!(name.as_str(), "contains" | "includes"),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_returns_boolean(&method, locals, known)
                } else {
                    name == "file.isdir" || known.get(name) == Some(&FunctionReturnKind::Boolean)
                }
            },
            _ => false,
        }
    }

    fn contains_string_expression(expression: &parser::Expression, known: &HashMap<String, FunctionReturnKind>) -> bool {
        match expression {
            parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => true,
            parser::Expression::Variable(name) => known.get(name) == Some(&FunctionReturnKind::String),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    contains_string_expression(&method, known)
                } else {
                    matches!(name.as_str(), "input" | "args.get" | "env.get" | "env.set" | "env.remove" | "stdin.read" | "rpls" | "replacescreen" | "rplacescreen" | "numbertostring" | "numbertohexstring" | "random.secure" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "net.receive" | "net.udp.receive")
                        || known.get(name) == Some(&FunctionReturnKind::String)
                }
            },
            parser::Expression::Binary { left, right, .. } => contains_string_expression(left, known) || contains_string_expression(right, known),
            parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "slice" | "tolowercase" | "touppercase" | "pop" | "shift" | "splice") => true,
            parser::Expression::UnaryMinus(value) => contains_string_expression(value, known),
            _ => false,
        }
    }

    fn numeric_expression_supported(expression: &parser::Expression, parameters: &[String], locals: &HashSet<String>, string_parameters: &[bool], known: &HashMap<String, FunctionReturnKind>) -> bool {
        fn array_expression_supported(expression: &parser::Expression, locals: &HashSet<String>) -> bool {
            match expression {
                parser::Expression::Variable(name) => runtime_local_is_array(locals, name),
                parser::Expression::Array(_) => true,
                parser::Expression::Index(receiver, _) => array_expression_supported(receiver, locals),
                parser::Expression::MethodCall { receiver, name, .. } if name == "slice" || name == "splice" => array_expression_supported(receiver, locals),
                parser::Expression::Call { name, arguments } => runtime_dotted_method_expression(name, arguments).is_some_and(|method| array_expression_supported(&method, locals)),
                _ => false,
            }
        }
        match expression {
            parser::Expression::Number(_) => true,
            parser::Expression::Index(receiver, index) => array_expression_supported(receiver, locals)
                && numeric_expression_supported(index, parameters, locals, string_parameters, known),
            parser::Expression::Variable(name) => (locals.contains(name) && !runtime_local_is_string(locals, name) && !runtime_local_is_boolean(locals, name) && !runtime_local_is_array(locals, name))
                || (parameters.contains(name) && !runtime_parameter_is_string(parameters, string_parameters, name) && !runtime_local_is_array(locals, name) && !runtime_local_is_boolean(locals, name)),
            parser::Expression::UnaryMinus(value) => numeric_expression_supported(value, parameters, locals, string_parameters, known),
            parser::Expression::Binary { left, op, right } if matches!(op,
                parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply
                | parser::BinaryOp::Divide | parser::BinaryOp::Remainder
            ) => numeric_expression_supported(left, parameters, locals, string_parameters, known)
                && numeric_expression_supported(right, parameters, locals, string_parameters, known),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "append" | "prepend" | "push" | "unshift") =>
                !arguments.is_empty() && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if name == "length" =>
                arguments.is_empty() && printable_string_expression(receiver, parameters, locals, string_parameters, known),
            parser::Expression::MethodCall { receiver, name, arguments } if name == "indexof" =>
                arguments.len() == 1 && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && if matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable)) {
                        expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    } else {
                        printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    },
            parser::Expression::Property { receiver, name } if name == "length" =>
                printable_string_expression(receiver, parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if runtime_dotted_method_expression(name, arguments).is_some() => {
                let method = runtime_dotted_method_expression(name, arguments).unwrap();
                numeric_expression_supported(&method, parameters, locals, string_parameters, known)
            }
            parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "process.start" =>
                !arguments.is_empty()
                    && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && arguments[1..].iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "net.tcp.connect" =>
                arguments.len() == 2
                    && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.open" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.send" =>
                arguments.len() == 2
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.close" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.send" =>
                arguments.len() == 4
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[1], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[2], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[3], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if known.get(name) == Some(&FunctionReturnKind::Number) =>
                arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } => {
                matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send")
                    && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known))
            }
            _ => false,
        }
    }

    fn printable_string_expression(expression: &parser::Expression, parameters: &[String], locals: &HashSet<String>, string_parameters: &[bool], known: &HashMap<String, FunctionReturnKind>) -> bool {
        match expression {
            parser::Expression::Null => true,
            parser::Expression::String(value) => !value.as_bytes().contains(&0),
            parser::Expression::Array(items) => items.iter().all(|item| expression_supported(item, parameters, locals, string_parameters, known)),
            parser::Expression::Index(receiver, index) => printable_string_expression(receiver, parameters, locals, string_parameters, known)
                && numeric_expression_supported(index, parameters, locals, string_parameters, known),
            parser::Expression::FileRead(path) => printable_string_expression(path, parameters, locals, string_parameters, known),
            parser::Expression::Variable(name) => runtime_parameter_is_string(parameters, string_parameters, name)
                || runtime_local_is_string(locals, name)
                || runtime_local_is_array(locals, name),
            parser::Expression::Binary { left, op: parser::BinaryOp::Add, right } =>
                (printable_string_expression(left, parameters, locals, string_parameters, known)
                    || printable_string_expression(right, parameters, locals, string_parameters, known))
                    && expression_supported(left, parameters, locals, string_parameters, known)
                    && expression_supported(right, parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "input" || name == "env.get" || name == "warn" || name == "info" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "listinput" =>
                !arguments.is_empty() && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "getconsolesize" =>
                arguments.is_empty() || (arguments.len() == 1 && (
                    matches!(&arguments[0], parser::Expression::Variable(axis) if axis == "x" || axis == "y")
                        || printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                )),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "stdin.read" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear") =>
                arguments.is_empty(),

            parser::Expression::Call { name, arguments } if name == "error" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "args.get" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.receive" || name == "net.udp.receive" =>
                arguments.len() == 2 && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "file.list" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "env.set" =>
                arguments.len() == 2 && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "env.remove" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "file.watch" | "bluetooth.pair" | "signal.wait") =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "serial.read" =>
                arguments.len() == 3 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[2], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "serial.write" =>
                arguments.len() == 3 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[2], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "bluetooth.scan" => arguments.is_empty(),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "stdin.read" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear") => arguments.is_empty(),
            parser::Expression::Call { name, arguments } if name == "getkey" => arguments.is_empty(),
            parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
parser::Expression::Call { name, arguments } if name == "time.sleep" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),

            parser::Expression::Call { name, arguments } if name == "env.set" =>
                arguments.len() == 2 && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "env.remove" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "file.list" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "file.watch" | "bluetooth.pair" | "signal.wait") =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "serial.read" =>
                arguments.len() == 3 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[2], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "serial.write" =>
                arguments.len() == 3 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[2], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "bluetooth.scan" => arguments.is_empty(),
            parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
parser::Expression::Call { name, arguments } if name == "numbertostring" || name == "numbertohexstring" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "random.secure" =>
                arguments.len() == 1 && (numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    || printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "pop" | "shift") =>
                arguments.is_empty()
                    && matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable)),
            parser::Expression::MethodCall { receiver, name, arguments } if name == "slice" =>
                (1..=2).contains(&arguments.len())
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "tolowercase" | "touppercase") =>
                arguments.is_empty() && printable_string_expression(receiver, parameters, locals, string_parameters, known),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "pop" | "shift") =>
                arguments.is_empty()
                    && matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable)),
            parser::Expression::MethodCall { receiver, name, arguments } if name == "splice" =>
                arguments.len() >= 2
                    && matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable))
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && arguments[2..].iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "append" | "prepend") =>
                !arguments.is_empty() && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "length" | "indexof") =>
                expression_supported(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if runtime_dotted_method_expression(name, arguments).is_some() => {
                let method = runtime_dotted_method_expression(name, arguments).unwrap();
                printable_string_expression(&method, parameters, locals, string_parameters, known)
            }
            parser::Expression::Call { name, arguments } => known.get(name) == Some(&FunctionReturnKind::String)
                && arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            _ => false,
        }
    }

    fn expression_supported(expression: &parser::Expression, parameters: &[String], locals: &HashSet<String>, string_parameters: &[bool], known: &HashMap<String, FunctionReturnKind>) -> bool {
        match expression {
            parser::Expression::Number(_) | parser::Expression::Boolean(_) | parser::Expression::Null => true,
            parser::Expression::String(value) => !value.as_bytes().contains(&0),
            parser::Expression::Array(items) => items.iter().all(|item| matches!(item, parser::Expression::Null)
                || expression_supported(item, parameters, locals, string_parameters, known)),
            parser::Expression::Index(receiver, index) => printable_string_expression(receiver, parameters, locals, string_parameters, known)
                && numeric_expression_supported(index, parameters, locals, string_parameters, known),
            parser::Expression::FileRead(path) => printable_string_expression(path, parameters, locals, string_parameters, known),
            parser::Expression::Variable(name) => parameters.contains(name) || locals.contains(name),
            parser::Expression::Property { receiver, name } if name == "length" => {
                numeric_expression_supported(
                    &parser::Expression::Property { receiver: receiver.clone(), name: name.clone() },
                    parameters, locals, string_parameters, known,
                )
            }
            parser::Expression::UnaryMinus(value) => expression_supported(value, parameters, locals, string_parameters, known),
            parser::Expression::Binary { left, op: parser::BinaryOp::And | parser::BinaryOp::Or, right } =>
                expression_returns_boolean(left, locals, known)
                    && expression_returns_boolean(right, locals, known)
                    && expression_supported(left, parameters, locals, string_parameters, known)
                    && expression_supported(right, parameters, locals, string_parameters, known),
            parser::Expression::Binary { left, op, right } => {
                let string_comparison = matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual)
                    && printable_string_expression(left, parameters, locals, string_parameters, known)
                    && printable_string_expression(right, parameters, locals, string_parameters, known);
                let string_addition = *op == parser::BinaryOp::Add
                    && (printable_string_expression(left, parameters, locals, string_parameters, known)
                        || printable_string_expression(right, parameters, locals, string_parameters, known));
                let numeric_operation = matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder | parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual)
                    && numeric_expression_supported(left, parameters, locals, string_parameters, known)
                    && numeric_expression_supported(right, parameters, locals, string_parameters, known);
                if string_comparison || (string_addition && !numeric_operation) || numeric_operation {
                    expression_supported(left, parameters, locals, string_parameters, known)
                        && expression_supported(right, parameters, locals, string_parameters, known)
                } else {
                    !contains_string_expression(left, known) && !contains_string_expression(right, known)
                        && !matches!(&**left, parser::Expression::Variable(name) if runtime_local_is_string(locals, name))
                        && !matches!(&**right, parser::Expression::Variable(name) if runtime_local_is_string(locals, name))
                        && expression_supported(left, parameters, locals, string_parameters, known)
                        && expression_supported(right, parameters, locals, string_parameters, known)
                }
            },
            parser::Expression::MethodCall { receiver, name, arguments } if name == "contains" =>
                arguments.len() == 1
                    && matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable))
                    && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "append" | "prepend" | "push" | "unshift") =>
                !arguments.is_empty()
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if name == "splice" =>
                arguments.len() >= 2 && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known)
                    && arguments[2..].iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "pop" | "shift") =>
                arguments.is_empty() && printable_string_expression(receiver, parameters, locals, string_parameters, known),            parser::Expression::MethodCall { receiver, name, arguments } if name == "length" =>
                arguments.is_empty()
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "contains" | "includes" | "indexof") =>
                arguments.len() == 1
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && if matches!(receiver.as_ref(), parser::Expression::Variable(variable) if runtime_local_is_array(locals, variable)) {
                        expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    } else {
                        printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    },
            parser::Expression::MethodCall { receiver, name, arguments } if name == "slice" =>
                (1..=2).contains(&arguments.len())
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known)
                    && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::MethodCall { receiver, name, arguments } if matches!(name.as_str(), "tolowercase" | "touppercase") =>
                arguments.is_empty()
                    && printable_string_expression(receiver, parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.tcp.connect" =>
                arguments.len() == 2
                    && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.open" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.send" =>
                arguments.len() == 2
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.receive" || name == "net.udp.receive" =>
                arguments.len() == 2 && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "net.close" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.send" =>
                arguments.len() == 4
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[1], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[2], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[3], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "stdin.read" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "getkey") =>
                arguments.is_empty(),
            parser::Expression::Call { name, arguments } if name == "getconsolesize" =>
                arguments.is_empty() || (arguments.len() == 1 && (
                    matches!(&arguments[0], parser::Expression::Variable(axis) if axis == "x" || axis == "y")
                        || printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                )),
            parser::Expression::Call { name, arguments } if name == "error" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "args.get" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "process.start" =>
                !arguments.is_empty()
                    && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)
                    && arguments[1..].iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "process.wait" || name == "process.kill" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "file.isdir" || name == "input" || name == "env.get" || name == "warn" || name == "info" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "listinput" =>
                !arguments.is_empty() && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if runtime_dotted_method_expression(name, arguments).is_some() => {
                let method = runtime_dotted_method_expression(name, arguments).unwrap();
                expression_supported(&method, parameters, locals, string_parameters, known)
            }
            parser::Expression::Call { name, arguments } if known.contains_key(name) =>
                arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "numbertostring" || name == "numbertohexstring" =>
                arguments.len() == 1 && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "random.secure" =>
                arguments.len() == 1 && (numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    || printable_string_expression(&arguments[0], parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if known.get(name).is_some_and(|kind| *kind != FunctionReturnKind::String) =>
                arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } => {
                matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send")
                    && arguments.iter().all(|argument| !contains_string_expression(argument, known) && expression_supported(argument, parameters, locals, string_parameters, known))
            }
            _ => false,
        }
    }

    statements.iter().all(|statement| match statement {
        parser::Statement::Return(expression) => expression_supported(expression, parameters, locals, string_parameters, known),
        // Match the interpreter: exit in a function terminates that function.
        parser::Statement::Exit(_) => true,
        parser::Statement::ExitApp(expression) =>
            numeric_expression_supported(expression, parameters, locals, string_parameters, known),
        parser::Statement::Print(expression) => {
            printable_string_expression(expression, parameters, locals, string_parameters, known)
                || (expression_returns_boolean(expression, locals, known)
                    && expression_supported(expression, parameters, locals, string_parameters, known))
                || numeric_expression_supported(expression, parameters, locals, string_parameters, known)
                || (!contains_string_expression(expression, known)
                    && expression_supported(expression, parameters, locals, string_parameters, known))
        },
        parser::Statement::FileWrite { path, contents, .. } =>
            printable_string_expression(path, parameters, locals, string_parameters, known)
                && expression_supported(contents, parameters, locals, string_parameters, known),
        parser::Statement::FileCreate(path) | parser::Statement::FileDelete(path) =>
            printable_string_expression(path, parameters, locals, string_parameters, known),
        parser::Statement::FileRename { source, destination } =>
            printable_string_expression(source, parameters, locals, string_parameters, known)
                && printable_string_expression(destination, parameters, locals, string_parameters, known),
        parser::Statement::Assign { name, value, constant: _ } =>
            (parameters.contains(name) || locals.contains(name))
                && if locals.get(name).is_some_and(|local| local.starts_with("@globalstring:") || local.starts_with("@globalarray:")) {
                    expression_supported(value, parameters, locals, string_parameters, known)
                } else if runtime_parameter_is_string(parameters, string_parameters, name) || runtime_local_is_string(locals, name) {
                    printable_string_expression(value, parameters, locals, string_parameters, known)
                } else if runtime_local_is_boolean(locals, name) {
                    expression_returns_boolean(value, locals, known) && expression_supported(value, parameters, locals, string_parameters, known)
                } else {
                    !contains_string_expression(value, known)
                        && !expression_returns_boolean(value, locals, known)
                        && expression_supported(value, parameters, locals, string_parameters, known)
                },
        parser::Statement::PrivateAssign { name, value } =>
            locals.contains(name) && if runtime_local_is_string(locals, name) {
                printable_string_expression(value, parameters, locals, string_parameters, known)
            } else if runtime_local_is_boolean(locals, name) {
                expression_returns_boolean(value, locals, known) && expression_supported(value, parameters, locals, string_parameters, known)
            } else {
                !contains_string_expression(value, known)
                    && !expression_returns_boolean(value, locals, known)
                    && expression_supported(value, parameters, locals, string_parameters, known)
            },
        parser::Statement::Increment { name, .. } =>
            (parameters.contains(name) && !runtime_parameter_is_string(parameters, string_parameters, name))
                || (locals.contains(name) && !runtime_local_is_string(locals, name) && !runtime_local_is_boolean(locals, name)),
        parser::Statement::CompoundAssign { name, op, value } =>
            (parameters.contains(name) || locals.contains(name))
                && if runtime_parameter_is_string(parameters, string_parameters, name) || runtime_local_is_string(locals, name) {
                    *op == parser::BinaryOp::Add
                        && expression_supported(value, parameters, locals, string_parameters, known)
                } else {
                    !runtime_local_is_boolean(locals, name)
                        && !contains_string_expression(value, known)
                        && expression_supported(value, parameters, locals, string_parameters, known)
                },
        parser::Statement::Break | parser::Statement::Continue => true,
        parser::Statement::If { condition, then_branch, else_branch } =>
            expression_supported(condition, parameters, locals, string_parameters, known)
                && expression_returns_boolean(condition, locals, known)
                && runtime_function_body_supported(then_branch, parameters, locals, string_parameters, known)
                && runtime_function_body_supported(else_branch, parameters, locals, string_parameters, known),
        parser::Statement::While { condition, body } =>
            expression_supported(condition, parameters, locals, string_parameters, known)
                && expression_returns_boolean(condition, locals, known)
                && runtime_function_body_supported(body, parameters, locals, string_parameters, known),
        parser::Statement::Expression(parser::Expression::Call { name, arguments }) if name == "error" =>
            arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
        parser::Statement::Expression(parser::Expression::Call { name, arguments })
            if name == "stdout.write" || name == "stderr.write" =>
            arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
        parser::Statement::Expression(expression) =>
            expression_supported(expression, parameters, locals, string_parameters, known)
                || printable_string_expression(expression, parameters, locals, string_parameters, known),
        _ => false,
    })
}

thread_local! {
    static ACTIVE_LOOP_IDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    static RUNTIME_BRANCH_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static APPLICATION_EXIT_CODE: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

struct RuntimeBranchGuard;

impl RuntimeBranchGuard {
    fn enter() -> Self {
        RUNTIME_BRANCH_DEPTH.with(|depth| depth.set(depth.get() + 1));
        Self
    }
}

impl Drop for RuntimeBranchGuard {
    fn drop(&mut self) {
        RUNTIME_BRANCH_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

fn evaluate(
    expression: &parser::Expression,
    variables: &mut HashMap<String, Value>,
    constants: &mut HashSet<String>,
    functions: &HashMap<String, UserFunction>,
    file_actions: &mut Vec<CompiledAction>,
    in_function: bool,
    return_value: &mut Option<Value>,
) -> Result<Value, String> {
    use parser::{BinaryOp, Expression};
    match expression {
        Expression::Number(value) => Ok(Value::Number(*value)),
        Expression::Boolean(value) => Ok(Value::Boolean(*value)),
        Expression::Null => Ok(Value::Null),
        Expression::String(value) => interpolate(
            value,
            variables,
            constants,
            functions,
            file_actions,
            in_function,
            return_value,
        ),
        Expression::Variable(name) => variables
            .get(&format!("\0private:{name}"))
            .or_else(|| variables.get(&format!("\0fileprivate:{name}")))
            .or_else(|| variables.get(name))
            .cloned()
            .ok_or_else(|| format!("Undefined variable '{name}'")),
        Expression::Array(elements) => {
            let mut values = Vec::with_capacity(elements.len());
            let mut runtime_items = Vec::with_capacity(elements.len());
            let mut has_runtime_items = false;
            let mut has_nested_items = false;
            for element in elements {
                let value = evaluate(element, variables, constants, functions, file_actions, in_function, return_value)?;
                let item = match &value {
                    Value::String(value) => StringOperand::Static(value.clone()),
                    Value::Number(value) => StringOperand::Static(value.to_string()),
                    Value::Boolean(value) => StringOperand::Static(value.to_string()),
                    Value::Null => StringOperand::Static("null".into()),
                    Value::Array(values) => {
                        has_nested_items = true;
                        StringOperand::Static(format_value(&Value::Array(values.clone())))
                    }
                    Value::RuntimeString(source) => {
                        has_runtime_items = true;
                        StringOperand::Runtime(source.clone())
                    }
                    Value::RuntimeArray(source) => {
                        has_runtime_items = true;
                        has_nested_items = true;
                        StringOperand::Runtime(source.clone())
                    }
                    Value::RuntimeNumber(source) => {
                        has_runtime_items = true;
                        StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source.clone())))
                    }
                    _ => return Err("Array elements must be scalar values".into()),
                };
                runtime_items.push(item);
                values.push(value);
            }
            if has_runtime_items && has_nested_items {
                Err("Nested arrays cannot yet be combined with runtime array values".into())
            } else if has_runtime_items {
                Ok(Value::RuntimeArray(RuntimeStringSource::ArrayBuild(runtime_items)))
            } else {
                Ok(Value::Array(values))
            }
        }
        Expression::Index(array, index) => {
            let array = evaluate(array, variables, constants, functions, file_actions, in_function, return_value)?;
            let index = evaluate(index, variables, constants, functions, file_actions, in_function, return_value)?;
            let (static_index, runtime_index) = match index {
                Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= usize::MAX as f64 => (Some(value as usize), None),
                Value::Number(_) => return Err("Array index must be a non-negative whole number".into()),
                Value::RuntimeNumber(source) => (None, Some(source)),
                _ => return Err("Array index must be a number".into()),
            };
            match (array, static_index, runtime_index) {
                (Value::Array(values), Some(index), None) => values.get(index).cloned()
                    .ok_or_else(|| format!("Array index {index} is out of bounds for length {}", values.len())),
                (Value::Array(values), None, Some(index)) => {
                    let items = values.iter().map(|value| match value {
                        Value::String(value) => Ok(StringOperand::Static(value.clone())),
                        Value::Number(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Boolean(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Null => Ok(StringOperand::Static("null".into())),
                        _ => Err("Nested or unresolved array values cannot be dynamically indexed yet".into()),
                    }).collect::<Result<Vec<_>, String>>()?;
                    let source = RuntimeStringSource::ArrayBuild(items);
                    Ok(Value::RuntimeString(RuntimeStringSource::ArrayItemDynamic {
                        source: Box::new(source),
                        index: Box::new(index),
                    }))
                }
                (Value::RuntimeArray(source), Some(index), None) => Ok(Value::RuntimeString(
                    RuntimeStringSource::ArrayItem { source: Box::new(source), index },
                )),
                (Value::RuntimeArray(source), None, Some(index)) => Ok(Value::RuntimeString(
                    RuntimeStringSource::ArrayItemDynamic { source: Box::new(source), index: Box::new(index) },
                )),
                (Value::String(value), Some(index), None) => value.chars().nth(index)
                    .map(|character| Value::String(character.to_string()))
                    .ok_or_else(|| format!("String index {index} is out of bounds")),
                (Value::RuntimeString(source), Some(index), None) => Ok(Value::RuntimeString(
                    RuntimeStringSource::CharacterAt { source: Box::new(source), index },
                )),
                (_, None, Some(_)) => Err("Dynamic indexing currently requires a runtime array".into()),
                _ => Err("Indexing requires an array or string".into()),
            }
        },
        Expression::FileRead(path) => {
            let path = match evaluate(
                path,
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::String(path) => RuntimeStringSource::Literal(path),
                Value::RuntimeString(path) => path,
                _ => return Err("file.read path must be a string".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::FileRead(Box::new(path))))
        }
        Expression::MethodCall { receiver, name, arguments } => {
            let receiver = evaluate(receiver, variables, constants, functions, file_actions, in_function, return_value)?;
            let mut evaluated = Vec::with_capacity(arguments.len());
            for argument in arguments { evaluated.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?); }
            match receiver {
                Value::String(text) => match name.as_str() {
                    "length" if evaluated.is_empty() => Ok(Value::Number(text.chars().count() as f64)),
                    "slice" if (1..=2).contains(&evaluated.len()) => {
                        if evaluated.iter().any(|value| matches!(value, Value::RuntimeNumber(_))) {
                            let to_operand = |value: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                                match value {
                                    Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                                    Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                                    _ => Err(format!("{label} must be a number")),
                                }
                            };
                            let mut args = evaluated;
                            let start = to_operand(args.remove(0), "string slice start")?;
                            let end = if args.is_empty() { None } else { Some(to_operand(args.remove(0), "string slice end")?) };
                            Ok(Value::RuntimeString(RuntimeStringSource::SliceDynamic { source: Box::new(RuntimeStringSource::Literal(text)), start, end }))
                        } else {
                            let start = array_position(&evaluated[0], text.chars().count(), "string slice start")?;
                            let end = if evaluated.len() == 2 { array_position(&evaluated[1], text.chars().count(), "string slice end")? } else { text.chars().count() };
                            let chars = text.chars().collect::<Vec<_>>();
                            Ok(Value::String(chars[start.min(chars.len())..end.min(chars.len())].iter().collect()))
                        }
                    }
                    "indexof" if evaluated.len() == 1 => match evaluated.remove(0) {
                        Value::String(needle) => Ok(Value::Number(text.find(&needle).map(|byte| text[..byte].chars().count() as f64).unwrap_or(-1.0))),
                        Value::RuntimeString(needle) => Ok(Value::RuntimeNumber(RuntimeNumberSource::StringIndexOf {
                            source: Box::new(RuntimeStringSource::Literal(text)),
                            value: StringOperand::Runtime(needle),
                        })),
                        _ => Err("string.indexOf expects a string".into()),
                    },
                    "tolowercase" if evaluated.is_empty() => Ok(Value::String(text.to_lowercase())),
                    "touppercase" if evaluated.is_empty() => Ok(Value::String(text.to_uppercase())),
                    _ => Err(format!("Unknown string method or invalid argument count: {name}")),
                },
                Value::RuntimeString(source) => match name.as_str() {
                    "length" if evaluated.is_empty() => Ok(Value::RuntimeNumber(RuntimeNumberSource::StringLength(Box::new(source)))),
                    "slice" if (1..=2).contains(&evaluated.len()) => {
                        let to_operand = |value: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                            match value {
                                Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                                Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                                _ => Err(format!("{label} must be a number")),
                            }
                        };
                        let start = to_operand(evaluated.remove(0), "string slice start")?;
                        let end = if evaluated.is_empty() { None } else { Some(to_operand(evaluated.remove(0), "string slice end")?) };
                        Ok(Value::RuntimeString(RuntimeStringSource::SliceDynamic { source: Box::new(source), start, end }))
                    }
                    "indexof" if evaluated.len() == 1 => {
                        let value = match evaluated.remove(0) { Value::String(value) => StringOperand::Static(value), Value::RuntimeString(source) => StringOperand::Runtime(source), _ => return Err("string.indexOf expects a string".into()) };
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::StringIndexOf { source: Box::new(source), value }))
                    }
                    "tolowercase" if evaluated.is_empty() => Ok(Value::RuntimeString(RuntimeStringSource::CaseConvert { source: Box::new(source), uppercase: false })),
                    "touppercase" if evaluated.is_empty() => Ok(Value::RuntimeString(RuntimeStringSource::CaseConvert { source: Box::new(source), uppercase: true })),
                    _ => Err(format!("Unknown runtime string method or invalid argument count: {name}")),
                },
                _ => Err(format!("String method '{name}' requires a string receiver")),
            }
        }
        Expression::Property { receiver, name } => {
            let receiver = evaluate(receiver, variables, constants, functions, file_actions, in_function, return_value)?;
            match (name.as_str(), receiver) {
                ("length", Value::String(text)) => Ok(Value::Number(text.chars().count() as f64)),
                ("length", Value::Array(values)) => Ok(Value::Number(values.len() as f64)),
                ("length", Value::RuntimeString(source)) => Ok(Value::RuntimeNumber(RuntimeNumberSource::StringLength(Box::new(source)))),
                ("length", Value::RuntimeArray(source)) => Ok(Value::RuntimeNumber(RuntimeNumberSource::ArrayLength(Box::new(source)))),
                _ => Err(format!("Unknown property '{name}'")),
            }
        }
        Expression::Call { name, arguments } if name == "file.list" => {
            if arguments.len() != 1 {
                return Err("file.list expects exactly one argument".into());
            }
            let path = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(path) => RuntimeStringSource::NativeCall {
                    operation: 17,
                    arguments: vec![path],
                },
                Value::RuntimeString(path) => RuntimeStringSource::NativeCallRuntime {
                    operation: 17,
                    arguments: vec![path],
                },
                _ => return Err("file.list path must be a string".into()),
            };
            Ok(Value::RuntimeArray(path))
        }
        Expression::Call { name, arguments } if name == "file.isdir" => {
            if arguments.len() != 1 { return Err("file.isDir expects exactly one path".into()); }
            let path = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(path) => RuntimeStringSource::Literal(path),
                Value::RuntimeString(path) => path,
                _ => return Err("file.isDir path must be a string".into()),
            };
            Ok(Value::RuntimeBoolean(RuntimeBooleanSource::FileIsDir(path)))
        }
        Expression::Call { name, arguments } if name == "getkey" => {
            if !arguments.is_empty() { return Err("getKey expects no arguments".into()); }
            Ok(Value::RuntimeArray(RuntimeStringSource::NativeCall { operation: 18, arguments: Vec::new() }))
        }
        Expression::Call { name, arguments } if name == "cursor.hide" || name == "cursor.show" => {
            if !arguments.is_empty() { return Err(format!("{name} expects no arguments")); }
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: if name == "cursor.hide" { 20 } else { 21 }, arguments: Vec::new() }))
        }
        Expression::Call { name, arguments } if name == "hexstringtonumber" => {
            if arguments.len() != 1 { return Err("hexStringToNumber expects exactly one string".into()); }
            match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(value) => u64::from_str_radix(&value, 16).map(|number| Value::Number(number as f64)).map_err(|_| "hexStringToNumber expects hexadecimal text".into()),
                Value::RuntimeString(source) => Ok(Value::RuntimeNumber(RuntimeNumberSource::ParseHexString(source))),
                _ => Err("hexStringToNumber expects a string".into()),
            }
        }
        Expression::Call { name, arguments } if name == "numbertohexstring" => {
            if arguments.len() != 1 { return Err("numberToHexString expects exactly one number".into()); }
            match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::Number(value) if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= u64::MAX as f64 => Ok(Value::String(format!("{:x}", value as u64))),
                Value::RuntimeNumber(source) => Ok(Value::RuntimeString(RuntimeStringSource::NumberToHex(Box::new(source)))),
                Value::Number(_) => Err("numberToHexString expects a non-negative whole number".into()),
                _ => Err("numberToHexString expects a number".into()),
            }
        }
        Expression::Call { name, arguments }
            if matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "numbertostring" | "stringtonumber") =>
        {
            let expected = if name == "pow" { 2 } else { 1 };
            if arguments.len() != expected { return Err(format!("{name} expects {expected} argument(s)")); }
            let mut values = Vec::with_capacity(arguments.len());
            for argument in arguments {
                values.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?);
            }
            match name.as_str() {
                "numbertostring" => match values.remove(0) {
                    Value::Number(value) => Ok(Value::String(value.to_string())),
                    Value::RuntimeNumber(source) => Ok(Value::RuntimeString(RuntimeStringSource::NumberToString(Box::new(source)))),
                    _ => Err("numberToString expects a number".into()),
                },
                "stringtonumber" => match values.remove(0) {
                    Value::String(value) => value.parse::<f64>().map(Value::Number).map_err(|_| "stringToNumber argument must contain a valid number".into()),
                    Value::RuntimeString(source) => Ok(Value::RuntimeNumber(RuntimeNumberSource::ParseString(source))),
                    _ => Err("stringToNumber expects a string".into()),
                },
                "pow" => match (&values[0], &values[1]) {
                    (Value::Number(base), Value::Number(exponent)) => Ok(Value::Number(base.powf(*exponent))),
                    (Value::RuntimeNumber(_), _) | (_, Value::RuntimeNumber(_)) => {
                        let operand = |value: Value| match value {
                            Value::Number(value) => Ok(RuntimeNumberOperand::Static(value)),
                            Value::RuntimeNumber(source) => Ok(RuntimeNumberOperand::Runtime(Box::new(source))),
                            _ => Err("pow expects two numbers".to_owned()),
                        };
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::Power {
                            base: operand(values[0].clone())?, exponent: operand(values[1].clone())?,
                        }))
                    }
                    _ => Err("pow expects two numbers".into()),
                },
                operation => match values.remove(0) {
                    Value::Number(value) => Ok(Value::Number(match operation {
                        "abs" => value.abs(), "round" => value.round(), "floor" => value.floor(),
                        "ceil" => value.ceil(), "sin" => value.sin(), "cos" => value.cos(),
                        "tan" => value.tan(), "asin" => value.asin(), "acos" => value.acos(),
                        "atan" => value.atan(), "sqrt" => value.sqrt(), _ => unreachable!(),
                    })),
                    Value::RuntimeNumber(source) => Ok(Value::RuntimeNumber(RuntimeNumberSource::UnaryMath {
                        operation: match operation { "abs" => "fabs", other => other }.to_owned(),
                        value: Box::new(source),
                    })),
                    _ => Err(format!("{name} expects a number")),
                },
            }
        }
        Expression::Call { name, arguments } if name == "warn" || name == "info" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one message")); }
            let message = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(message) => RuntimeStringSource::Literal(message),
                Value::RuntimeString(message) => message,
                _ => return Err(format!("{name} message must be a string")),
            };
            Ok(Value::RuntimeString(match message {
                RuntimeStringSource::Literal(message) => RuntimeStringSource::NativeCall {
                    operation: if name == "warn" { 15 } else { 16 }, arguments: vec![message],
                },
                message => RuntimeStringSource::NativeCallRuntime {
                    operation: if name == "warn" { 15 } else { 16 }, arguments: vec![message],
                },
            }))
        }
        Expression::Call { name, arguments } if name == "getconsolesize" => {
            if arguments.len() > 1 { return Err("getConsoleSize expects zero or one argument".into()); }
            let axis = if let Some(argument) = arguments.first() {
                match argument {
                    Expression::Variable(axis) if axis == "x" || axis == "y" => {
                        RuntimeStringSource::Literal(axis.clone())
                    }
                    _ => match evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)? {
                        Value::String(axis) if axis == "x" || axis == "y" => RuntimeStringSource::Literal(axis),
                        Value::RuntimeString(axis) => return Ok(Value::RuntimeString(RuntimeStringSource::NativeCallRuntime {
                            operation: 14,
                            arguments: vec![axis],
                        })),
                        _ => return Err("getConsoleSize argument must be x or y".into()),
                    },
                }
            } else { RuntimeStringSource::Literal(String::new()) };
            Ok(Value::RuntimeString(match axis {
                RuntimeStringSource::Literal(axis) => RuntimeStringSource::NativeCall { operation: 14, arguments: vec![axis] },
                axis => RuntimeStringSource::NativeCallRuntime { operation: 14, arguments: vec![axis] },
            }))
        }
        Expression::Call { name, arguments } if matches!(name.as_str(), "cls" | "clearscreen" | "clear") => {
            if !arguments.is_empty() {
                return Err(format!("{name} expects no arguments"));
            }
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 13, arguments: Vec::new() }))
        }
        Expression::Call { name, arguments } if name == "input" => {
            if arguments.len() != 1 {
                return Err("input expects exactly one prompt string".into());
            }
            let prompt = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(value) => RuntimeStringSource::Literal(value),
                Value::RuntimeString(value) => value,
                _ => return Err("input prompt must be a string".into()),
            };
            Ok(Value::RuntimeString(match prompt {
                RuntimeStringSource::Literal(prompt) => RuntimeStringSource::NativeCall { operation: 12, arguments: vec![prompt] },
                prompt => RuntimeStringSource::NativeCallRuntime { operation: 12, arguments: vec![prompt] },
            }))
        }
        Expression::Call { name, arguments } if name == "listinput" => {
            if arguments.is_empty() {
                return Err("listInput expects at least one choice".into());
            }
            if arguments.len() == 1 {
                match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                    Value::RuntimeArray(source) => return Ok(Value::RuntimeString(RuntimeStringSource::ListInput(Box::new(source)))),
                    Value::RuntimeString(_) => return Err("listInput expects an array, not a string".into()),
                    Value::Array(values) => {
                        let mut choices = Vec::new();
                        for value in values {
                            match value {
                                Value::String(value) if !value.is_empty() => choices.push(value),
                                Value::String(_) => return Err("listInput choices cannot be empty".into()),
                                _ => return Err("listInput array entries must be strings".into()),
                            }
                        }
                        if choices.is_empty() { return Err("listInput expects at least one choice".into()); }
                        return Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 9, arguments: vec![choices.iter().map(|choice| encode_runtime_array_item(choice)).collect::<Vec<_>>().join("\u{1f}")] }));
                    }
                    _ => return Err("listInput expects an array or strings".into()),
                }
            }
            let mut choices = Vec::new();
            for argument in arguments {
                match evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)? {
                    Value::String(value) if !value.is_empty() => choices.push(value),
                    Value::String(_) => return Err("listInput choices cannot be empty".into()),
                    _ => return Err("listInput choices must be strings".into()),
                }
            }
            if choices.iter().any(|choice| choice.contains('\u{1f}')) { return Err("listInput choices cannot contain the reserved unit-separator character".into()); }
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 9, arguments: vec![choices.join("\u{1f}")] }))
        }
        Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") => {
            if arguments.len() != 1 {
                return Err(format!("{name} expects exactly one string argument"));
            }
            let contents = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(value) => RuntimeStringSource::Literal(value),
                Value::RuntimeString(value) => value,
                _ => return Err(format!("{name} argument must be a string")),
            };
            Ok(Value::RuntimeString(match contents {
                RuntimeStringSource::Literal(contents) => RuntimeStringSource::NativeCall { operation: 10, arguments: vec![contents] },
                contents => RuntimeStringSource::NativeCallRuntime { operation: 10, arguments: vec![contents] },
            }))
        }
        Expression::Call { name, arguments }
            if matches!(
                name.as_str(),
                "system.info"
                    | "terminal.info"
                    | "file.watch"
                    | "serial.read"
                    | "serial.write"
                    | "bluetooth.scan"
                    | "bluetooth.pair"
| "signal.wait"
            ) =>
        {
            let (operation, expected) = match name.as_str() {
                "system.info" => (1, 0),
                "terminal.info" => (2, 0),
                "file.watch" => (3, 1),
                "serial.read" => (4, 3),
                "serial.write" => (5, 3),
                "bluetooth.scan" => (6, 0),
                "signal.wait" => (7, 1),
                "bluetooth.pair" => (8, 1),
                _ => unreachable!(),
            };
            if arguments.len() != expected {
                return Err(format!("{name} expects {expected} argument(s)"));
            }
            if name == "file.watch" {
                let path = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                    Value::String(path) => RuntimeStringSource::Literal(path),
                    Value::RuntimeString(path) => path,
                    _ => return Err("file.watch path must be a string".into()),
                };
                return Ok(Value::RuntimeString(match path {
                    RuntimeStringSource::Literal(path) => RuntimeStringSource::NativeCall { operation, arguments: vec![path] },
                    path => RuntimeStringSource::NativeCallRuntime { operation, arguments: vec![path] },
                }));
            }
            let mut runtime_values = Vec::with_capacity(arguments.len());
            let mut has_runtime_values = false;
            for (index, argument) in arguments.iter().enumerate() {
                let value = evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?;
                let numeric_argument = matches!(name.as_str(), "serial.read" | "serial.write")
                    && (index == 1 || (name == "serial.read" && index == 2));
                let source = if numeric_argument {
                    let number = match value {
                        Value::Number(number) => {
                            if !number.is_finite() || number.fract() != 0.0 || number < 1.0
                                || (index == 1 && number > 4_000_000.0)
                                || (index == 2 && number > 1_048_576.0) {
                                return Err(if index == 1 {
                                    format!("{name} baud rate must be a whole number from 1 to 4000000")
                                } else {
                                    "serial.read maximum byte count must be a whole number from 1 to 1048576".into()
                                });
                            }
                            RuntimeStringSource::Literal((number as u32).to_string())
                        }
                        Value::RuntimeNumber(number) => {
                            has_runtime_values = true;
                            RuntimeStringSource::NumberToString(Box::new(number))
                        }
                        _ => return Err(format!("{name} argument {} must be a number", index + 1)),
                    };
                    number
                } else {
                    match value {
                        Value::String(value) => {
                            if index == 0 && value.is_empty()
                                && matches!(name.as_str(), "serial.read" | "serial.write" | "signal.wait" | "bluetooth.pair") {
                                return Err(format!("{name} first argument cannot be empty"));
                            }
                            RuntimeStringSource::Literal(value)
                        }
                        Value::RuntimeString(source) => {
                            has_runtime_values = true;
                            source
                        }
                        _ => return Err(format!("{name} argument {} must be a string", index + 1)),
                    }
                };
                runtime_values.push(source);
            }
            if has_runtime_values {
                Ok(Value::RuntimeString(RuntimeStringSource::NativeCallRuntime {
                    operation,
                    arguments: runtime_values,
                }))
            } else {
                let values = runtime_values.into_iter().map(|value| match value {
                    RuntimeStringSource::Literal(value) => Ok(value),
                    _ => Err("Internal error: dynamic native argument was not marked as runtime".to_owned()),
                }).collect::<Result<Vec<_>, _>>()?;
                Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation, arguments: values }))
            }
        }
        Expression::Call { name, arguments } if name == "random.secure" => {
            if arguments.len() != 1 {
                return Err("random.secure expects exactly one byte count".into());
            }
            let byte_count = match evaluate(
                &arguments[0],
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::Number(value)
                    if value.is_finite()
                        && value.fract() == 0.0
                        && value >= 1.0
                        && value <= 1_048_576.0 =>
                {
                    value as u32
                }
                Value::Number(_) => {
                    return Err(
                        "random.secure byte count must be a whole number from 1 to 1048576".into(),
                    );
                }
                Value::RuntimeString(source) => {
                    return Ok(Value::RuntimeString(RuntimeStringSource::SecureRandomFrom(Box::new(source))));
                }
                Value::RuntimeNumber(source) => {
                    return Ok(Value::RuntimeString(RuntimeStringSource::SecureRandomFrom(Box::new(
                        RuntimeStringSource::NumberToString(Box::new(source)),
                    ))));
                }
                _ => return Err("random.secure byte count must be a number or a numeric runtime value".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::SecureRandom(byte_count)))
        }
        Expression::Call { name, arguments } if name == "net.udp.receive" => {
            if arguments.len() != 2 {
                return Err(
                    "net.udp.receive expects a socket handle and maximum byte count".into(),
                );
            }
            let variable = match evaluate(
                &arguments[0],
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::NetworkHandle(variable) => variable,
                _ => return Err("net.udp.receive expects a handle returned by net.udp.open".into()),
            };
            let maximum = match evaluate(&arguments[1], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= 65507.0 => {
                    return Ok(Value::RuntimeString(RuntimeStringSource::UdpReceive { variable, maximum: value as u32 }));
                }
                Value::Number(_) => return Err("net.udp.receive maximum must be a whole number from 1 to 65507".into()),
                Value::RuntimeNumber(maximum) => maximum,
                _ => return Err("net.udp.receive maximum must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::UdpReceiveDynamic { variable, maximum: Box::new(maximum) }))
        }
        Expression::Call { name, arguments } if name == "net.receive" => {
            if arguments.len() != 2 {
                return Err(
                    "net.receive expects a connection handle and maximum byte count".into(),
                );
            }
            let variable = match evaluate(
                &arguments[0],
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::NetworkHandle(variable) => variable,
                _ => return Err("net.receive expects a handle returned by net.tcp.connect".into()),
            };
            let maximum = match evaluate(&arguments[1], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= 16_777_216.0 => {
                    return Ok(Value::RuntimeString(RuntimeStringSource::TcpReceive { variable, maximum: value as u32 }));
                }
                Value::Number(_) => return Err("net.receive maximum must be a whole number from 1 to 16777216".into()),
                Value::RuntimeNumber(maximum) => maximum,
                _ => return Err("net.receive maximum must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::TcpReceiveDynamic { variable, maximum: Box::new(maximum) }))
        }
        Expression::Call { name, arguments } if name == "stdin.read" => {
            if !arguments.is_empty() {
                return Err("stdin.read expects no arguments".into());
            }
            Ok(Value::RuntimeString(RuntimeStringSource::StdinRead))
        }
        Expression::Call { name, arguments } if name == "args.get" => {
            if arguments.len() != 1 {
                return Err("args.get expects exactly one argument".into());
            }
            let index = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value < i32::MAX as f64 => {
                    return Ok(Value::RuntimeString(RuntimeStringSource::Argument(value as u32)));
                }
                Value::Number(_) => return Err("args.get index must be a non-negative whole number within the 32-bit range".into()),
                Value::RuntimeNumber(source) => source,
                _ => return Err("args.get index must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::ArgumentDynamic(Box::new(index))))
        }
        Expression::Call { name, arguments } if name == "env.get" => {
            if arguments.len() != 1 {
                return Err("env.get expects exactly one argument".into());
            }
            let name = match evaluate(
                &arguments[0],
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::String(name) if !name.is_empty() => RuntimeStringSource::Literal(name),
                Value::String(_) => return Err("env.get variable name cannot be empty".into()),
                Value::RuntimeString(name) => name,
                _ => return Err("env.get variable name must be a string".into()),
            };
            Ok(Value::RuntimeString(match name {
                RuntimeStringSource::Literal(name) => RuntimeStringSource::EnvironmentGet(name),
                name => RuntimeStringSource::NativeCallRuntime { operation: 19, arguments: vec![name] },
            }))
        }
        Expression::Call { name, arguments } if name.contains('.') && variables.get(&format!("\0private:{}", name.split('.').next().unwrap_or(""))).or_else(|| variables.get(&format!("\0fileprivate:{}", name.split('.').next().unwrap_or("")))).or_else(|| variables.get(name.split('.').next().unwrap_or(""))).is_some_and(|value| matches!(value, Value::Array(_) | Value::String(_))) => {
            let (receiver, method) = name.split_once('.').unwrap();
            let receiver_value = variables.get(&format!("\0private:{receiver}")).or_else(|| variables.get(&format!("\0fileprivate:{receiver}"))).or_else(|| variables.get(receiver)).cloned().unwrap();
            if let Value::String(value) = receiver_value {
                let mut evaluated = Vec::with_capacity(arguments.len());
                for argument in arguments { evaluated.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?); }
                return match method {
                    "length" if evaluated.is_empty() => Ok(Value::Number(value.chars().count() as f64)),
                    "slice" if (1..=2).contains(&evaluated.len()) => {
                        if evaluated.iter().any(|item| matches!(item, Value::RuntimeNumber(_))) {
                            let to_operand = |item: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                                match item {
                                    Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                                    Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                                    _ => Err(format!("{label} must be a number")),
                                }
                            };
                            let mut args = evaluated;
                            let start = to_operand(args.remove(0), "string slice start")?;
                            let end = if args.is_empty() { None } else { Some(to_operand(args.remove(0), "string slice end")?) };
                            Ok(Value::RuntimeString(RuntimeStringSource::SliceDynamic { source: Box::new(RuntimeStringSource::Literal(value)), start, end }))
                        } else {
                            let start = array_position(&evaluated[0], value.chars().count(), "string slice start")?;
                            let end = if evaluated.len() == 2 { array_position(&evaluated[1], value.chars().count(), "string slice end")? } else { value.chars().count() };
                            let chars = value.chars().collect::<Vec<_>>();
                            Ok(Value::String(chars[start.min(chars.len())..end.min(chars.len())].iter().collect()))
                        }
                    }
                    "indexof" if evaluated.len() == 1 => match evaluated.remove(0) {
                        Value::String(needle) => Ok(Value::Number(value.find(&needle).map(|byte| value[..byte].chars().count() as f64).unwrap_or(-1.0))),
                        Value::RuntimeString(needle) => Ok(Value::RuntimeNumber(RuntimeNumberSource::StringIndexOf { source: Box::new(RuntimeStringSource::Literal(value)), value: StringOperand::Runtime(needle) })),
                        _ => Err("string.indexOf expects a string".into()),
                    },
                    "tolowercase" if evaluated.is_empty() => Ok(Value::String(value.to_lowercase())),
                    "touppercase" if evaluated.is_empty() => Ok(Value::String(value.to_uppercase())),
                    _ => Err(format!("Unknown string method or invalid argument count: {name}")),
                };
            }
            let mut values = match receiver_value {
                Value::Array(values) => values,
                _ => return Err(format!("'{receiver}' does not support method calls")),
            };
            let receiver_key = if variables.contains_key(&format!("\0private:{receiver}")) {
                format!("\0private:{receiver}")
            } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                format!("\0fileprivate:{receiver}")
            } else {
                receiver.to_owned()
            };
            if constants.contains(&receiver_key) && matches!(method, "push" | "pop" | "shift" | "unshift" | "splice") {
                return Err(format!("Cannot modify constant array '{receiver}'"));
            }
            if matches!(method, "push" | "pop" | "shift" | "unshift" | "splice") {
                let encoded = value_to_runtime_array_encoding(&Value::Array(values))?;
                file_actions.push(CompiledAction::LoadRuntimeString {
                    name: receiver_key.clone(),
                    source: RuntimeStringSource::Literal(encoded),
                    global: !in_function,
                });
                variables.insert(
                    receiver_key.clone(),
                    Value::RuntimeArray(RuntimeStringSource::Variable(receiver_key)),
                );
                return evaluate(expression, variables, constants, functions, file_actions, in_function, return_value);
            }
            let mut evaluated = Vec::with_capacity(arguments.len());
            for argument in arguments {
                evaluated.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?);
            }
            let result = match method {
                "length" if evaluated.is_empty() => Value::Number(values.len() as f64),
                "push" if !evaluated.is_empty() => {
                    values.extend(evaluated);
                    Value::Number(values.len() as f64)
                }
                "pop" if evaluated.is_empty() => values.pop().unwrap_or(Value::Null),
                "shift" if evaluated.is_empty() => {
                    if values.is_empty() { Value::Null } else { values.remove(0) }
                }
                "unshift" if !evaluated.is_empty() => {
                    for (index, value) in evaluated.into_iter().enumerate() {
                        values.insert(index, value);
                    }
                    Value::Number(values.len() as f64)
                }
                "includes" if evaluated.len() == 1 => Value::Boolean(values.iter().any(|item| values_equal(item, &evaluated[0]))),
                "indexof" if evaluated.len() == 1 => Value::Number(values.iter().position(|item| values_equal(item, &evaluated[0])).map(|index| index as f64).unwrap_or(-1.0)),
                "slice" if (1..=2).contains(&evaluated.len()) => {
                    let start = array_position(&evaluated[0], values.len(), "slice start")?;
                    let end = if evaluated.len() == 2 { array_position(&evaluated[1], values.len(), "slice end")? } else { values.len() };
                    let start = start.min(values.len());
                    let end = end.min(values.len());
                    Value::Array(if end < start { Vec::new() } else { values[start..end].to_vec() })
                }
                "splice" if evaluated.len() >= 2 => {
                    let start = array_position(&evaluated[0], values.len(), "splice start")?.min(values.len());
                    let count = array_index(&evaluated[1], values.len(), "splice count")?.min(values.len() - start);
                    let inserted = evaluated.into_iter().skip(2).collect::<Vec<_>>();
                    let removed = values.splice(start..start + count, inserted).collect::<Vec<_>>();
                    Value::Array(removed)
                }
                _ => return Err(format!("Unknown array method or invalid argument count: {name}")),
            };
            if RUNTIME_BRANCH_DEPTH.with(|depth| depth.get() > 0) {
                let encoded = value_to_runtime_array_encoding(&Value::Array(values.clone()))?;
                file_actions.push(CompiledAction::LoadRuntimeString {
                    name: receiver_key.clone(),
                    source: RuntimeStringSource::Literal(encoded),
                    global: !in_function,
                });
                variables.insert(receiver_key.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(receiver_key)));
            } else {
                variables.insert(receiver_key, Value::Array(values));
            }
            Ok(result)
        }
        Expression::Call { name, arguments } if name.contains('.') && variables.get(&format!("\0private:{}", name.split('.').next().unwrap_or(""))).or_else(|| variables.get(&format!("\0fileprivate:{}", name.split('.').next().unwrap_or("")))).or_else(|| variables.get(name.split('.').next().unwrap_or(""))).is_some_and(|value| matches!(value, Value::RuntimeArray(_))) => {
            let (receiver, method) = name.split_once('.').unwrap();
            let source = match variables.get(&format!("\0private:{receiver}")).or_else(|| variables.get(&format!("\0fileprivate:{receiver}"))).or_else(|| variables.get(receiver)).cloned().unwrap() { Value::RuntimeArray(source) => source, _ => unreachable!() };
            let receiver_key = if variables.contains_key(&format!("\0private:{receiver}")) {
                format!("\0private:{receiver}")
            } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                format!("\0fileprivate:{receiver}")
            } else {
                receiver.to_owned()
            };
            if constants.contains(&receiver_key) && matches!(method, "push" | "pop" | "shift" | "unshift" | "splice") {
                return Err(format!("Cannot modify constant array '{receiver}'"));
            }
            let mut evaluated = Vec::with_capacity(arguments.len());
            for argument in arguments { evaluated.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?); }
            match method {
                "length" if evaluated.is_empty() => Ok(Value::RuntimeNumber(RuntimeNumberSource::ArrayLength(Box::new(source)))),
                "slice" if (1..=2).contains(&evaluated.len()) => {
                    let to_operand = |value: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                        match value {
                            Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                            Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                            _ => Err(format!("{label} must be a number")),
                        }
                    };
                    let start = to_operand(evaluated.remove(0), "array slice start")?;
                    let end = if evaluated.is_empty() { None } else { Some(to_operand(evaluated.remove(0), "array slice end")?) };
                    Ok(Value::RuntimeArray(RuntimeStringSource::ArraySliceDynamic { source: Box::new(source), start, end }))
                }
                "splice" if evaluated.len() >= 2 => {
                    let to_operand = |value: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                        match value {
                            Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                            Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                            _ => Err(format!("{label} must be a number")),
                        }
                    };
                    let start = to_operand(evaluated.remove(0), "array splice start")?;
                    let delete_count = to_operand(evaluated.remove(0), "array splice delete count")?;
                    let inserted = evaluated.into_iter().map(|value| match value {
                        Value::String(value) => Ok(StringOperand::Static(value)),
                        Value::Number(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Boolean(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Null => Ok(StringOperand::Static("null".into())),
                        Value::RuntimeString(source) => Ok(StringOperand::Runtime(source)),
                        Value::RuntimeNumber(source) => Ok(StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source)))),
                        Value::RuntimeBoolean(source) => runtime_boolean_string_operand(source),
                        _ => Err("Runtime array.splice accepts scalar inserted values only".into()),
                    }).collect::<Result<Vec<_>, String>>()?;
                    let key = if variables.contains_key(&format!("\0private:{receiver}")) {
                        format!("\0private:{receiver}")
                    } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                        format!("\0fileprivate:{receiver}")
                    } else {
                        receiver.to_owned()
                    };
                    let result = format!("\0array_splice:{}", RUNTIME_FUNCTION_FRAME_ID.fetch_add(1, Ordering::Relaxed));
                    file_actions.push(CompiledAction::ArraySplice {
                        array_variable: key.clone(), result_variable: result.clone(), start, delete_count, inserted,
                    });
                    variables.insert(key.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(key)));
                    variables.insert(result.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(result.clone())));
                    Ok(Value::RuntimeArray(RuntimeStringSource::Variable(result)))
                }
                "pop" | "shift" if evaluated.is_empty() => {
                    let key = if variables.contains_key(&format!("\0private:{receiver}")) {
                        format!("\0private:{receiver}")
                    } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                        format!("\0fileprivate:{receiver}")
                    } else {
                        receiver.to_owned()
                    };
                    let result = format!("\0array_remove:{}", RUNTIME_FUNCTION_FRAME_ID.fetch_add(1, Ordering::Relaxed));
                    file_actions.push(CompiledAction::ArrayRemove {
                        array_variable: key.clone(),
                        result_variable: result.clone(),
                        from_start: method == "shift",
                    });
                    variables.insert(key.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(key)));
                    variables.insert(result.clone(), Value::RuntimeString(RuntimeStringSource::Variable(result.clone())));
                    Ok(Value::RuntimeString(RuntimeStringSource::Variable(result)))
                }
                "push" if !evaluated.is_empty() => {
                    let values = evaluated.into_iter().map(|value| match value {
                        Value::String(value) => Ok(StringOperand::Static(value)),
                        Value::Number(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Boolean(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Null => Ok(StringOperand::Static("null".into())),
                        Value::RuntimeString(source) => Ok(StringOperand::Runtime(source)),
                        Value::RuntimeNumber(source) => Ok(StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source)))),
                        Value::RuntimeBoolean(source) => runtime_boolean_string_operand(source),
                        _ => Err("Runtime array.push accepts scalar values only".into()),
                    }).collect::<Result<Vec<_>, String>>()?;
                    let updated = RuntimeStringSource::ArrayAppend { source: Box::new(source), values };
                    let key = if variables.contains_key(&format!("\0private:{receiver}")) {
                        format!("\0private:{receiver}")
                    } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                        format!("\0fileprivate:{receiver}")
                    } else {
                        receiver.to_owned()
                    };
                    file_actions.push(CompiledAction::LoadRuntimeString { name: key.clone(), source: updated.clone(), global: !in_function });
                    variables.insert(key.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(key.clone())));
                    Ok(Value::RuntimeNumber(RuntimeNumberSource::ArrayLength(Box::new(RuntimeStringSource::Variable(key)))))
                }
                "unshift" if !evaluated.is_empty() => {
                    let values = evaluated.into_iter().map(|value| match value {
                        Value::String(value) => Ok(StringOperand::Static(value)),
                        Value::Number(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Boolean(value) => Ok(StringOperand::Static(value.to_string())),
                        Value::Null => Ok(StringOperand::Static("null".into())),
                        Value::RuntimeString(source) => Ok(StringOperand::Runtime(source)),
                        Value::RuntimeNumber(source) => Ok(StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source)))),
                        Value::RuntimeBoolean(source) => runtime_boolean_string_operand(source),
                        _ => Err("Runtime array.unshift accepts scalar values only".into()),
                    }).collect::<Result<Vec<_>, String>>()?;
                    let updated = RuntimeStringSource::ArrayPrepend { source: Box::new(source), values };
                    let key = if variables.contains_key(&format!("\0private:{receiver}")) {
                        format!("\0private:{receiver}")
                    } else if variables.contains_key(&format!("\0fileprivate:{receiver}")) {
                        format!("\0fileprivate:{receiver}")
                    } else {
                        receiver.to_owned()
                    };
                    file_actions.push(CompiledAction::LoadRuntimeString { name: key.clone(), source: updated, global: !in_function });
                    variables.insert(key.clone(), Value::RuntimeArray(RuntimeStringSource::Variable(key.clone())));
                    Ok(Value::RuntimeNumber(RuntimeNumberSource::ArrayLength(Box::new(RuntimeStringSource::Variable(key)))))
                }
                "includes" if evaluated.len() == 1 => {
                    let value = match evaluated.remove(0) {
                        Value::String(value) => StringOperand::Static(value),
                        Value::Number(value) => StringOperand::Static(value.to_string()),
                        Value::Boolean(value) => StringOperand::Static(value.to_string()),
                        Value::Null => StringOperand::Static("null".into()),
                        Value::RuntimeString(source) => StringOperand::Runtime(source),
                        Value::RuntimeNumber(source) => StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source))),
                        Value::RuntimeBoolean(source) => runtime_boolean_string_operand(source)?,
                        _ => return Err("array.includes expects a scalar value".into()),
                    };
                    Ok(Value::RuntimeBoolean(RuntimeBooleanSource::ArrayIncludes { source: Box::new(source), value }))
                }
                "indexof" if evaluated.len() == 1 => {
                    let value = match evaluated.remove(0) {
                        Value::String(value) => StringOperand::Static(value),
                        Value::Number(value) => StringOperand::Static(value.to_string()),
                        Value::Boolean(value) => StringOperand::Static(value.to_string()),
                        Value::Null => StringOperand::Static("null".into()),
                        Value::RuntimeString(source) => StringOperand::Runtime(source),
                        Value::RuntimeNumber(source) => StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(source))),
                        Value::RuntimeBoolean(source) => runtime_boolean_string_operand(source)?,
                        _ => return Err("array.indexOf expects a scalar value".into()),
                    };
                    Ok(Value::RuntimeNumber(RuntimeNumberSource::ArrayIndexOf { source: Box::new(source), value }))
                }
                _ => Err(format!("Unknown runtime array method or invalid argument count: {name}")),
            }
        }
        Expression::Call { name, arguments } if name.contains('.') && variables.get(&format!("\0private:{}", name.split('.').next().unwrap_or(""))).or_else(|| variables.get(&format!("\0fileprivate:{}", name.split('.').next().unwrap_or("")))).or_else(|| variables.get(name.split('.').next().unwrap_or(""))).is_some_and(|value| matches!(value, Value::RuntimeString(_))) => {
            let (receiver, method) = name.split_once('.').unwrap();
            let source = match variables.get(&format!("\0private:{receiver}")).or_else(|| variables.get(&format!("\0fileprivate:{receiver}"))).or_else(|| variables.get(receiver)).cloned().unwrap() { Value::RuntimeString(source) => source, _ => unreachable!() };
            let mut evaluated = Vec::with_capacity(arguments.len());
            for argument in arguments { evaluated.push(evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?); }
            match method {
                "length" if evaluated.is_empty() => Ok(Value::RuntimeNumber(RuntimeNumberSource::StringLength(Box::new(source)))),
                "slice" if (1..=2).contains(&evaluated.len()) => {
                    let to_operand = |value: Value, label: &str| -> Result<RuntimeNumberOperand, String> {
                        match value {
                            Value::Number(number) => Ok(RuntimeNumberOperand::Static(number)),
                            Value::RuntimeNumber(number) => Ok(RuntimeNumberOperand::Runtime(Box::new(number))),
                            _ => Err(format!("{label} must be a number")),
                        }
                    };
                    let start = to_operand(evaluated.remove(0), "string slice start")?;
                    let end = if evaluated.is_empty() { None } else { Some(to_operand(evaluated.remove(0), "string slice end")?) };
                    Ok(Value::RuntimeString(RuntimeStringSource::SliceDynamic { source: Box::new(source), start, end }))
                }
                "indexof" if evaluated.len() == 1 => {
                    let value = match evaluated.remove(0) { Value::String(value) => StringOperand::Static(value), Value::RuntimeString(source) => StringOperand::Runtime(source), _ => return Err("string.indexOf expects a string".into()) };
                    Ok(Value::RuntimeNumber(RuntimeNumberSource::StringIndexOf { source: Box::new(source), value }))
                }
                "tolowercase" if evaluated.is_empty() => Ok(Value::RuntimeString(RuntimeStringSource::CaseConvert { source: Box::new(source), uppercase: false })),
                "touppercase" if evaluated.is_empty() => Ok(Value::RuntimeString(RuntimeStringSource::CaseConvert { source: Box::new(source), uppercase: true })),
                _ => Err(format!("Unknown runtime string method or invalid argument count: {name}")),
            }
        }
        Expression::Call { name, arguments } if functions.contains_key(name) => {
            let function = functions.get(name).expect("function checked above").clone();
            if let Some(kind) = function.runtime_kind {
                if arguments.len() == function.parameters.len() {
                    let symbol = runtime_function_symbol(name);
                    let mut runtime_arguments = Vec::with_capacity(arguments.len());
                    for (index, argument) in arguments.iter().enumerate() {
                        let value = evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)?;
                        if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                            runtime_arguments.push(RuntimeFunctionArgument::Array(match value {
                                Value::Array(value) => StringOperand::Static(value_to_runtime_array_encoding(&Value::Array(value))?),
                                Value::RuntimeArray(source) => StringOperand::Runtime(source),
                                _ => return Err(format!("Runtime function '{name}' argument {} must be an array", index + 1)),
                            }));
                        } else if function.runtime_string_parameters.get(index).copied().unwrap_or(false) {
                            runtime_arguments.push(RuntimeFunctionArgument::String(match value {
                                Value::String(value) => StringOperand::Static(value),
                                Value::Number(value) => StringOperand::Static(value.to_string()),
                                Value::Boolean(value) => StringOperand::Static(value.to_string()),
                                Value::Null => StringOperand::Static("null".into()),
                                Value::Array(value) => StringOperand::Static(value_to_runtime_array_encoding(&Value::Array(value))?),
                                Value::RuntimeString(value) | Value::RuntimeArray(value) => StringOperand::Runtime(value),
                                Value::RuntimeNumber(value) => StringOperand::Runtime(RuntimeStringSource::NumberToString(Box::new(value))),
                                Value::RuntimeBoolean(value) => runtime_boolean_string_operand(value)?,
                                _ => return Err(format!("Runtime function '{name}' argument {} cannot be converted to a string", index + 1)),
                            }));
                        } else {
                            runtime_arguments.push(RuntimeFunctionArgument::Number(match value {
                                Value::Number(value) => RuntimeNumberOperand::Static(value),
                                Value::RuntimeNumber(value) => RuntimeNumberOperand::Runtime(Box::new(value)),
                                _ => return Err(format!("Runtime function '{name}' argument {} must be a number", index + 1)),
                            }));
                        }
                    }
                    return Ok(match kind {
                        FunctionReturnKind::Number => Value::RuntimeNumber(RuntimeNumberSource::UserFunctionMixedCall { symbol, arguments: runtime_arguments }),
                        FunctionReturnKind::Boolean => Value::RuntimeBoolean(RuntimeBooleanSource::UserFunctionMixedCall { symbol, arguments: runtime_arguments }),
                        FunctionReturnKind::String => Value::RuntimeString(RuntimeStringSource::UserFunctionMixedCall { symbol, arguments: runtime_arguments }),
                    });
                }
            }
            let detail = functions.get(name).map(|function| {
                if function.runtime_kind.is_none() {
                    runtime_function_rejection_reason(function, functions)
                } else {
                    format!("expected {} argument(s), received {}", function.parameters.len(), arguments.len())
                }
            }).unwrap_or_else(|| "the function declaration was not registered".to_owned());
            return Err(format!(
                "Function '{name}' cannot be lowered to runtime: {detail}; compilation will not execute function bodies"
            ));
        }
        Expression::Call { name, arguments } => Err(format!(
            "Runtime function '{name}' with {} argument(s) is not supported in this expression context yet",
            arguments.len()
        )),
        Expression::UnaryMinus(value) => match evaluate(
            value,
            variables,
            constants,
            functions,
            file_actions,
            in_function,
            return_value,
        )? {
            Value::Number(value) => Ok(Value::Number(-value)),
            _ => Err("Unary minus requires a number".into()),
        },
        Expression::Binary { left, op, right } => {
            let left = evaluate(
                left,
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )?;
            let right = evaluate(
                right,
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )?;
            match op {
                BinaryOp::Add => match (left, right) {
                    (Value::String(left), Value::String(right)) => Ok(Value::String(left + &right)),
                    (Value::String(left), Value::RuntimeString(right)) =>
                        Ok(Value::RuntimeString(RuntimeStringSource::Concat(vec![
                            RuntimeStringPart::Static(left),
                            RuntimeStringPart::Dynamic(right),
                        ]))),
                    (Value::RuntimeString(left), Value::String(right)) =>
                        Ok(Value::RuntimeString(RuntimeStringSource::Concat(vec![
                            RuntimeStringPart::Dynamic(left),
                            RuntimeStringPart::Static(right),
                        ]))),
                    (Value::RuntimeString(left), Value::RuntimeString(right)) =>
                        Ok(Value::RuntimeString(RuntimeStringSource::Concat(vec![
                            RuntimeStringPart::Dynamic(left),
                            RuntimeStringPart::Dynamic(right),
                        ]))),
                    (Value::Number(left), Value::Number(right)) => Ok(Value::Number(left + right)),
                    (Value::RuntimeNumber(left), Value::RuntimeNumber(right)) =>
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::Binary {
                            left: RuntimeNumberOperand::Runtime(Box::new(left)),
                            operator: BinaryOp::Add,
                            right: RuntimeNumberOperand::Runtime(Box::new(right)),
                        })),
                    (Value::RuntimeNumber(left), Value::Number(right)) =>
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::Binary {
                            left: RuntimeNumberOperand::Runtime(Box::new(left)),
                            operator: BinaryOp::Add,
                            right: RuntimeNumberOperand::Static(right),
                        })),
                    (Value::Number(left), Value::RuntimeNumber(right)) =>
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::Binary {
                            left: RuntimeNumberOperand::Static(left),
                            operator: BinaryOp::Add,
                            right: RuntimeNumberOperand::Runtime(Box::new(right)),
                        })),
                    _ => Err("Addition requires two numbers or two strings".into()),
                },
                BinaryOp::And | BinaryOp::Or => match (left, right) {
                    (Value::Boolean(a), Value::Boolean(b)) => Ok(Value::Boolean(if matches!(op, BinaryOp::And) { a && b } else { a || b })),
                    (left, right) if matches!(left, Value::RuntimeBoolean(_)) || matches!(right, Value::RuntimeBoolean(_)) => {
                        let to_source = |value: Value| match value {
                            Value::Boolean(value) => Ok(RuntimeBooleanSource::Constant(value)),
                            Value::RuntimeBoolean(source) => Ok(source),
                            _ => Err("Boolean operators require true or false values".to_owned()),
                        };
                        let left = Box::new(to_source(left)?);
                        let right = Box::new(to_source(right)?);
                        Ok(Value::RuntimeBoolean(if matches!(op, BinaryOp::And) {
                            RuntimeBooleanSource::And(left, right)
                        } else {
                            RuntimeBooleanSource::Or(left, right)
                        }))
                    }
                    _ => Err("Boolean operators require true or false values".into()),
                },
                BinaryOp::Equal | BinaryOp::NotEqual => {
                    if matches!(left, Value::RuntimeNumber(_)) || matches!(right, Value::RuntimeNumber(_)) {
                        let operand = |value: Value| match value {
                            Value::Number(value) => Ok(RuntimeNumberOperand::Static(value)),
                            Value::RuntimeNumber(source) => Ok(RuntimeNumberOperand::Runtime(Box::new(source))),
                            _ => Err("Runtime numeric comparisons require two numbers".to_owned()),
                        };
                        return Ok(Value::RuntimeBoolean(RuntimeBooleanSource::NumberComparison {
                            left: operand(left)?, operator: *op, right: operand(right)?,
                        }));
                    }
                    if matches!(left, Value::RuntimeString(_)) || matches!(right, Value::RuntimeString(_)) {
                        let left = match left {
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            Value::String(value) => StringOperand::Static(value),
                            _ => return Err("Runtime string comparisons require two strings".into()),
                        };
                        let right = match right {
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            Value::String(value) => StringOperand::Static(value),
                            _ => return Err("Runtime string comparisons require two strings".into()),
                        };
                        return Ok(Value::RuntimeBoolean(RuntimeBooleanSource::Comparison(RuntimeComparison {
                            left, right, operator: *op,
                        })));
                    }
                    let equal = match (&left, &right) {
                        (Value::Number(a), Value::Number(b)) => a == b,
                        (Value::Boolean(a), Value::Boolean(b)) => a == b,
                        (Value::String(a), Value::String(b)) => a == b,
                        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(left, right)| values_equal(left, right)),
                        (Value::Null, Value::Null) => true,
                        (Value::Null, _) | (_, Value::Null) => false,
                        (Value::ProcessHandle(_), _) | (_, Value::ProcessHandle(_)) => return Err("Process handles cannot be compared".into()),
                        _ => false,
                    };
                    Ok(Value::Boolean(if matches!(op, BinaryOp::Equal) { equal } else { !equal }))
                }
                BinaryOp::Greater
                | BinaryOp::Less
                | BinaryOp::GreaterEqual
                | BinaryOp::LessEqual => {
                    if matches!(left, Value::RuntimeNumber(_)) || matches!(right, Value::RuntimeNumber(_)) {
                        let operand = |value: Value| match value {
                            Value::Number(value) => Ok(RuntimeNumberOperand::Static(value)),
                            Value::RuntimeNumber(source) => Ok(RuntimeNumberOperand::Runtime(Box::new(source))),
                            _ => Err("Runtime numeric comparisons require two numbers".to_owned()),
                        };
                        return Ok(Value::RuntimeBoolean(RuntimeBooleanSource::NumberComparison {
                            left: operand(left)?, operator: *op, right: operand(right)?,
                        }));
                    }
                    if matches!(left, Value::RuntimeString(_)) || matches!(right, Value::RuntimeString(_)) {
                        let left = match left {
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            Value::String(value) => StringOperand::Static(value),
                            _ => return Err("Runtime string comparisons require two strings".into()),
                        };
                        let right = match right {
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            Value::String(value) => StringOperand::Static(value),
                            _ => return Err("Runtime string comparisons require two strings".into()),
                        };
                        return Ok(Value::RuntimeBoolean(RuntimeBooleanSource::Comparison(RuntimeComparison {
                            left, right, operator: *op,
                        })));
                    }
                    let ordering = match (&left, &right) {
                        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b),
                        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
                        _ => return Err("Comparison requires values of the same comparable type".into()),
                    }.ok_or("Cannot compare NaN values")?;
                    use std::cmp::Ordering;
                    Ok(Value::Boolean(match op {
                        BinaryOp::Greater => ordering == Ordering::Greater,
                        BinaryOp::Less => ordering == Ordering::Less,
                        BinaryOp::GreaterEqual => ordering != Ordering::Less,
                        BinaryOp::LessEqual => ordering != Ordering::Greater,
                        _ => unreachable!(),
                    }))
                }
                _ => match (left, right) {
                    (left @ Value::RuntimeNumber(_), right @ (Value::RuntimeNumber(_) | Value::Number(_)))
                    | (left @ Value::Number(_), right @ Value::RuntimeNumber(_)) => {
                        let operand = |value: Value| match value {
                            Value::Number(value) => RuntimeNumberOperand::Static(value),
                            Value::RuntimeNumber(source) => RuntimeNumberOperand::Runtime(Box::new(source)),
                            _ => unreachable!(),
                        };
                        Ok(Value::RuntimeNumber(RuntimeNumberSource::Binary {
                            left: operand(left), operator: *op, right: operand(right),
                        }))
                    }
                    (Value::Number(a), Value::Number(b)) => {
                        let value = match op {
                            BinaryOp::Add => a + b,
                            BinaryOp::Subtract => a - b,
                            BinaryOp::Multiply => a * b,
                            BinaryOp::Divide => a / b,
                            BinaryOp::Remainder => a % b,
                            _ => unreachable!(),
                        };
                        if value.is_nan() {
                            return Err("Invalid arithmetic result".into());
                        }
                        Ok(Value::Number(value))
                    }
                    _ => Err("Arithmetic operators require numeric values".into()),
                },
            }
        }
    }
}

fn values_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::Boolean(a), Value::Boolean(b)) => a == b,
        (Value::Null, Value::Null) => true,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| values_equal(x, y)),
        _ => false,
    }
}

fn array_index(value: &Value, _length: usize, label: &str) -> Result<usize, String> {
    match value {
        Value::Number(number) if number.is_finite() && number.fract() == 0.0 && *number >= 0.0 && *number <= usize::MAX as f64 => Ok(*number as usize),
        Value::Number(_) => Err(format!("{label} must be a non-negative whole number")),
        _ => Err(format!("{label} must be a number")),
    }
}

fn array_position(value: &Value, length: usize, label: &str) -> Result<usize, String> {
    match value {
        Value::Number(number) if number.is_finite() && number.fract() == 0.0 && *number >= isize::MIN as f64 && *number <= isize::MAX as f64 => {
            let index = *number as isize;
            if index < 0 { Ok((length as isize + index).max(0) as usize) }
            else { Ok((index as usize).min(length)) }
        }
        Value::Number(_) => Err(format!("{label} must be a whole number within the supported index range")),
        _ => Err(format!("{label} must be a number")),
    }
}

fn format_value(value: &Value) -> String {
    match value {
        Value::Number(number) => number.to_string(),
        Value::Boolean(boolean) => boolean.to_string(),
        Value::Null => "null".into(),
        Value::String(string) => string.clone(),
        Value::Array(values) => format!("[{}]", values.iter().map(format_value).collect::<Vec<_>>().join(", ")),
        Value::RuntimeString(_) => "<runtime string>".into(),
        Value::RuntimeArray(_) => "<runtime array>".into(),
        Value::RuntimeBoolean(_) => "<runtime boolean>".into(),
        Value::RuntimeNumber(_) => "<runtime number>".into(),
        Value::ProcessHandle(_) => "<process handle>".into(),
        Value::NetworkHandle(_) => "<network handle>".into(),
    }
}

enum ExecutionFlow {
    Continue,
    Exit(i32),
    ExitApp(i32),
    RuntimeExit,
    FunctionExit,
    Break,
    ContinueLoop,
}

fn expression_references_variable(expression: &parser::Expression, target: &str) -> bool {
    match expression {
        parser::Expression::Variable(name) => name == target,
        parser::Expression::Array(items) => items.iter().any(|item| expression_references_variable(item, target)),
        parser::Expression::Index(array, index) => expression_references_variable(array, target)
            || expression_references_variable(index, target),
        parser::Expression::FileRead(path) => expression_references_variable(path, target),
        parser::Expression::Call { arguments, .. } => arguments.iter().any(|item| expression_references_variable(item, target)),
        parser::Expression::MethodCall { receiver, arguments, .. } =>
            expression_references_variable(receiver, target)
                || arguments.iter().any(|item| expression_references_variable(item, target)),
        parser::Expression::Property { receiver, .. } => expression_references_variable(receiver, target),
        parser::Expression::UnaryMinus(value) => expression_references_variable(value, target),
        parser::Expression::Binary { left, right, .. } =>
            expression_references_variable(left, target) || expression_references_variable(right, target),
        parser::Expression::Number(_) | parser::Expression::Boolean(_) |
        parser::Expression::Null | parser::Expression::String(_) => false,
    }
}

// A variable first assigned in the loop body does not need a value loaded
// before the loop. Only skip the pre-loop initialization when the first
// possible use is a plain assignment that does not read the old value.
fn loop_initializes_before_read(target: &str, statements: &[parser::Statement]) -> bool {
    for statement in statements {
        match statement {
            parser::Statement::Assign { name, value, .. } |
            parser::Statement::PrivateAssign { name, value } if name == target =>
                return !expression_references_variable(value, target),
            parser::Statement::Increment { name, .. } |
            parser::Statement::CompoundAssign { name, .. } if name == target => return false,
            parser::Statement::If { condition, then_branch, else_branch } => {
                if expression_references_variable(condition, target) { return false; }
                return loop_initializes_before_read(target, then_branch)
                    && loop_initializes_before_read(target, else_branch);
            }
            parser::Statement::While { condition, body } => {
                if expression_references_variable(condition, target) { return false; }
                if body.iter().any(|item| match item {
                    parser::Statement::Print(value) | parser::Statement::Expression(value) |
                    parser::Statement::Return(value) | parser::Statement::Exit(value) |
                    parser::Statement::ExitApp(value) => expression_references_variable(value, target),
                    _ => false,
                }) { return false; }
            }
            parser::Statement::Print(value) | parser::Statement::Expression(value) |
            parser::Statement::Return(value) | parser::Statement::Exit(value) |
            parser::Statement::ExitApp(value) => {
                if expression_references_variable(value, target) { return false; }
            }
            parser::Statement::FileWrite { path, contents, .. } => {
                if expression_references_variable(path, target) || expression_references_variable(contents, target) { return false; }
            }
            parser::Statement::FileCreate(path) | parser::Statement::FileDelete(path) => {
                if expression_references_variable(path, target) { return false; }
            }
            parser::Statement::FileRename { source, destination } => {
                if expression_references_variable(source, target) || expression_references_variable(destination, target) { return false; }
            }
            parser::Statement::Assign { value, .. } | parser::Statement::PrivateAssign { value, .. } => {
                if expression_references_variable(value, target) { return false; }
            }
            parser::Statement::Function { .. } | parser::Statement::FunctionAlias { .. } |
            parser::Statement::Break | parser::Statement::Continue |
            parser::Statement::Increment { .. } | parser::Statement::CompoundAssign { .. } => {}
        }
    }
    false
}

fn collect_loop_mutations(statements: &[parser::Statement], names: &mut HashSet<String>) {
    for statement in statements {
        match statement {
            parser::Statement::Assign { name, .. }
            | parser::Statement::Increment { name, .. }
            | parser::Statement::CompoundAssign { name, .. } => { names.insert(name.clone()); }
            // A private declaration inside the loop body is created when that body
            // executes; it is not a pre-existing loop-carried variable.
            parser::Statement::PrivateAssign { .. } => {}
            parser::Statement::If { then_branch, else_branch, .. } => {
                collect_loop_mutations(then_branch, names);
                collect_loop_mutations(else_branch, names);
            }
            parser::Statement::While { body, .. } => collect_loop_mutations(body, names),
            _ => {}
        }
    }
}

fn collect_loop_private_declarations(statements: &[parser::Statement], names: &mut HashSet<String>) {
    for statement in statements {
        match statement {
            parser::Statement::PrivateAssign { name, .. } => { names.insert(name.clone()); }
            parser::Statement::If { then_branch, else_branch, .. } => {
                collect_loop_private_declarations(then_branch, names);
                collect_loop_private_declarations(else_branch, names);
            }
            parser::Statement::While { body, .. } => collect_loop_private_declarations(body, names),
            _ => {}
        }
    }
}

fn store_runtime_value(
    value: Value,
    name: &str,
    file_actions: &mut Vec<CompiledAction>,
    global: bool,
) -> Result<Value, String> {
    match value {
        Value::String(value) => {
            file_actions.push(CompiledAction::LoadRuntimeString {
                name: name.to_owned(),
                source: RuntimeStringSource::Literal(value),
                global,
            });
            Ok(Value::RuntimeString(RuntimeStringSource::Variable(name.to_owned())))
        }
        Value::RuntimeString(source) => {
            file_actions.push(CompiledAction::LoadRuntimeString { name: name.to_owned(), source, global });
            Ok(Value::RuntimeString(RuntimeStringSource::Variable(name.to_owned())))
        }
        Value::Number(value) => {
            file_actions.push(CompiledAction::LoadRuntimeNumber {
                name: name.to_owned(),
                source: RuntimeNumberSource::Constant(value),
                global,
            });
            Ok(Value::RuntimeNumber(RuntimeNumberSource::Variable(name.to_owned())))
        }
        Value::RuntimeNumber(source) => {
            file_actions.push(CompiledAction::LoadRuntimeNumber { name: name.to_owned(), source, global });
            Ok(Value::RuntimeNumber(RuntimeNumberSource::Variable(name.to_owned())))
        }
        Value::Boolean(value) => {
            file_actions.push(CompiledAction::LoadRuntimeBoolean {
                name: name.to_owned(),
                source: RuntimeBooleanSource::Constant(value),
                global,
            });
            Ok(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(name.to_owned())))
        }
        Value::RuntimeBoolean(source) => {
            file_actions.push(CompiledAction::LoadRuntimeBoolean { name: name.to_owned(), source, global });
            Ok(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(name.to_owned())))
        }
        Value::Array(values) => {
            let encoded = value_to_runtime_array_encoding(&Value::Array(values))?;
            file_actions.push(CompiledAction::LoadRuntimeString {
                name: name.to_owned(),
                source: RuntimeStringSource::Literal(encoded),
                global,
            });
            Ok(Value::RuntimeArray(RuntimeStringSource::Variable(name.to_owned())))
        }
        Value::RuntimeArray(source) => {
            file_actions.push(CompiledAction::LoadRuntimeString { name: name.to_owned(), source, global });
            Ok(Value::RuntimeArray(RuntimeStringSource::Variable(name.to_owned())))
        }
        Value::Null if global => {
            file_actions.push(CompiledAction::LoadRuntimeString {
                name: name.to_owned(),
                source: RuntimeStringSource::Literal("null".into()),
                global: true,
            });
            Ok(Value::RuntimeString(RuntimeStringSource::Variable(name.to_owned())))
        }
        Value::Null => Ok(Value::Null),
        Value::ProcessHandle(_) | Value::NetworkHandle(_) => {
            Err("This value type cannot yet be returned from a runtime-dependent branch".into())
        }
    }
}

fn execute_statements(
    statements: &[parser::Statement],
    variables: &mut HashMap<String, Value>,
    constants: &mut HashSet<String>,
    functions: &HashMap<String, UserFunction>,
    file_actions: &mut Vec<CompiledAction>,
    in_function: bool,
    return_value: &mut Option<Value>,
) -> Result<ExecutionFlow, String> {
    for statement in statements {
        match statement {
            parser::Statement::Function { .. } | parser::Statement::FunctionAlias { .. } => {}
            parser::Statement::PrivateAssign { name, value } => {
                let key = if in_function { format!("\0private:{name}") } else { format!("\0fileprivate:{name}") };
                if constants.contains(&key) {
                    return Err(format!("Cannot reassign private constant '{name}'"));
                }
                let mut value = evaluate(value, variables, constants, functions, file_actions, in_function, return_value)?;
                if matches!(
                    &value,
                    Value::String(_) | Value::RuntimeString(_)
                        | Value::Number(_) | Value::RuntimeNumber(_)
                        | Value::Boolean(_) | Value::RuntimeBoolean(_)
                        | Value::RuntimeArray(_)
                ) {
                    value = store_runtime_value(value, &key, file_actions, !in_function)?;
                }
                variables.insert(key, value);
            }
            parser::Statement::Return(expression) => {
                if !in_function {
                    return Err("return can only be used inside a function".into());
                }
                let value = evaluate(
                    expression,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?;
                *return_value = Some(value);
            }
            parser::Statement::Increment { name, amount } => {
                let private_key = format!("\0private:{name}");
                let file_private_key = format!("\0fileprivate:{name}");
                let target = if variables.contains_key(&private_key) { &private_key } else if variables.contains_key(&file_private_key) { &file_private_key } else { name };
                if constants.contains(target) {
                    return Err(format!("Cannot modify constant '{name}'"));
                }
                let current = variables
                    .get(target)
                    .cloned()
                    .ok_or_else(|| format!("Undefined variable '{name}'"))?;
                match current {
                    Value::Number(value) => {
                        variables.insert(target.clone(), Value::Number(value + amount));
                    }
                    Value::RuntimeNumber(source) => {
                        file_actions.push(CompiledAction::LoadRuntimeNumber {
                            name: target.clone(),
                            source: RuntimeNumberSource::Binary {
                                left: RuntimeNumberOperand::Runtime(Box::new(source)),
                                operator: parser::BinaryOp::Add,
                                right: RuntimeNumberOperand::Static(*amount),
                            },
                            global: !in_function,
                        });
                        variables.insert(target.clone(), Value::RuntimeNumber(RuntimeNumberSource::Variable(target.clone())));
                    }
                    _ => return Err(format!("Increment/decrement requires numeric variable '{name}'")),
                }
            }
            parser::Statement::CompoundAssign { name, op, value } => {
                let private_key = format!("\0private:{name}");
                let file_private_key = format!("\0fileprivate:{name}");
                let target = if variables.contains_key(&private_key) { &private_key } else if variables.contains_key(&file_private_key) { &file_private_key } else { name };
                if constants.contains(target) { return Err(format!("Cannot modify constant '{name}'")); }
                let left = variables.get(target).cloned().ok_or_else(|| format!("Undefined variable '{name}'"))?;
                let right = evaluate(value, variables, constants, functions, file_actions, in_function, return_value)?;
                let to_operand = |value: Value| -> Result<RuntimeNumberOperand, String> {
                    match value {
                        Value::Number(value) => Ok(RuntimeNumberOperand::Static(value)),
                        Value::RuntimeNumber(source) => Ok(RuntimeNumberOperand::Runtime(Box::new(source))),
                        _ => Err("Compound arithmetic requires numeric values".into()),
                    }
                };
                match left {
                    Value::Number(left) => match right {
                        Value::Number(right) => {
                            let expression = parser::Expression::Binary {
                                left: Box::new(parser::Expression::Number(left)), op: *op,
                                right: Box::new(parser::Expression::Number(right)),
                            };
                            let updated = evaluate(&expression, variables, constants, functions, file_actions, in_function, return_value)?;
                            variables.insert(target.clone(), updated);
                        }
                        _ => return Err("Compound arithmetic requires numeric values".into()),
                    },
                    Value::RuntimeNumber(left) => {
                        let right = to_operand(right)?;
                        file_actions.push(CompiledAction::LoadRuntimeNumber {
                            name: target.clone(),
                            source: RuntimeNumberSource::Binary {
                                left: RuntimeNumberOperand::Runtime(Box::new(left)),
                                operator: *op,
                                right,
                            },
                            global: !in_function,
                        });
                        variables.insert(target.clone(), Value::RuntimeNumber(RuntimeNumberSource::Variable(target.clone())));
                    }
                    _ => return Err(format!("Compound arithmetic requires numeric variable '{name}'")),
                }
            }
            parser::Statement::Assign {
                name,
                value,
                constant,
            } => {
                let private_key = format!("\0private:{name}");
                let file_private_key = format!("\0fileprivate:{name}");
                let target = if variables.contains_key(&private_key) { &private_key } else if variables.contains_key(&file_private_key) { &file_private_key } else { name };
                if constants.contains(target) {
                    return Err(format!("Cannot reassign constant '{name}'"));
                }
                if functions.contains_key(name) {
                    return Err(format!("Variable '{name}' conflicts with a function"));
                }
                let mut value = if let parser::Expression::Call {
                    name: function,
                    arguments,
                } = value
                {
                    if function == "net.udp.open" {
                        if arguments.len() != 1 {
                            return Err("net.udp.open expects exactly one local port".into());
                        }
                        match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= 65535.0 => {
                                file_actions.push(CompiledAction::UdpOpen { variable: name.clone(), port: value as u32 });
                            }
                            Value::Number(_) => return Err("net.udp.open port must be a whole number from 0 to 65535".into()),
                            Value::RuntimeNumber(port) => file_actions.push(CompiledAction::UdpOpenRuntime { variable: name.clone(), port }),
                            _ => return Err("net.udp.open port must be a number".into()),
                        }
                        Value::NetworkHandle(name.clone())
                    } else if function == "net.tcp.connect" {
                        if arguments.len() != 2 {
                            return Err("net.tcp.connect expects a host and port".into());
                        }
                        let host = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(host) if !host.is_empty() => RuntimeStringSource::Literal(host),
                            Value::String(_) => return Err("net.tcp.connect host cannot be empty".into()),
                            Value::RuntimeString(host) => host,
                            _ => return Err("net.tcp.connect host must be a string".into()),
                        };
                        let port = match evaluate(&arguments[1], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= 65535.0 => Some(value as u32),
                            Value::Number(_) => return Err("net.tcp.connect port must be a whole number from 1 to 65535".into()),
                            Value::RuntimeNumber(port) => {
                                file_actions.push(CompiledAction::TcpConnectRuntime { variable: name.clone(), host: host.clone(), port });
                                None
                            }
                            _ => return Err("net.tcp.connect port must be a number".into()),
                        };
                        if let Some(port) = port {
                            match host {
                                RuntimeStringSource::Literal(host) => file_actions.push(CompiledAction::TcpConnect { variable: name.clone(), host, port }),
                                host => file_actions.push(CompiledAction::TcpConnectRuntime { variable: name.clone(), host, port: RuntimeNumberSource::Constant(port as f64) }),
                            }
                        }
                        Value::NetworkHandle(name.clone())
                    } else if function == "process.wait" {
                        if arguments.len() != 1 {
                            return Err("process.wait expects exactly one process handle".into());
                        }
                        let process_variable = match evaluate(
                            &arguments[0], variables, constants, functions, file_actions,
                            in_function, return_value,
                        )? {
                            Value::ProcessHandle(variable) => variable,
                            _ => return Err("process.wait expects a handle returned by process.start".into()),
                        };
                        file_actions.push(CompiledAction::ProcessWait {
                            variable: process_variable,
                            result: Some(name.clone()),
                        });
                        Value::RuntimeNumber(RuntimeNumberSource::Variable(name.clone()))
                    } else if function == "process.start" {
                        if arguments.is_empty() {
                            return Err("process.start expects an executable path".into());
                        }
                        let path = evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)?;
                        let mut process_arguments = Vec::with_capacity(arguments.len().saturating_sub(1));
                        for argument in arguments.iter().skip(1) {
                            process_arguments.push(match evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)? {
                                Value::String(value) => StringOperand::Static(value),
                                Value::RuntimeString(source) => StringOperand::Runtime(source),
                                _ => return Err("process.start arguments must be strings".into()),
                            });
                        }
                        match path {
                            Value::String(path) if !path.is_empty() => file_actions.push(CompiledAction::ProcessStart {
                                variable: name.clone(), path, arguments: process_arguments,
                            }),
                            Value::String(_) => return Err("process.start executable path cannot be empty".into()),
                            Value::RuntimeString(source) => file_actions.push(CompiledAction::ProcessStartRuntime {
                                variable: name.clone(), source, arguments: process_arguments,
                            }),
                            _ => return Err("process.start executable path must be a string".into()),
                        }
                        Value::ProcessHandle(name.clone())
                    } else {
                        evaluate(
                            value,
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )?
                    }
                } else {
                    evaluate(
                        value,
                        variables,
                        constants,
                        functions,
                        file_actions,
                        in_function,
                        return_value,
                    )?
                };
                if matches!(
                    &value,
                    Value::String(_) | Value::RuntimeString(_)
                        | Value::Number(_) | Value::RuntimeNumber(_)
                        | Value::Boolean(_) | Value::RuntimeBoolean(_)
                        | Value::RuntimeArray(_)
                ) {
                    value = store_runtime_value(value, target, file_actions, !in_function)?;
                }
                variables.insert(target.clone(), value);
                if *constant {
                    constants.insert(target.clone());
                    if !in_function {
                        file_actions.push(CompiledAction::GlobalConstant { name: name.clone() });
                    }
                }
            }
            parser::Statement::Expression(expression) => {
                match expression {
                    parser::Expression::Call { name, arguments } if name == "error" => {
                        if arguments.len() != 1 { return Err("error expects exactly one message".into()); }
                        let message = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(value) => StringOperand::Static(value),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err("error message must be a string".into()),
                        };
                        file_actions.push(CompiledAction::RaiseError { message });
                    }
                    parser::Expression::Call { name: _, arguments: _ } if matches!(expression, parser::Expression::Call { name, .. } if name == "cursor.hide" || name == "cursor.show") => {
                        let visible = matches!(expression, parser::Expression::Call { name, .. } if name == "cursor.show");
                        file_actions.push(CompiledAction::StreamWrite {
                            stream: StreamKind::Stdout,
                            contents: StringOperand::Static(if visible { "\x1b[?25h".into() } else { "\x1b[?25l".into() }),
                        });
                    }
                    parser::Expression::Call { name, arguments } if name == "net.udp.send" => {
                        if arguments.len() != 4 {
                            return Err("net.udp.send expects a socket handle, string, host, and destination port".into());
                        }
                        let variable = match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::NetworkHandle(variable) => variable,
                            _ => {
                                return Err(
                                    "net.udp.send expects a handle returned by net.udp.open".into(),
                                );
                            }
                        };
                        let contents = match evaluate(
                            &arguments[1],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(value) => StringOperand::Static(value),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err("net.udp.send data must be a string".into()),
                        };
                        let host = match evaluate(&arguments[2], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(host) if !host.is_empty() => RuntimeStringSource::Literal(host),
                            Value::String(_) => return Err("net.udp.send host cannot be empty".into()),
                            Value::RuntimeString(host) => host,
                            _ => return Err("net.udp.send host must be a string".into()),
                        };
                        let port = match evaluate(&arguments[3], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= 65535.0 => RuntimeNumberSource::Constant(value),
                            Value::Number(_) => return Err("net.udp.send destination port must be a whole number from 1 to 65535".into()),
                            Value::RuntimeNumber(port) => port,
                            _ => return Err("net.udp.send destination port must be a number".into()),
                        };
                        match (host, port) {
                            (RuntimeStringSource::Literal(host), RuntimeNumberSource::Constant(port)) => {
                                file_actions.push(CompiledAction::UdpSend { variable, contents, host, port: port as u32 });
                            }
                            (host, port) => file_actions.push(CompiledAction::UdpSendRuntime { variable, contents, host, port }),
                        }
                    }
                    parser::Expression::Call { name, arguments }
                        if name == "net.send" || name == "net.close" =>
                    {
                        if (name == "net.send" && arguments.len() != 2)
                            || (name == "net.close" && arguments.len() != 1)
                        {
                            return Err(if name == "net.send" {
                                "net.send expects a connection handle and string"
                            } else {
                                "net.close expects exactly one connection handle"
                            }
                            .into());
                        }
                        let variable = match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::NetworkHandle(variable) => variable,
                            _ => {
                                return Err(format!(
                                    "{name} expects a handle returned by net.tcp.connect"
                                ));
                            }
                        };
                        if name == "net.close" {
                            file_actions.push(CompiledAction::TcpClose { variable });
} else {
                            let contents = match evaluate(
                                &arguments[1],
                                variables,
                                constants,
                                functions,
                                file_actions,
                                in_function,
                                return_value,
                            )? {
                                Value::String(value) => StringOperand::Static(value),
                                Value::RuntimeString(source) => StringOperand::Runtime(source),
                                _ => return Err("net.send data must be a string".into()),
                            };
                            file_actions.push(CompiledAction::TcpSend { variable, contents });
                        }
                    }
                    parser::Expression::Call { name, arguments }
                        if name == "stdout.write" || name == "stderr.write" =>
                    {
                        if arguments.len() != 1 {
                            return Err(format!("{name} expects exactly one string argument"));
                        }
                        let contents = match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(value) => StringOperand::Static(value),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err(format!("{name} argument must be a string")),
                        };
                        let stream = if name == "stdout.write" {
                            StreamKind::Stdout
                        } else {
                            StreamKind::Stderr
                        };
                        file_actions.push(CompiledAction::StreamWrite { stream, contents });
                    }
                    parser::Expression::Call { name, arguments }
                        if name == "process.wait" || name == "process.kill" =>
                    {
                        if arguments.len() != 1 {
                            return Err(format!("{name} expects exactly one process handle"));
                        }
                        let variable = match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::ProcessHandle(variable) => variable,
                            _ => {
                                return Err(format!(
                                    "{name} expects a handle returned by process.start"
                                ));
                            }
                        };
                        if name == "process.wait" {
                            file_actions.push(CompiledAction::ProcessWait { variable, result: None });
                        } else {
                            file_actions.push(CompiledAction::ProcessKill { variable });
                        }
                    }
                    parser::Expression::Call { name, arguments } if name == "env.set" => {
                        if arguments.len() != 2 {
                            return Err("env.set expects exactly two arguments".into());
                        }
                        let name = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(value) if !value.is_empty() => StringOperand::Static(value),
                            Value::String(_) => return Err("env.set variable name cannot be empty".into()),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err("env.set variable name must be a string".into()),
                        };
                        let value = match evaluate(&arguments[1], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(value) => StringOperand::Static(value),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err("env.set value must be a string".into()),
                        };
                        match (&name, &value) {
                            (StringOperand::Static(name), _) if name.is_empty() => return Err("env.set variable name cannot be empty".into()),
                            (StringOperand::Static(_), StringOperand::Static(_)) => {
                                let (StringOperand::Static(name), StringOperand::Static(value)) = (name, value) else { unreachable!() };
                                file_actions.push(CompiledAction::EnvironmentSet { name, value });
                            }
                            _ => file_actions.push(CompiledAction::EnvironmentSetRuntime { name, value }),
                        }
                    }
                    parser::Expression::Call { name, arguments } if name == "env.remove" => {
                        if arguments.len() != 1 {
                            return Err("env.remove expects exactly one argument".into());
                        }
                        let name = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::String(value) if !value.is_empty() => StringOperand::Static(value),
                            Value::String(_) => return Err("env.remove variable name cannot be empty".into()),
                            Value::RuntimeString(source) => StringOperand::Runtime(source),
                            _ => return Err("env.remove variable name must be a string".into()),
                        };
                        match name {
                            StringOperand::Static(name) => file_actions.push(CompiledAction::EnvironmentRemove { name }),
                            name => file_actions.push(CompiledAction::EnvironmentRemoveRuntime { name }),
                        }
                    }
                    parser::Expression::Call { name, arguments } if name == "time.sleep" => {
                        if arguments.len() != 1 {
                            return Err("time.sleep expects exactly one argument".into());
                        }
                        match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                            Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= u32::MAX as f64 => {
                                file_actions.push(CompiledAction::Sleep { milliseconds: value as u32 });
                            }
                            Value::Number(_) => return Err("time.sleep duration must be a non-negative whole number within the 32-bit range".into()),
                            Value::RuntimeNumber(milliseconds) => file_actions.push(CompiledAction::SleepRuntime { milliseconds }),
                            _ => return Err("time.sleep duration must be a number".into()),
                        }
                    }
                    parser::Expression::Call { name, .. } if functions.contains_key(name) => {
                        let value = evaluate(
                            expression,
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )?;
                        let temporary = format!(
                            "\0discarded_function_result:{}",
                            RUNTIME_FUNCTION_FRAME_ID.fetch_add(1, Ordering::Relaxed)
                        );
                        match value {
                            Value::RuntimeNumber(source) => file_actions.push(CompiledAction::LoadRuntimeNumber {
                                name: temporary,
                                source,
                                global: false,
                            }),
                            Value::RuntimeBoolean(source) => file_actions.push(CompiledAction::LoadRuntimeBoolean {
                                name: temporary,
                                source,
                                global: false,
                            }),
                            Value::RuntimeString(source) | Value::RuntimeArray(source) => file_actions.push(CompiledAction::LoadRuntimeString {
                                name: temporary,
                                source,
                                global: false,
                            }),
                            Value::Null => {}
                            _ => return Err(format!("Runtime function '{name}' returned a value that cannot be discarded")),
                        }
                    }
                    parser::Expression::Call { name: _, .. } => {
                        let value = evaluate(expression, variables, constants, functions, file_actions, in_function, return_value)?;
                        if let Value::RuntimeString(source) = value {
                            file_actions.push(CompiledAction::PrintRuntimeString { source });
                        }
                    }
                    _ => {
                        return Err(
                            "Only runtime function calls can be used as standalone statements"
                                .into(),
                        );
                    }
                }
            }
            parser::Statement::Print(expression) => {
                let value = evaluate(
                    expression,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?;
                match value {
                    Value::RuntimeString(source) | Value::RuntimeArray(source) => {
                        file_actions.push(CompiledAction::PrintRuntimeString { source })
                    }
                    Value::RuntimeBoolean(source) => file_actions.push(CompiledAction::PrintRuntimeBoolean { source }),
                    Value::RuntimeNumber(source) => file_actions.push(CompiledAction::PrintRuntimeNumber { source }),
                    Value::String(contents) => {
                        file_actions.push(CompiledAction::Print { contents })
                    }
                    Value::Number(value) => file_actions.push(CompiledAction::Print {
                        contents: value.to_string(),
                    }),
                    Value::Boolean(value) => file_actions.push(CompiledAction::Print {
                        contents: value.to_string(),
                    }),
                    Value::Null => file_actions.push(CompiledAction::Print {
                        contents: "null".into(),
                    }),
                    Value::Array(values) => file_actions.push(CompiledAction::Print {
                        contents: format_value(&Value::Array(values)),
                    }),
                    Value::ProcessHandle(_) => {
                        return Err("Process handles cannot be printed".into());
                    }
                    Value::NetworkHandle(_) => {
                        return Err("Network handles cannot be printed".into());
                    }
                }
            }
            parser::Statement::FileWrite {
                path,
                contents,
                mode,
            } => {
                let path = match evaluate(
                    path,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(value) => StringOperand::Static(value),
                    Value::RuntimeString(source) => StringOperand::Runtime(source),
                    _ => return Err("file.write path must be a string".into()),
                };
                match evaluate(
                    contents,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(contents) => match path {
                        StringOperand::Static(path) => file_actions.push(CompiledAction::Write {
                            path,
                            contents,
                            mode: *mode,
                        }),
                        path => file_actions.push(CompiledAction::WriteRuntimeString {
                            path,
                            source: RuntimeStringSource::Literal(contents),
                            mode: *mode,
                        }),
                    },
                    Value::RuntimeString(source) => {
                        file_actions.push(CompiledAction::WriteRuntimeString {
                            path,
                            source,
                            mode: *mode,
                        })
                    }
                    Value::Number(value) => file_actions.push(CompiledAction::WriteRuntimeString {
                        path,
                        source: RuntimeStringSource::NumberToString(Box::new(RuntimeNumberSource::Constant(value))),
                        mode: *mode,
                    }),
                    Value::RuntimeNumber(source) => file_actions.push(CompiledAction::WriteRuntimeString {
                        path,
                        source: RuntimeStringSource::NumberToString(Box::new(source)),
                        mode: *mode,
                    }),
                    Value::Boolean(value) => file_actions.push(CompiledAction::WriteRuntimeString {
                        path,
                        source: RuntimeStringSource::Literal(value.to_string()),
                        mode: *mode,
                    }),
                    Value::RuntimeBoolean(source) => {
                        let contents = runtime_boolean_string_operand(source)?;
                        let source = match contents {
                            StringOperand::Static(value) => RuntimeStringSource::Literal(value),
                            StringOperand::Runtime(source) => source,
                        };
                        file_actions.push(CompiledAction::WriteRuntimeString {
                            path,
                            source,
                            mode: *mode,
                        });
                    }
                    Value::Null => file_actions.push(CompiledAction::WriteRuntimeString {
                        path,
                        source: RuntimeStringSource::Literal("null".into()),
                        mode: *mode,
                    }),
                    _ => return Err("file.write contents must be a string or printable primitive".into()),
                }
            }
            parser::Statement::FileCreate(path) => {
                match evaluate(
                    path, variables, constants, functions, file_actions, in_function, return_value,
                )? {
                    Value::String(path) => file_actions.push(CompiledAction::Create { path }),
                    Value::RuntimeString(path) => file_actions.push(CompiledAction::CreateRuntime { path }),
                    _ => return Err("file.create path must be a string".into()),
                }
            }
            parser::Statement::FileDelete(path) => {
                match evaluate(
                    path, variables, constants, functions, file_actions, in_function, return_value,
                )? {
                    Value::String(path) => file_actions.push(CompiledAction::Delete { path }),
                    Value::RuntimeString(path) => file_actions.push(CompiledAction::DeleteRuntime { path }),
                    _ => return Err("file.delete path must be a string".into()),
                }
            }
            parser::Statement::FileRename {
                source,
                destination,
            } => {
                let source = match evaluate(
                    source,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(value) => RuntimeStringSource::Literal(value),
                    Value::RuntimeString(source) => source,
                    _ => return Err("file.rename source path must be a string".into()),
                };
                let destination = match evaluate(
                    destination,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(value) => RuntimeStringSource::Literal(value),
                    Value::RuntimeString(destination) => destination,
                    _ => return Err("file.rename destination path must be a string".into()),
                };
                let is_static = matches!((&source, &destination), (RuntimeStringSource::Literal(_), RuntimeStringSource::Literal(_)));
                if is_static {
                    let source = match source { RuntimeStringSource::Literal(value) => value, _ => unreachable!() };
                    let destination = match destination { RuntimeStringSource::Literal(value) => value, _ => unreachable!() };
                    file_actions.push(CompiledAction::Rename { source, destination });
                } else {
                    file_actions.push(CompiledAction::RenameRuntime { source, destination });
                }
            }
            parser::Statement::Break => {
                let id = ACTIVE_LOOP_IDS.with(|ids| ids.borrow().last().copied())
                    .ok_or_else(|| "break can only be used inside a loop".to_string())?;
                file_actions.push(CompiledAction::LoopBreak { id });
            }
            parser::Statement::Continue => {
                let id = ACTIVE_LOOP_IDS.with(|ids| ids.borrow().last().copied())
                    .ok_or_else(|| "continue can only be used inside a loop".to_string())?;
                file_actions.push(CompiledAction::LoopContinue { id });
            }
            parser::Statement::While { condition, body } => {
                let mut mutated = HashSet::new();
                collect_loop_mutations(body, &mut mutated);
                let mut declared_private = HashSet::new();
                collect_loop_private_declarations(body, &mut declared_private);
                mutated.retain(|name| !declared_private.contains(name));
                for name in mutated {
                    let private_key = format!("\0private:{name}");
                    let file_private_key = format!("\0fileprivate:{name}");
                    let target = if variables.contains_key(&private_key) { private_key } else if variables.contains_key(&file_private_key) { file_private_key } else { name.clone() };
                    let current = match variables.get(&target).cloned() {
                        Some(value) => value,
                        None if loop_initializes_before_read(&name, body) => continue,
                        None => return Err(format!("Loop variable '{name}' must be initialized before the loop")),
                    };
                    match current {
                        Value::Number(value) => {
                            file_actions.push(CompiledAction::LoadRuntimeNumber { name: target.clone(), source: RuntimeNumberSource::Constant(value), global: !in_function });
                            variables.insert(target.clone(), Value::RuntimeNumber(RuntimeNumberSource::Variable(target)));
                        }
                        Value::String(value) => {
                            file_actions.push(CompiledAction::LoadRuntimeString { name: target.clone(), source: RuntimeStringSource::Literal(value), global: !in_function });
                            variables.insert(target.clone(), Value::RuntimeString(RuntimeStringSource::Variable(target)));
                        }
                        Value::Boolean(value) => {
                            file_actions.push(CompiledAction::LoadRuntimeBoolean { name: target.clone(), source: RuntimeBooleanSource::Constant(value), global: !in_function });
                            variables.insert(target.clone(), Value::RuntimeBoolean(RuntimeBooleanSource::Variable(target)));
                        }
                        Value::RuntimeNumber(_) | Value::RuntimeString(_) | Value::RuntimeBoolean(_) | Value::RuntimeArray(_) => {}
                        _ => return Err(format!("Loop variable '{name}' has an unsupported type")),
                    }
                }
                let condition = match evaluate(condition, variables, constants, functions, file_actions, in_function, return_value)? {
                    Value::Boolean(value) => RuntimeBooleanSource::Constant(value),
                    Value::RuntimeBoolean(source) => source,
                    _ => return Err("A while condition must evaluate to true or false".into()),
                };
                let id = file_actions.len();
                file_actions.push(CompiledAction::LoopBegin { id, condition });
                ACTIVE_LOOP_IDS.with(|ids| ids.borrow_mut().push(id));
                let flow = execute_statements(body, variables, constants, functions, file_actions, in_function, return_value);
                ACTIVE_LOOP_IDS.with(|ids| { ids.borrow_mut().pop(); });
                file_actions.push(CompiledAction::LoopEnd { id });
                match flow? {
                    ExecutionFlow::Continue | ExecutionFlow::RuntimeExit => {}
                    flow @ (ExecutionFlow::Exit(_) | ExecutionFlow::ExitApp(_) | ExecutionFlow::FunctionExit) => return Ok(flow),
                    ExecutionFlow::Break | ExecutionFlow::ContinueLoop => return Err("Internal loop control flow was not lowered".into()),
                }
            }
            parser::Statement::ExitApp(expression) => {
                let value = evaluate(expression, variables, constants, functions, file_actions, in_function, return_value)?;
                let runtime_context = in_function
                    || RUNTIME_BRANCH_DEPTH.with(|depth| depth.get() > 1)
                    || ACTIVE_LOOP_IDS.with(|ids| !ids.borrow().is_empty());
                let code = match value {
                    Value::Number(code) if code.fract() == 0.0 && code >= i32::MIN as f64 && code <= i32::MAX as f64 => RuntimeNumberSource::Constant(code),
                    Value::RuntimeNumber(code) => code,
                    Value::Number(_) => return Err("Exit code must be a whole number within the 32-bit range".into()),
                    _ => return Err("Exit code must be a number".into()),
                };
                if runtime_context || !matches!(code, RuntimeNumberSource::Constant(_)) {
                    file_actions.push(CompiledAction::ExitRuntime { code });
                    return Ok(ExecutionFlow::RuntimeExit);
                }
                let RuntimeNumberSource::Constant(code) = code else { unreachable!() };
                return Ok(ExecutionFlow::Exit(code as i32));
            }
            parser::Statement::Exit(expression) => {
                if in_function {
                    return Ok(ExecutionFlow::FunctionExit);
                }
                let value = evaluate(expression, variables, constants, functions, file_actions, in_function, return_value)?;
                let runtime_context = RUNTIME_BRANCH_DEPTH.with(|depth| depth.get() > 1)
                    || ACTIVE_LOOP_IDS.with(|ids| !ids.borrow().is_empty());
                let code = match value {
                    Value::Number(code) if code.fract() == 0.0 && code >= i32::MIN as f64 && code <= i32::MAX as f64 => RuntimeNumberSource::Constant(code),
                    Value::RuntimeNumber(code) => code,
                    Value::Number(_) => return Err("Exit code must be a whole number within the 32-bit range".into()),
                    _ => return Err("Exit code must be a number".into()),
                };
                if runtime_context || !matches!(code, RuntimeNumberSource::Constant(_)) {
                    file_actions.push(CompiledAction::ExitRuntime { code });
                    return Ok(ExecutionFlow::RuntimeExit);
                }
                let RuntimeNumberSource::Constant(code) = code else { unreachable!() };
                return Ok(ExecutionFlow::Exit(code as i32));
            }
            parser::Statement::If {
                condition,
                then_branch,
                else_branch,
            } => match match evaluate(
                condition,
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::Boolean(value) => Value::RuntimeBoolean(RuntimeBooleanSource::Constant(value)),
                other => other,
            } {
                Value::RuntimeBoolean(condition) => {
                    let id = file_actions.len();
                    file_actions.push(CompiledAction::BranchIfFalse { id, condition });
                    let mut then_variables = variables.clone();
                    let mut then_constants = constants.clone();
                    let mut then_return = return_value.clone();
                    let then_flow = {
                        let _branch = RuntimeBranchGuard::enter();
                        execute_statements(then_branch, &mut then_variables, &mut then_constants, functions, file_actions, in_function, &mut then_return)?
                    };
                    if !matches!(then_flow, ExecutionFlow::Continue | ExecutionFlow::RuntimeExit | ExecutionFlow::FunctionExit) {
                        return Err("Application exit cannot be used inside a runtime-dependent if branch".into());
                    }
                    let return_slot = format!("\0branch_return:{id}");
                    let then_runtime_return = match then_return.clone() {
                        Some(value) => Some(store_runtime_value(value, &return_slot, file_actions, false)?),
                        None => None,
                    };
                    file_actions.push(CompiledAction::BranchElse { id });
                    let mut else_variables = variables.clone();
                    let mut else_constants = constants.clone();
                    let mut else_return = return_value.clone();
                    let else_flow = {
                        let _branch = RuntimeBranchGuard::enter();
                        execute_statements(else_branch, &mut else_variables, &mut else_constants, functions, file_actions, in_function, &mut else_return)?
                    };
                    if !matches!(else_flow, ExecutionFlow::Continue | ExecutionFlow::RuntimeExit | ExecutionFlow::FunctionExit) {
                        return Err("Application exit cannot be used inside a runtime-dependent if branch".into());
                    }
                    let else_runtime_return = match else_return.clone() {
                        Some(value) => Some(store_runtime_value(value, &return_slot, file_actions, false)?),
                        None => None,
                    };
                    if matches!(then_flow, ExecutionFlow::FunctionExit) != matches!(else_flow, ExecutionFlow::FunctionExit) {
                        return Err("A function must return or exit consistently across both runtime-dependent if branches".into());
                    }
                    if let (Some(then_value), Some(else_value)) = (then_runtime_return, else_runtime_return) {
                        if std::mem::discriminant(&then_value) != std::mem::discriminant(&else_value) {
                            return Err("Both runtime-dependent if branches must return compatible value types".into());
                        }
                        *return_value = Some(match then_value {
                            Value::RuntimeString(_) => Value::RuntimeString(RuntimeStringSource::Variable(return_slot.clone())),
                            Value::RuntimeNumber(_) => Value::RuntimeNumber(RuntimeNumberSource::Variable(return_slot.clone())),
                            Value::RuntimeBoolean(_) => Value::RuntimeBoolean(RuntimeBooleanSource::Variable(return_slot.clone())),
                            Value::Null => Value::Null,
                            _ => unreachable!(),
                        });
                    } else if matches!(then_flow, ExecutionFlow::FunctionExit) {
                        return Err("A function exit inside a runtime-dependent if branch must return a value in both branches".into());
                    }
                    // A branch that exits the application cannot reach the code after
                    // the conditional. Merge from the only continuing branch in that case;
                    // otherwise require the variable to be initialized consistently in both.
                    let single_continuing_branch = if matches!(then_flow, ExecutionFlow::RuntimeExit)
                        && !matches!(else_flow, ExecutionFlow::RuntimeExit) {
                        Some(&else_variables)
                    } else if matches!(else_flow, ExecutionFlow::RuntimeExit)
                        && !matches!(then_flow, ExecutionFlow::RuntimeExit) {
                        Some(&then_variables)
                    } else {
                        None
                    };
                    let merged_keys = if let Some(continuing) = single_continuing_branch {
                        continuing.keys().cloned().collect::<Vec<_>>()
                    } else {
                        then_variables.keys()
                            .filter(|key| else_variables.contains_key(*key))
                            .cloned()
                            .collect::<Vec<_>>()
                    };
                    for key in merged_keys {
                        let merged = if let Some(continuing) = single_continuing_branch {
                            match continuing.get(&key) {
                                Some(Value::RuntimeString(RuntimeStringSource::Variable(name))) if name == &key =>
                                    Some(Value::RuntimeString(RuntimeStringSource::Variable(key.clone()))),
                                Some(Value::RuntimeArray(RuntimeStringSource::Variable(name))) if name == &key =>
                                    Some(Value::RuntimeArray(RuntimeStringSource::Variable(key.clone()))),
                                Some(Value::RuntimeNumber(RuntimeNumberSource::Variable(name))) if name == &key =>
                                    Some(Value::RuntimeNumber(RuntimeNumberSource::Variable(key.clone()))),
                                Some(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(name))) if name == &key =>
                                    Some(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(key.clone()))),
                                _ => None,
                            }
                        } else {
                            match (then_variables.get(&key), else_variables.get(&key)) {
                                (Some(Value::RuntimeString(RuntimeStringSource::Variable(left))), Some(Value::RuntimeString(RuntimeStringSource::Variable(right))))
                                    if left == &key && right == &key => Some(Value::RuntimeString(RuntimeStringSource::Variable(key.clone()))),
                                (Some(Value::RuntimeArray(RuntimeStringSource::Variable(left))), Some(Value::RuntimeArray(RuntimeStringSource::Variable(right))))
                                    if left == &key && right == &key => Some(Value::RuntimeArray(RuntimeStringSource::Variable(key.clone()))),
                                (Some(Value::RuntimeNumber(RuntimeNumberSource::Variable(left))), Some(Value::RuntimeNumber(RuntimeNumberSource::Variable(right))))
                                    if left == &key && right == &key => Some(Value::RuntimeNumber(RuntimeNumberSource::Variable(key.clone()))),
                                (Some(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(left))), Some(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(right))))
                                    if left == &key && right == &key => Some(Value::RuntimeBoolean(RuntimeBooleanSource::Variable(key.clone()))),
                                _ => None,
                            }
                        };
                        if let Some(value) = merged { variables.insert(key, value); }
                    }
                    for key in then_constants.intersection(&else_constants) {
                        constants.insert(key.clone());
                    }
                    file_actions.push(CompiledAction::BranchEnd { id });
                }
                _ => return Err("An if condition must evaluate to true or false".into()),
            },
        }
        if let Some(code) = APPLICATION_EXIT_CODE.with(|exit_code| exit_code.get()) {
            return Ok(ExecutionFlow::Exit(code));
        }
    }
    Ok(ExecutionFlow::Continue)
}

fn interpolate(
    text: &str,
    variables: &mut HashMap<String, Value>,
    constants: &mut HashSet<String>,
    functions: &HashMap<String, UserFunction>,
    file_actions: &mut Vec<CompiledAction>,
    in_function: bool,
    return_value: &mut Option<Value>,
) -> Result<Value, String> {
    let mut output = String::new();
    let mut parts = Vec::new();
    let mut has_runtime = false;
    let mut remaining = text;
    while let Some(open) = remaining.find('(') {
        output.push_str(&remaining[..open]);
        let after_open = &remaining[open + 1..];
        let mut depth = 1usize;
        let mut close = None;
        let mut in_string = false;
        let mut escaped = false;
        for (index, ch) in after_open.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '/' {
                    escaped = true;
                    continue;
                }
if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close.ok_or("Unclosed string interpolation")?;
        let source_expression = after_open[..close].trim();
        let parsed = parser::parse(&format!("__interpolation = {source_expression};"))?;
        let expression = match parsed.statements.first() {
            Some(parser::Statement::Assign { value, .. }) => value,
            _ => return Err("Invalid string interpolation expression".into()),
        };
        let value = evaluate(
            expression,
            variables,
            constants,
            functions,
            file_actions,
            in_function,
            return_value,
        )?;
        match value {
            Value::Number(value) => output.push_str(&value.to_string()),
            Value::Boolean(value) => output.push_str(&value.to_string()),
            Value::Null => output.push_str("null"),
            Value::String(value) => output.push_str(&value),
            Value::Array(values) => output.push_str(&format_value(&Value::Array(values))),
            Value::RuntimeString(source) | Value::RuntimeArray(source) => {
                if !output.is_empty() {
                    parts.push(RuntimeStringPart::Static(std::mem::take(&mut output)));
                }
                parts.push(RuntimeStringPart::Dynamic(source));
                has_runtime = true;
            }
            Value::RuntimeNumber(source) => {
                if !output.is_empty() { parts.push(RuntimeStringPart::Static(std::mem::take(&mut output))); }
                parts.push(RuntimeStringPart::Dynamic(RuntimeStringSource::NumberToString(Box::new(source))));
                has_runtime = true;
            }
            Value::RuntimeBoolean(RuntimeBooleanSource::Comparison(comparison)) => {
                if !output.is_empty() {
                    parts.push(RuntimeStringPart::Static(std::mem::take(&mut output)));
                }
                parts.push(RuntimeStringPart::Dynamic(RuntimeStringSource::Boolean(Box::new(comparison))));
                has_runtime = true;
            }
            Value::RuntimeBoolean(RuntimeBooleanSource::Constant(value)) => output.push_str(if value { "true" } else { "false" }),
            Value::RuntimeBoolean(RuntimeBooleanSource::And(_, _) | RuntimeBooleanSource::Or(_, _)) => return Err("Runtime boolean operators cannot be interpolated yet".into()),
            Value::RuntimeBoolean(RuntimeBooleanSource::UserFunctionCall { .. } | RuntimeBooleanSource::UserFunctionStringCall { .. } | RuntimeBooleanSource::UserFunctionMixedCall { .. }) => return Err("Runtime function boolean values cannot be interpolated yet".into()),
            Value::RuntimeBoolean(RuntimeBooleanSource::NumberComparison { .. } | RuntimeBooleanSource::ArrayIncludes { .. } | RuntimeBooleanSource::FileIsDir(_)) => return Err("This runtime boolean expression cannot be interpolated yet".into()),
            Value::RuntimeBoolean(RuntimeBooleanSource::Variable(name)) => {
                if !output.is_empty() {
                    parts.push(RuntimeStringPart::Static(std::mem::take(&mut output)));
                }
                parts.push(RuntimeStringPart::Dynamic(RuntimeStringSource::BooleanVariable(name)));
                has_runtime = true;
            }
            Value::ProcessHandle(_) => return Err("Process handles cannot be interpolated".into()),
            Value::NetworkHandle(_) => return Err("Network handles cannot be interpolated".into()),
        }
        remaining = &after_open[close + 1..];
    }
    output.push_str(remaining);
    if has_runtime {
        if !output.is_empty() { parts.push(RuntimeStringPart::Static(output)); }
        Ok(Value::RuntimeString(RuntimeStringSource::Concat(parts)))
    } else {
        Ok(Value::String(output))
    }
}

struct RuntimeImports {
    fopen: FuncId,
    fclose: FuncId,
    getenv: FuncId,
    fseek: FuncId,
    ftell: FuncId,
    calloc: FuncId,
    fread: FuncId,
    strlen: FuncId,
    memcpy: FuncId,
    stdin_read: FuncId,
    tcp_receive: FuncId,
    udp_receive: FuncId,
    secure_random: FuncId,
}

static RUNTIME_STRING_DATA_ID: AtomicUsize = AtomicUsize::new(0);
static RUNTIME_FUNCTION_FRAME_ID: AtomicUsize = AtomicUsize::new(0);

fn declare_runtime_string(
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    label: &str,
    index: usize,
    value: &str,
) -> Result<IrValue, String> {
    let data_id = module
        .declare_data(
            &format!("ceescript_runtime_{label}_{index}_{}", RUNTIME_STRING_DATA_ID.fetch_add(1, Ordering::Relaxed)),
            Linkage::Local,
            false,
            false,
        )
        .map_err(|e| e.to_string())?;
    let mut data = cranelift_module::DataDescription::new();
    let mut bytes = value.as_bytes().to_vec();
    bytes.push(0);
    data.define(bytes.into_boxed_slice());
    module
        .define_data(data_id, &data)
        .map_err(|e| e.to_string())?;
    let global = module.declare_data_in_func(data_id, builder.func);
    Ok(builder.ins().symbol_value(pointer_type, global))
}

fn emit_return_if(builder: &mut FunctionBuilder, condition: IrValue) {
    let failed_block = builder.create_block();
    let success_block = builder.create_block();
    builder
        .ins()
        .brif(condition, failed_block, &[], success_block, &[]);
    builder.switch_to_block(failed_block);
    let code = builder.ins().iconst(types::I32, 1);
    builder.ins().return_(&[code]);
    builder.seal_block(failed_block);
    builder.switch_to_block(success_block);
    builder.seal_block(success_block);
}

fn emit_runtime_function_arguments(
    arguments: &[RuntimeFunctionArgument],
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<(Vec<AbiParam>, Vec<IrValue>, Vec<IrValue>), String> {
    let mut parameters = Vec::with_capacity(arguments.len());
    let mut values = Vec::with_capacity(arguments.len());
    let mut owned = Vec::new();
    for (argument_index, argument) in arguments.iter().enumerate() {
        match argument {
            RuntimeFunctionArgument::String(value) => {
                parameters.push(AbiParam::new(pointer_type));
                let source = match value {
                    StringOperand::Static(value) => RuntimeStringSource::Literal(value.clone()),
                    StringOperand::Runtime(source) => source.clone(),
                };
                let (address, should_free) = emit_runtime_string_source(
                    &source, index * 100 + argument_index, module, builder, pointer_type,
                    long_type, imports, argc, argv, runtime_strings, runtime_numbers,
                    network_handles,
                )?;
                values.push(address);
                if should_free { owned.push(address); }
            }
            RuntimeFunctionArgument::Array(value) => {
                parameters.push(AbiParam::new(pointer_type));
                let source = match value {
                    StringOperand::Static(value) => RuntimeStringSource::Literal(value.clone()),
                    StringOperand::Runtime(source) => source.clone(),
                };
                let (address, should_free) = emit_runtime_string_source(
                    &source, index * 100 + argument_index, module, builder, pointer_type,
                    long_type, imports, argc, argv, runtime_strings, runtime_numbers,
                    network_handles,
                )?;
                values.push(address);
                if should_free { owned.push(address); }
            }
            RuntimeFunctionArgument::Number(value) => {
                parameters.push(AbiParam::new(types::F64));
                values.push(match value {
                    RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index * 100 + argument_index, module, builder, pointer_type,
                        long_type, imports, argc, argv, runtime_strings, runtime_numbers,
                        network_handles,
                    )?,
                });
            }
        }
    }
    Ok((parameters, values, owned))
}

fn free_runtime_function_arguments(
    owned: Vec<IrValue>,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
) -> Result<(), String> {
    if owned.is_empty() { return Ok(()); }
    let mut signature = module.make_signature();
    signature.params.push(AbiParam::new(pointer_type));
    let free = module.declare_function("free", Linkage::Import, &signature)
        .map_err(|error| error.to_string())?;
    let free_ref = module.declare_func_in_func(free, builder.func);
    for address in owned { builder.ins().call(free_ref, &[address]); }
    Ok(())
}

fn emit_runtime_string_source(
    source: &RuntimeStringSource,
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<(IrValue, bool), String> {
    match source {
        RuntimeStringSource::Literal(value) => Ok((declare_runtime_string(module, builder, pointer_type, "literal_string", index, value)?, false)),
        RuntimeStringSource::Variable(name) => runtime_strings
            .get(name)
            .map(|slot| (builder.ins().stack_load(pointer_type, pointer_type, *slot, 0), false))
            .ok_or_else(|| format!("Runtime string '{name}' was used before it was initialized")),
        RuntimeStringSource::ArrayPrepend { source, values } => {
            let (existing, existing_should_free) = emit_runtime_string_source(
                source, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let (items, owned_items) = emit_process_argument_array(
                values, index + 1, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_array_prepend", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let count = builder.ins().iconst(pointer_type, values.len() as i64);
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[existing, items, count]);
            let mut free_signature = module.make_signature();
            free_signature.params.push(AbiParam::new(pointer_type));
            let free = module.declare_function("free", Linkage::Import, &free_signature)
                .map_err(|error| error.to_string())?;
            let free_ref = module.declare_func_in_func(free, builder.func);
            builder.ins().call(free_ref, &[items]);
            for address in owned_items { builder.ins().call(free_ref, &[address]); }
            if existing_should_free { builder.ins().call(free_ref, &[existing]); }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::ArrayAppend { source, values } => {
            let (existing, existing_should_free) = emit_runtime_string_source(
                source, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let (items, owned_items) = emit_process_argument_array(
                values, index + 1, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_array_append", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let count = builder.ins().iconst(pointer_type, values.len() as i64);
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[existing, items, count]);
            let mut free_signature = module.make_signature();
            free_signature.params.push(AbiParam::new(pointer_type));
            let free = module.declare_function("free", Linkage::Import, &free_signature)
                .map_err(|error| error.to_string())?;
            let free_ref = module.declare_func_in_func(free, builder.func);
            builder.ins().call(free_ref, &[items]);
            for address in owned_items { builder.ins().call(free_ref, &[address]); }
            if existing_should_free { builder.ins().call(free_ref, &[existing]); }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::ArrayBuild(arguments) => {
            let (items, owned_items) = emit_process_argument_array(
                arguments, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_array_build", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let count = builder.ins().iconst(pointer_type, arguments.len() as i64);
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[items, count]);
            let mut free_signature = module.make_signature();
            free_signature.params.push(AbiParam::new(pointer_type));
            let free = module.declare_function("free", Linkage::Import, &free_signature)
                .map_err(|error| error.to_string())?;
            let free_ref = module.declare_func_in_func(free, builder.func);
            builder.ins().call(free_ref, &[items]);
            for address in owned_items { builder.ins().call(free_ref, &[address]); }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::NativeCall {
            operation,
            arguments,
        } => {
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::I32));
            for _ in 0..3 {
                signature.params.push(AbiParam::new(pointer_type));
            }
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module
                .declare_function("cs_native_call", Linkage::Import, &signature)
                .map_err(|e| e.to_string())?;
            let operation = builder.ins().iconst(types::I32, *operation as i64);
            let mut params = vec![operation];
            for argument_index in 0..3 {
                let value = arguments
                    .get(argument_index)
                    .map(String::as_str)
                    .unwrap_or("");
                params.push(declare_runtime_string(
                    module,
                    builder,
                    pointer_type,
                    &format!("native_argument_{index}"),
                    argument_index,
                    value,
                )?);
            }
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &params);
            let address = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::NativeCallRuntime { operation, arguments } => {
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::I32));
            for _ in 0..3 { signature.params.push(AbiParam::new(pointer_type)); }
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_native_call", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let mut params = vec![builder.ins().iconst(types::I32, *operation as i64)];
            let mut owned_arguments = Vec::new();
            for argument_index in 0..3 {
                if let Some(argument) = arguments.get(argument_index) {
                    let (address, should_free) = emit_runtime_string_source(
                        argument, index * 10 + argument_index, module, builder, pointer_type,
                        long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                    )?;
                    params.push(address);
                    if should_free { owned_arguments.push(address); }
                } else {
                    params.push(declare_runtime_string(module, builder, pointer_type, "native_argument", index * 10 + argument_index, "")?);
                }
            }
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &params);
            let address = builder.inst_results(call)[0];
            let free_signature = { let mut signature = module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature };
            let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|error| error.to_string())?;
            let free_ref = module.declare_func_in_func(free, builder.func);
            for argument in owned_arguments { builder.ins().call(free_ref, &[argument]); }
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::Concat(parts) => {
            let mut buffers = Vec::with_capacity(parts.len());
            let mut total_length = builder.ins().iconst(pointer_type, 0);
            for (part_index, part) in parts.iter().enumerate() {
                let (address, should_free) = match part {
                    RuntimeStringPart::Static(value) => (
                        declare_runtime_string(module, builder, pointer_type, "concat", index * 1000 + part_index, value)?,
                        false,
                    ),
                    RuntimeStringPart::Dynamic(source) => emit_runtime_string_source(
                        source, index * 1000 + part_index, module, builder, pointer_type,
                        long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                    )?,
                };
                let strlen_ref = module.declare_func_in_func(imports.strlen, builder.func);
                let length_call = builder.ins().call(strlen_ref, &[address]);
                let length = builder.inst_results(length_call)[0];
                total_length = builder.ins().iadd(total_length, length);
                buffers.push((address, length, should_free));
            }
            let allocation_size = builder.ins().iadd_imm_u(total_length, 1);
            let one = builder.ins().iconst(pointer_type, 1);
            let calloc_ref = module.declare_func_in_func(imports.calloc, builder.func);
            let allocation = builder.ins().call(calloc_ref, &[one, allocation_size]);
            let output = builder.inst_results(allocation)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, output, null_pointer);
            emit_return_if(builder, failed);
            let memcpy_ref = module.declare_func_in_func(imports.memcpy, builder.func);
            let mut offset = builder.ins().iconst(pointer_type, 0);
            for (address, length, should_free) in buffers {
                let destination = builder.ins().iadd(output, offset);
                builder.ins().call(memcpy_ref, &[destination, address, length]);
                offset = builder.ins().iadd(offset, length);
                if should_free {
                    let mut free_signature = module.make_signature();
                    free_signature.params.push(AbiParam::new(pointer_type));
                    let free = module.declare_function("free", Linkage::Import, &free_signature)
                        .map_err(|e| e.to_string())?;
                    let free_ref = module.declare_func_in_func(free, builder.func);
                    builder.ins().call(free_ref, &[address]);
                }
            }
            Ok((output, true))
        }
        RuntimeStringSource::BooleanVariable(name) => runtime_strings.get(name)
            .map(|slot| (builder.ins().stack_load(pointer_type, pointer_type, *slot, 0), false))
            .ok_or_else(|| format!("Runtime boolean '{name}' was used before it was initialized")),
        RuntimeStringSource::ListInput(source) => {
            let (choices, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_list_input", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[choices]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[choices]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::ArrayItemDynamic { source, index: array_index } => {
            let (input, should_free) = emit_runtime_string_source(
                source, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let array_index = emit_runtime_number(
                array_index, index + 1, module, builder, pointer_type, long_type, imports, argc,
                argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_array_get_dynamic", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[input, array_index]);
            if should_free {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature)
                    .map_err(|error| error.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UserFunctionCall { symbol } => {
            let mut signature = module.make_signature();
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[]);
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UserFunctionNumberCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            for argument in arguments {
                signature.params.push(AbiParam::new(types::F64));
                values.push(match argument {
                    RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?,
                });
            }
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UserFunctionStringCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            let mut owned_arguments = Vec::new();
            for (argument, argument_index) in arguments.iter().zip(0..) {
                signature.params.push(AbiParam::new(pointer_type));
                let source = match argument {
                    StringOperand::Static(value) => RuntimeStringSource::Literal(value.clone()),
                    StringOperand::Runtime(source) => source.clone(),
                };
                let (address, should_free) = emit_runtime_string_source(
                    &source, index + argument_index, module, builder, pointer_type, long_type,
                    imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                )?;
                values.push(address);
                if should_free { owned_arguments.push(address); }
            }
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            if !owned_arguments.is_empty() {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|error| error.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                for address in owned_arguments { builder.ins().call(free_ref, &[address]); }
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UserFunctionMixedCall { symbol, arguments } => {
            let (parameters, values, owned) = emit_runtime_function_arguments(
                arguments, index, module, builder, pointer_type, long_type, imports, argc,
                argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.extend(parameters);
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function(symbol, Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            free_runtime_function_arguments(owned, module, builder, pointer_type)?;
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::CharacterAt { source, index: character } | RuntimeStringSource::ArrayItem { source, index: character } => {
            let is_array = matches!(source.as_ref(), RuntimeStringSource::NativeCall { operation: 17 | 18, .. } | RuntimeStringSource::NativeCallRuntime { operation: 17 | 18, .. });
            let (input, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function(if is_array { "cs_array_get" } else { "cs_utf8_character_at" }, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let character = builder.ins().iconst(pointer_type, *character as i64);
            let call = builder.ins().call(function_ref, &[input, character]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::Slice { source, start, end } => {
            let (input, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_utf8_substring", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let start_value = builder.ins().iconst(pointer_type, *start as i64);
            let end_value = builder.ins().iconst(pointer_type, end.unwrap_or(usize::MAX) as i64);
            let call = builder.ins().call(function_ref, &[input, start_value, end_value]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::ArraySliceDynamic { source, start, end } => {
            let (input, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let start_value = match start {
                RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                RuntimeNumberOperand::Runtime(value) => emit_runtime_number(value, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?,
            };
            let end_value = match end {
                Some(RuntimeNumberOperand::Static(value)) => builder.ins().f64const(*value),
                Some(RuntimeNumberOperand::Runtime(value)) => emit_runtime_number(value, index + 1, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?,
                None => builder.ins().f64const(f64::NAN),
            };
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_array_slice", Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[input, start_value, end_value]);
            if should_free {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|error| error.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::SliceDynamic { source, start, end } => {
            let (input, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let start_value = match start {
                RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                RuntimeNumberOperand::Runtime(value) => emit_runtime_number(value, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?,
            };
            let end_value = match end {
                Some(RuntimeNumberOperand::Static(value)) => builder.ins().f64const(*value),
                Some(RuntimeNumberOperand::Runtime(value)) => emit_runtime_number(value, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?,
                None => builder.ins().f64const(f64::NAN),
            };
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_utf8_substring_dynamic", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[input, start_value, end_value]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::CaseConvert { source, uppercase } => {
            let (input, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::I32));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_utf8_case_convert", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let mode = builder.ins().iconst(types::I32, if *uppercase { 1 } else { 0 });
            let call = builder.ins().call(function_ref, &[input, mode]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[input]);
            }
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::NumberToHex(source) => {
            let value = emit_runtime_number(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_number_to_hex", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[value]);
            let address = builder.inst_results(call)[0];
            let null = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::NumberToString(source) => {
            let value = emit_runtime_number(
                source, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_number_to_string", Linkage::Import, &signature)
                .map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[value]);
            let address = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::Boolean(comparison) => {
            let value = emit_runtime_comparison(
                comparison, index, module, builder, pointer_type, long_type, imports,
                argc, argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let true_address = declare_runtime_string(module, builder, pointer_type, "boolean_true", index, "true")?;
            let false_address = declare_runtime_string(module, builder, pointer_type, "boolean_false", index, "false")?;
            Ok((builder.ins().select(value, true_address, false_address), false))
        }
        RuntimeStringSource::SecureRandom(byte_count) => {
            let random_ref = module.declare_func_in_func(imports.secure_random, builder.func);
            let byte_count = builder.ins().iconst(types::I32, *byte_count as i64);
            let random_call = builder.ins().call(random_ref, &[byte_count]);
            let address = builder.inst_results(random_call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::SecureRandomFrom(count_source) => {
            let (count_address, count_should_free) = match count_source.as_ref() {
                RuntimeStringSource::Variable(name) => (
                    builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| format!("Runtime string '{name}' was used before it was initialized"))?, 0),
                    false,
                ),
                other => emit_runtime_string_source(
                    other, index + 100000, module, builder, pointer_type, long_type,
                    imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                )?,
            };
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_random_secure_from_text", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[count_address]);
            let address = builder.inst_results(call)[0];
            if count_should_free {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                builder.ins().call(free_ref, &[count_address]);
            }
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UdpReceive { variable, maximum } => {
            let handle = *network_handles
                .get(variable)
                .ok_or_else(|| format!("UDP socket '{variable}' was used before it was opened"))?;
            let receive_ref = module.declare_func_in_func(imports.udp_receive, builder.func);
            let maximum = builder.ins().iconst(types::I32, *maximum as i64);
            let receive_call = builder.ins().call(receive_ref, &[handle, maximum]);
            let address = builder.inst_results(receive_call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::UdpReceiveDynamic { variable, maximum } => {
            let handle = *network_handles
                .get(variable)
                .ok_or_else(|| format!("UDP socket '{variable}' was used before it was opened"))?;
            let maximum = emit_runtime_number(maximum, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_udp_receive_dynamic", Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[handle, maximum]);
            let address = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::TcpReceive { variable, maximum } => {
            let handle = *network_handles.get(variable).ok_or_else(|| {
                format!("TCP connection '{variable}' was used before it was connected")
            })?;
            let receive_ref = module.declare_func_in_func(imports.tcp_receive, builder.func);
            let maximum = builder.ins().iconst(types::I32, *maximum as i64);
            let receive_call = builder.ins().call(receive_ref, &[handle, maximum]);
            let address = builder.inst_results(receive_call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::TcpReceiveDynamic { variable, maximum } => {
            let handle = *network_handles.get(variable).ok_or_else(|| {
                format!("TCP connection '{variable}' was used before it was connected")
            })?;
            let maximum = emit_runtime_number(maximum, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_tcp_receive_dynamic", Linkage::Import, &signature).map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[handle, maximum]);
            let address = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::StdinRead => {
            let read_ref = module.declare_func_in_func(imports.stdin_read, builder.func);
            let read_call = builder.ins().call(read_ref, &[]);
            let address = builder.inst_results(read_call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, failed);
            Ok((address, true))
        }
        RuntimeStringSource::Argument(index) => {
            let required_count = *index as i64 + 2;
            let missing = builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, argc, required_count);
            emit_return_if(builder, missing);
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::I32));
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::I32));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_argument_at", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let argument_index = builder.ins().iconst(types::I32, *index as i64);
            let call = builder.ins().call(function_ref, &[argc, argv, argument_index]);
            let argument = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, argument, null_pointer);
            emit_return_if(builder, failed);
            Ok((argument, false))
        }
        RuntimeStringSource::ArgumentDynamic(index_source) => {
            let argument_index = emit_runtime_number(index_source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::I32));
            signature.params.push(AbiParam::new(pointer_type));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(pointer_type));
            let function = module.declare_function("cs_argument_at_dynamic", Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[argc, argv, argument_index]);
            let argument = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let failed = builder.ins().icmp(IntCC::Equal, argument, null_pointer);
            emit_return_if(builder, failed);
            Ok((argument, false))
        }
        RuntimeStringSource::EnvironmentGet(name) => {
            let name_address = declare_runtime_string(
                module,
                builder,
                pointer_type,
                "environment_lookup",
                index,
                name,
            )?;
            let getenv_ref = module.declare_func_in_func(imports.getenv, builder.func);
            let call = builder.ins().call(getenv_ref, &[name_address]);
            let address = builder.inst_results(call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let missing = builder.ins().icmp(IntCC::Equal, address, null_pointer);
            emit_return_if(builder, missing);
            let strlen_ref = module.declare_func_in_func(imports.strlen, builder.func);
            let length_call = builder.ins().call(strlen_ref, &[address]);
            let length = builder.inst_results(length_call)[0];
            let allocation_size = builder.ins().iadd_imm_u(length, 1);
            let one = builder.ins().iconst(pointer_type, 1);
            let calloc_ref = module.declare_func_in_func(imports.calloc, builder.func);
            let allocation_call = builder.ins().call(calloc_ref, &[one, allocation_size]);
            let copy = builder.inst_results(allocation_call)[0];
            let allocation_failed = builder.ins().icmp(IntCC::Equal, copy, null_pointer);
            emit_return_if(builder, allocation_failed);
            let memcpy_ref = module.declare_func_in_func(imports.memcpy, builder.func);
            builder
                .ins()
                .call(memcpy_ref, &[copy, address, allocation_size]);
            Ok((copy, true))
        }
        RuntimeStringSource::FileRead(path) => {
            let (path_address, path_should_free) = emit_runtime_string_source(
                path, index, module, builder, pointer_type, long_type, imports,
                argc, argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let mode_address =
                declare_runtime_string(module, builder, pointer_type, "read_mode", index, "rb")?;
            let fopen_ref = module.declare_func_in_func(imports.fopen, builder.func);
            let open_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
            if path_should_free {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature)
                    .map_err(|error| error.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                builder.ins().call(free_ref, &[path_address]);
            }
            let handle = builder.inst_results(open_call)[0];
            let null_pointer = builder.ins().iconst(pointer_type, 0);
            let open_failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
            emit_return_if(builder, open_failed);

            let fseek_ref = module.declare_func_in_func(imports.fseek, builder.func);
            let zero_offset = builder.ins().iconst(long_type, 0);
            let seek_end = builder.ins().iconst(types::I32, 2);
            let seek_end_call = builder
                .ins()
                .call(fseek_ref, &[handle, zero_offset, seek_end]);
            let seek_end_result = builder.inst_results(seek_end_call)[0];
            let seek_end_failed = builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, seek_end_result, 0);
            emit_return_if(builder, seek_end_failed);

            let ftell_ref = module.declare_func_in_func(imports.ftell, builder.func);
            let size_call = builder.ins().call(ftell_ref, &[handle]);
            let file_size = builder.inst_results(size_call)[0];
            let invalid_size = builder
                .ins()
                .icmp_imm_s(IntCC::SignedLessThan, file_size, 0);
            emit_return_if(builder, invalid_size);

            let zero_offset = builder.ins().iconst(long_type, 0);
            let seek_start = builder.ins().iconst(types::I32, 0);
            let seek_start_call = builder
                .ins()
                .call(fseek_ref, &[handle, zero_offset, seek_start]);
            let seek_start_result = builder.inst_results(seek_start_call)[0];
            let seek_start_failed = builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, seek_start_result, 0);
            emit_return_if(builder, seek_start_failed);

            let size = if long_type == pointer_type {
                file_size
            } else {
                builder.ins().uextend(pointer_type, file_size)
            };
            let allocation_size = builder.ins().iadd_imm_u(size, 1);
            let one = builder.ins().iconst(pointer_type, 1);
            let calloc_ref = module.declare_func_in_func(imports.calloc, builder.func);
            let alloc_call = builder.ins().call(calloc_ref, &[one, allocation_size]);
            let buffer = builder.inst_results(alloc_call)[0];
            let allocation_failed = builder.ins().icmp(IntCC::Equal, buffer, null_pointer);
            emit_return_if(builder, allocation_failed);

            let fread_ref = module.declare_func_in_func(imports.fread, builder.func);
            let read_one = builder.ins().iconst(pointer_type, 1);
            let read_call = builder
                .ins()
                .call(fread_ref, &[buffer, read_one, size, handle]);
            let bytes_read = builder.inst_results(read_call)[0];
            let read_failed = builder.ins().icmp(IntCC::NotEqual, bytes_read, size);
            emit_return_if(builder, read_failed);
            let fclose_ref = module.declare_func_in_func(imports.fclose, builder.func);
            builder.ins().call(fclose_ref, &[handle]);
            Ok((buffer, true))
        }
    }
}

fn emit_process_argument_array(
    arguments: &[StringOperand],
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<(IrValue, Vec<IrValue>), String> {
    let pointer_bytes = if pointer_type == types::I64 { 8 } else { 4 };
    let allocation_size = builder.ins().iconst(pointer_type, (arguments.len().max(1) * pointer_bytes) as i64);
    let one = builder.ins().iconst(pointer_type, 1);
    let calloc_ref = module.declare_func_in_func(imports.calloc, builder.func);
    let allocation = builder.ins().call(calloc_ref, &[one, allocation_size]);
    let array = builder.inst_results(allocation)[0];
    let null_pointer = builder.ins().iconst(pointer_type, 0);
    let failed = builder.ins().icmp(IntCC::Equal, array, null_pointer);
    emit_return_if(builder, failed);
    let mut owned = Vec::new();
    for (argument_index, argument) in arguments.iter().enumerate() {
        let (address, should_free) = match argument {
            StringOperand::Static(value) => (
                declare_runtime_string(module, builder, pointer_type, "process_argument", index * 1000 + argument_index, value)?,
                false,
            ),
            StringOperand::Runtime(source) => emit_runtime_string_source(
                source, index * 1000 + argument_index, module, builder, pointer_type, long_type,
                imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
            )?,
        };
        if should_free { owned.push(address); }
        let offset = builder.ins().iconst(pointer_type, (argument_index * pointer_bytes) as i64);
        let destination = builder.ins().iadd(array, offset);
        builder.ins().store(MemFlagsData::new(), address, destination, 0);
    }
    Ok((array, owned))
}

fn emit_runtime_number(
    source: &RuntimeNumberSource,
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<IrValue, String> {
    match source {
        RuntimeNumberSource::Variable(name) => runtime_numbers.get(name)
            .map(|slot| builder.ins().stack_load(pointer_type, types::F64, *slot, 0))
            .ok_or_else(|| format!("Runtime number '{name}' was used before it was initialized")),
        RuntimeNumberSource::Constant(value) => Ok(builder.ins().f64const(*value)),
        RuntimeNumberSource::ParseString(source) => {
            let (address, should_free) = emit_runtime_string_source(
                source, index, module, builder, pointer_type, long_type, imports, argc, argv,
                runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function("cs_string_to_number", Linkage::Import, &signature)
                .map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[address]);
            let value = builder.inst_results(call)[0];
            if should_free {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature)
                    .map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                builder.ins().call(free_ref, &[address]);
            }
            let invalid = builder.ins().fcmp(FloatCC::Unordered, value, value);
            emit_return_if(builder, invalid);
            Ok(value)
        }
        RuntimeNumberSource::ParseHexString(source) => {
            let (address, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(pointer_type));
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function("cs_hex_to_number", Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[address]);
            if should_free {
                let mut free_signature = module.make_signature(); free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func); builder.ins().call(free_ref, &[address]);
            }
            let value = builder.inst_results(call)[0];
            let invalid = builder.ins().fcmp(FloatCC::Unordered, value, value);
            emit_return_if(builder, invalid);
            Ok(value)
        }
        RuntimeNumberSource::UnaryMath { operation, value } => {
            let value = emit_runtime_number(value, index, module, builder, pointer_type, long_type,
                imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function(operation, Linkage::Import, &signature)
                .map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[value]);
            Ok(builder.inst_results(call)[0])
        }
        RuntimeNumberSource::Power { base, exponent } => {
            let emit_operand = |operand: &RuntimeNumberOperand, index: usize,
                                module: &mut ObjectModule, builder: &mut FunctionBuilder|
             -> Result<IrValue, String> {
                match operand {
                    RuntimeNumberOperand::Static(value) => Ok(builder.ins().f64const(*value)),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index, module, builder, pointer_type, long_type, imports, argc,
                        argv, runtime_strings, runtime_numbers, network_handles,
                    ),
                }
            };
            let base = emit_operand(base, index * 2, module, builder)?;
            let exponent = emit_operand(exponent, index * 2 + 1, module, builder)?;
            let mut signature = module.make_signature();
            signature.params.push(AbiParam::new(types::F64));
            signature.params.push(AbiParam::new(types::F64));
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function("pow", Linkage::Import, &signature)
                .map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &[base, exponent]);
            Ok(builder.inst_results(call)[0])
        }
        RuntimeNumberSource::StringIndexOf { source, value } => {
            let (text, free_text) = emit_runtime_string_source(source,index,module,builder,pointer_type,long_type,imports,argc,argv,runtime_strings,runtime_numbers,network_handles)?;
            let (needle, free_needle) = match value { StringOperand::Static(text) => (declare_runtime_string(module,builder,pointer_type,"string_indexof",index,text)?,false), StringOperand::Runtime(source) => emit_runtime_string_source(source,index+1,module,builder,pointer_type,long_type,imports,argc,argv,runtime_strings,runtime_numbers,network_handles)? };
            let mut signature=module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type)); signature.returns.push(AbiParam::new(types::I64));
            let function=module.declare_function("cs_utf8_index_of",Linkage::Import,&signature).map_err(|e|e.to_string())?; let fr=module.declare_func_in_func(function,builder.func); let call=builder.ins().call(fr,&[text,needle]);
            let free=module.declare_function("free",Linkage::Import,&{let mut s=module.make_signature();s.params.push(AbiParam::new(pointer_type));s}).map_err(|e|e.to_string())?; let free_ref=module.declare_func_in_func(free,builder.func); if free_text {builder.ins().call(free_ref,&[text]);} if free_needle {builder.ins().call(free_ref,&[needle]);}
            let result=builder.inst_results(call)[0]; Ok(builder.ins().fcvt_from_sint(types::F64,result))
        }
        RuntimeNumberSource::StringLength(source) | RuntimeNumberSource::ArrayLength(source) => {
            let is_array = matches!(source.as_ref(), RuntimeStringSource::NativeCall { operation: 17 | 18, .. } | RuntimeStringSource::NativeCallRuntime { operation: 17 | 18, .. });
            let (address, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature = module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature.returns.push(AbiParam::new(types::I64));
            let function = module.declare_function(if is_array { "cs_array_length" } else { "cs_utf8_length" }, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func); let call = builder.ins().call(function_ref, &[address]);
            if should_free { let mut fs = module.make_signature(); fs.params.push(AbiParam::new(pointer_type)); let free=module.declare_function("free",Linkage::Import,&fs).map_err(|e|e.to_string())?; let fr=module.declare_func_in_func(free,builder.func); builder.ins().call(fr,&[address]); }
            let result = builder.inst_results(call)[0];
            Ok(builder.ins().fcvt_from_sint(types::F64, result))
        }
        RuntimeNumberSource::ArrayIndexOf { source, value } => {
            let (array, free_array) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let (needle, free_needle) = match value { StringOperand::Static(text) => (declare_runtime_string(module,builder,pointer_type,"array_search",index,text)?,false), StringOperand::Runtime(source) => emit_runtime_string_source(source,index+1,module,builder,pointer_type,long_type,imports,argc,argv,runtime_strings,runtime_numbers,network_handles)? };
            let mut signature = module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type)); signature.returns.push(AbiParam::new(types::I64));
            let function=module.declare_function("cs_array_index_of",Linkage::Import,&signature).map_err(|e|e.to_string())?; let fr=module.declare_func_in_func(function,builder.func); let call=builder.ins().call(fr,&[array,needle]);
            let free = module.declare_function("free", Linkage::Import, &{ let mut s=module.make_signature(); s.params.push(AbiParam::new(pointer_type)); s }).map_err(|e|e.to_string())?;
            let free_ref=module.declare_func_in_func(free,builder.func); if free_array {builder.ins().call(free_ref,&[array]);} if free_needle {builder.ins().call(free_ref,&[needle]);}
            let result = builder.inst_results(call)[0];
            Ok(builder.ins().fcvt_from_sint(types::F64,result))
        }
        RuntimeNumberSource::Binary { left, operator, right } => {
            let emit_operand = |operand: &RuntimeNumberOperand, index: usize,
                                module: &mut ObjectModule, builder: &mut FunctionBuilder|
             -> Result<IrValue, String> {
                match operand {
                    RuntimeNumberOperand::Static(value) => Ok(builder.ins().f64const(*value)),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index, module, builder, pointer_type, long_type, imports, argc,
                        argv, runtime_strings, runtime_numbers, network_handles,
                    ),
                }
            };
            let left = emit_operand(left, index * 2, module, builder)?;
            let right = emit_operand(right, index * 2 + 1, module, builder)?;
            match operator {
                parser::BinaryOp::Add => Ok(builder.ins().fadd(left, right)),
                parser::BinaryOp::Subtract => Ok(builder.ins().fsub(left, right)),
                parser::BinaryOp::Multiply => Ok(builder.ins().fmul(left, right)),
                parser::BinaryOp::Divide => Ok(builder.ins().fdiv(left, right)),
                parser::BinaryOp::Remainder => {
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(types::F64));
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(types::F64));
                    let function = module.declare_function("fmod", Linkage::Import, &signature)
                        .map_err(|e| e.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[left, right]);
                    Ok(builder.inst_results(call)[0])
                }
                _ => Err("This runtime numeric operator is not supported".into()),
            }
        }
        RuntimeNumberSource::UserFunctionCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            for (argument, argument_index) in arguments.iter().zip(0..) {
                signature.params.push(AbiParam::new(types::F64));
                values.push(match argument {
                    RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index + argument_index, module, builder, pointer_type, long_type,
                        imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                    )?,
                });
            }
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            Ok(builder.inst_results(call)[0])
        }
        RuntimeNumberSource::UserFunctionStringCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            let mut owned_arguments = Vec::new();
            for (argument, argument_index) in arguments.iter().zip(0..) {
                signature.params.push(AbiParam::new(pointer_type));
                let source = match argument {
                    StringOperand::Static(value) => RuntimeStringSource::Literal(value.clone()),
                    StringOperand::Runtime(source) => source.clone(),
                };
                let (address, should_free) = emit_runtime_string_source(
                    &source, index + argument_index, module, builder, pointer_type, long_type,
                    imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                )?;
                values.push(address);
                if should_free { owned_arguments.push(address); }
            }
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            if !owned_arguments.is_empty() {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                for address in owned_arguments { builder.ins().call(free_ref, &[address]); }
            }
            Ok(builder.inst_results(call)[0])
        }
        RuntimeNumberSource::UserFunctionMixedCall { symbol, arguments } => {
            let (parameters, values, owned) = emit_runtime_function_arguments(
                arguments, index, module, builder, pointer_type, long_type, imports, argc,
                argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.extend(parameters);
            signature.returns.push(AbiParam::new(types::F64));
            let function = module.declare_function(symbol, Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            free_runtime_function_arguments(owned, module, builder, pointer_type)?;
            Ok(builder.inst_results(call)[0])
        }
    }
}

fn emit_runtime_comparison(
    comparison: &RuntimeComparison,
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<IrValue, String> {
    let mut owned = Vec::new();
    let mut emit_operand = |operand: &StringOperand, operand_index: usize,
                            module: &mut ObjectModule, builder: &mut FunctionBuilder|
     -> Result<IrValue, String> {
        match operand {
            StringOperand::Static(value) => declare_runtime_string(
                module, builder, pointer_type, "comparison", index * 2 + operand_index, value,
            ),
            StringOperand::Runtime(source) => {
                let (address, should_free) = emit_runtime_string_source(
                    source, index * 2 + operand_index, module, builder, pointer_type,
                    long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                )?;
                if should_free { owned.push(address); }
                Ok(address)
            }
        }
    };
    let left = emit_operand(&comparison.left, 0, module, builder)?;
    let right = emit_operand(&comparison.right, 1, module, builder)?;
    let mut signature = module.make_signature();
    signature.params.push(AbiParam::new(pointer_type));
    signature.params.push(AbiParam::new(pointer_type));
    signature.returns.push(AbiParam::new(types::I32));
    let strcmp = module.declare_function("strcmp", Linkage::Import, &signature)
        .map_err(|e| e.to_string())?;
    let strcmp_ref = module.declare_func_in_func(strcmp, builder.func);
    let call = builder.ins().call(strcmp_ref, &[left, right]);
    let result = builder.inst_results(call)[0];
    for address in owned {
        let mut free_signature = module.make_signature();
        free_signature.params.push(AbiParam::new(pointer_type));
        let free = module.declare_function("free", Linkage::Import, &free_signature)
            .map_err(|e| e.to_string())?;
        let free_ref = module.declare_func_in_func(free, builder.func);
        builder.ins().call(free_ref, &[address]);
    }
    let zero = builder.ins().iconst(types::I32, 0);
    Ok(builder.ins().icmp(match comparison.operator {
        parser::BinaryOp::Equal => IntCC::Equal,
        parser::BinaryOp::NotEqual => IntCC::NotEqual,
        parser::BinaryOp::Greater => IntCC::SignedGreaterThan,
        parser::BinaryOp::Less => IntCC::SignedLessThan,
        parser::BinaryOp::GreaterEqual => IntCC::SignedGreaterThanOrEqual,
        parser::BinaryOp::LessEqual => IntCC::SignedLessThanOrEqual,
        _ => return Err("Invalid runtime string comparison operator".into()),
    }, result, zero))
}

fn emit_runtime_boolean(
    source: &RuntimeBooleanSource,
    index: usize,
    module: &mut ObjectModule,
    builder: &mut FunctionBuilder,
    pointer_type: Type,
    long_type: Type,
    imports: &RuntimeImports,
    argc: IrValue,
    argv: IrValue,
    runtime_strings: &HashMap<String, StackSlot>,
    runtime_booleans: &HashMap<String, StackSlot>,
    runtime_numbers: &HashMap<String, StackSlot>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<IrValue, String> {
    match source {
        RuntimeBooleanSource::Constant(value) => {
            let integer = builder.ins().iconst(types::I8, i64::from(*value));
            let zero = builder.ins().iconst(types::I8, 0);
            Ok(builder.ins().icmp(IntCC::NotEqual, integer, zero))
        }
        RuntimeBooleanSource::And(left, right) | RuntimeBooleanSource::Or(left, right) => {
            let is_and = matches!(source, RuntimeBooleanSource::And(_, _));
            let left = emit_runtime_boolean(left, index * 2, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_booleans, runtime_numbers, network_handles)?;
            let right_block = builder.create_block();
            let short_block = builder.create_block();
            let merge_block = builder.create_block();
            let boolean_type = builder.func.dfg.value_type(left);
            builder.append_block_param(merge_block, boolean_type);
            if is_and {
                builder.ins().brif(left, right_block, &[], short_block, &[]);
            } else {
                builder.ins().brif(left, short_block, &[], right_block, &[]);
            }

            builder.switch_to_block(short_block);
            let short_integer = builder.ins().iconst(types::I8, if is_and { 0 } else { 1 });
            let zero = builder.ins().iconst(types::I8, 0);
            let short_value = builder.ins().icmp(IntCC::NotEqual, short_integer, zero);
            let short_argument = cranelift_codegen::ir::instructions::BlockArg::Value(short_value);
            builder.ins().jump(merge_block, &[short_argument]);
            builder.seal_block(short_block);

            builder.switch_to_block(right_block);
            let right_value = emit_runtime_boolean(
                right, index * 2 + 1, module, builder, pointer_type, long_type, imports,
                argc, argv, runtime_strings, runtime_booleans, runtime_numbers, network_handles,
            )?;
            let right_argument = cranelift_codegen::ir::instructions::BlockArg::Value(right_value);
            builder.ins().jump(merge_block, &[right_argument]);
            builder.seal_block(right_block);

            builder.switch_to_block(merge_block);
            builder.seal_block(merge_block);
            Ok(builder.block_params(merge_block)[0])
        }
        RuntimeBooleanSource::Comparison(comparison) => emit_runtime_comparison(
            comparison, index, module, builder, pointer_type, long_type, imports, argc, argv,
            runtime_strings, runtime_numbers, network_handles,
        ),
        RuntimeBooleanSource::NumberComparison { left, operator, right } => {
            let emit_operand = |operand: &RuntimeNumberOperand, index: usize,
                                module: &mut ObjectModule, builder: &mut FunctionBuilder|
             -> Result<IrValue, String> {
                match operand {
                    RuntimeNumberOperand::Static(value) => Ok(builder.ins().f64const(*value)),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index, module, builder, pointer_type, long_type, imports, argc,
                        argv, runtime_strings, runtime_numbers, network_handles,
                    ),
                }
            };
            let left = emit_operand(left, index * 2, module, builder)?;
            let right = emit_operand(right, index * 2 + 1, module, builder)?;
            Ok(builder.ins().fcmp(match operator {
                parser::BinaryOp::Equal => FloatCC::Equal,
                parser::BinaryOp::NotEqual => FloatCC::NotEqual,
                parser::BinaryOp::Greater => FloatCC::GreaterThan,
                parser::BinaryOp::Less => FloatCC::LessThan,
                parser::BinaryOp::GreaterEqual => FloatCC::GreaterThanOrEqual,
                parser::BinaryOp::LessEqual => FloatCC::LessThanOrEqual,
                _ => return Err("Invalid runtime numeric comparison operator".into()),
            }, left, right))
        }
        RuntimeBooleanSource::ArrayIncludes { source, value } => {
            let (array, free_array) = emit_runtime_string_source(source,index,module,builder,pointer_type,long_type,imports,argc,argv,runtime_strings,runtime_numbers,network_handles)?;
            let (needle, free_needle) = match value { StringOperand::Static(text) => (declare_runtime_string(module,builder,pointer_type,"array_contains",index,text)?,false), StringOperand::Runtime(source) => emit_runtime_string_source(source,index+1,module,builder,pointer_type,long_type,imports,argc,argv,runtime_strings,runtime_numbers,network_handles)? };
            let mut signature=module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature.params.push(AbiParam::new(pointer_type)); signature.returns.push(AbiParam::new(types::I32));
            let function=module.declare_function("cs_array_contains",Linkage::Import,&signature).map_err(|e|e.to_string())?; let fr=module.declare_func_in_func(function,builder.func); let call=builder.ins().call(fr,&[array,needle]);
            let free = module.declare_function("free", Linkage::Import, &{ let mut s=module.make_signature(); s.params.push(AbiParam::new(pointer_type)); s }).map_err(|e|e.to_string())?;
            let free_ref=module.declare_func_in_func(free,builder.func); if free_array {builder.ins().call(free_ref,&[array]);} if free_needle {builder.ins().call(free_ref,&[needle]);}
            let result=builder.inst_results(call)[0]; let zero=builder.ins().iconst(types::I32,0); Ok(builder.ins().icmp(IntCC::NotEqual,result,zero))
        }
        RuntimeBooleanSource::FileIsDir(path) => {
            let (path, should_free) = emit_runtime_string_source(path, index, module, builder, pointer_type, long_type, imports, argc, argv, runtime_strings, runtime_numbers, network_handles)?;
            let mut signature=module.make_signature(); signature.params.push(AbiParam::new(pointer_type)); signature.returns.push(AbiParam::new(types::I32));
            let function=module.declare_function("cs_file_is_dir",Linkage::Import,&signature).map_err(|e|e.to_string())?; let fr=module.declare_func_in_func(function,builder.func); let call=builder.ins().call(fr,&[path]);
            if should_free { let free_signature={let mut signature=module.make_signature();signature.params.push(AbiParam::new(pointer_type));signature};let free=module.declare_function("free",Linkage::Import,&free_signature).map_err(|e|e.to_string())?;let free_ref=module.declare_func_in_func(free,builder.func);builder.ins().call(free_ref,&[path]);}
            let result=builder.inst_results(call)[0]; let zero=builder.ins().iconst(types::I32,0); Ok(builder.ins().icmp(IntCC::NotEqual,result,zero))
        }
        RuntimeBooleanSource::UserFunctionCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            for (argument, argument_index) in arguments.iter().zip(0..) {
                signature.params.push(AbiParam::new(types::F64));
                values.push(match argument {
                    RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                    RuntimeNumberOperand::Runtime(source) => emit_runtime_number(
                        source, index + argument_index, module, builder, pointer_type, long_type,
                        imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                    )?,
                });
            }
            signature.returns.push(AbiParam::new(types::I32));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            let result = builder.inst_results(call)[0];
            let zero = builder.ins().iconst(types::I32, 0);
            Ok(builder.ins().icmp(IntCC::NotEqual, result, zero))
        }
        RuntimeBooleanSource::UserFunctionStringCall { symbol, arguments } => {
            let mut signature = module.make_signature();
            let mut values = Vec::with_capacity(arguments.len());
            let mut owned_arguments = Vec::new();
            for (argument, argument_index) in arguments.iter().zip(0..) {
                signature.params.push(AbiParam::new(pointer_type));
                let source = match argument {
                    StringOperand::Static(value) => RuntimeStringSource::Literal(value.clone()),
                    StringOperand::Runtime(source) => source.clone(),
                };
                let (address, should_free) = emit_runtime_string_source(
                    &source, index + argument_index, module, builder, pointer_type, long_type,
                    imports, argc, argv, runtime_strings, runtime_numbers, network_handles,
                )?;
                values.push(address);
                if should_free { owned_arguments.push(address); }
            }
            signature.returns.push(AbiParam::new(types::I32));
            let function = module.declare_function(symbol, Linkage::Import, &signature).map_err(|e| e.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            if !owned_arguments.is_empty() {
                let mut free_signature = module.make_signature();
                free_signature.params.push(AbiParam::new(pointer_type));
                let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|e| e.to_string())?;
                let free_ref = module.declare_func_in_func(free, builder.func);
                for address in owned_arguments { builder.ins().call(free_ref, &[address]); }
            }
            let result = builder.inst_results(call)[0];
            let zero = builder.ins().iconst(types::I32, 0);
            Ok(builder.ins().icmp(IntCC::NotEqual, result, zero))
        }
        RuntimeBooleanSource::UserFunctionMixedCall { symbol, arguments } => {
            let (parameters, values, owned) = emit_runtime_function_arguments(
                arguments, index, module, builder, pointer_type, long_type, imports, argc,
                argv, runtime_strings, runtime_numbers, network_handles,
            )?;
            let mut signature = module.make_signature();
            signature.params.extend(parameters);
            signature.returns.push(AbiParam::new(types::I32));
            let function = module.declare_function(symbol, Linkage::Import, &signature)
                .map_err(|error| error.to_string())?;
            let function_ref = module.declare_func_in_func(function, builder.func);
            let call = builder.ins().call(function_ref, &values);
            free_runtime_function_arguments(owned, module, builder, pointer_type)?;
            let result = builder.inst_results(call)[0];
            let zero = builder.ins().iconst(types::I32, 0);
            Ok(builder.ins().icmp(IntCC::NotEqual, result, zero))
        }
        RuntimeBooleanSource::Variable(name) => runtime_booleans.get(name)
            .map(|slot| { let value = builder.ins().stack_load(pointer_type, types::I8, *slot, 0); let zero = builder.ins().iconst(types::I8, 0); builder.ins().icmp(IntCC::NotEqual, value, zero) })
            .ok_or_else(|| format!("Runtime boolean '{name}' was used before it was initialized")),
    }
}

fn emit_object(program: &parser::Program, path: &Path, opt_level: &str) -> Result<(), String> {
    let mut flag_builder = settings::builder();
    let position_independent = if cfg!(target_os = "macos") { "true" } else { "false" };
    flag_builder
        .set("is_pic", position_independent)
        .map_err(|e| e.to_string())?;
    flag_builder
        .set(
            "opt_level",
            match opt_level {
                "0" => "none",
                "1" => "speed",
                "2" => "speed",
                "3" => "speed_and_size",
                _ => "speed",
            },
        )
        .map_err(|e| e.to_string())?;

    let isa_builder = cranelift_native::builder().map_err(|e| e.to_string())?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| e.to_string())?;
    let frontend_config = isa.frontend_config();
    let object_builder =
        ObjectBuilder::new(isa, "ceescript", default_libcall_names()).map_err(|e| e.to_string())?;
    let mut module = ObjectModule::new(object_builder);
    let pointer_type = module.target_config().pointer_type();

    let mut fopen_signature = module.make_signature();
    fopen_signature.params.push(AbiParam::new(pointer_type));
    fopen_signature.params.push(AbiParam::new(pointer_type));
    fopen_signature.returns.push(AbiParam::new(pointer_type));
    let fopen_id = module
        .declare_function("fopen", Linkage::Import, &fopen_signature)
        .map_err(|e| e.to_string())?;

    let mut fputs_signature = module.make_signature();
    fputs_signature.params.push(AbiParam::new(pointer_type));
    fputs_signature.params.push(AbiParam::new(pointer_type));
    fputs_signature.returns.push(AbiParam::new(types::I32));
    let fputs_id = module
        .declare_function("fputs", Linkage::Import, &fputs_signature)
        .map_err(|e| e.to_string())?;

    let mut remove_signature = module.make_signature();
    remove_signature.params.push(AbiParam::new(pointer_type));
    remove_signature.returns.push(AbiParam::new(types::I32));
    let remove_id = module
        .declare_function("remove", Linkage::Import, &remove_signature)
        .map_err(|e| e.to_string())?;

    let mut rename_signature = module.make_signature();
    rename_signature.params.push(AbiParam::new(pointer_type));
    rename_signature.params.push(AbiParam::new(pointer_type));
    rename_signature.returns.push(AbiParam::new(types::I32));
    let rename_id = module
        .declare_function("rename", Linkage::Import, &rename_signature)
        .map_err(|e| e.to_string())?;

    let mut fclose_signature = module.make_signature();
    fclose_signature.params.push(AbiParam::new(pointer_type));
    fclose_signature.returns.push(AbiParam::new(types::I32));
    let fclose_id = module
        .declare_function("fclose", Linkage::Import, &fclose_signature)
        .map_err(|e| e.to_string())?;

    let mut getenv_signature = module.make_signature();
    getenv_signature.params.push(AbiParam::new(pointer_type));
    getenv_signature.returns.push(AbiParam::new(pointer_type));
    let getenv_id = module
        .declare_function("getenv", Linkage::Import, &getenv_signature)
        .map_err(|e| e.to_string())?;

    let long_type = if cfg!(target_os = "windows") {
        types::I32
    } else {
        types::I64
    };
    let mut fseek_signature = module.make_signature();
    fseek_signature.params.push(AbiParam::new(pointer_type));
    fseek_signature.params.push(AbiParam::new(long_type));
    fseek_signature.params.push(AbiParam::new(types::I32));
    fseek_signature.returns.push(AbiParam::new(types::I32));
    let fseek_id = module
        .declare_function("fseek", Linkage::Import, &fseek_signature)
        .map_err(|e| e.to_string())?;

    let mut ftell_signature = module.make_signature();
    ftell_signature.params.push(AbiParam::new(pointer_type));
    ftell_signature.returns.push(AbiParam::new(long_type));
let ftell_id = module
        .declare_function("ftell", Linkage::Import, &ftell_signature)
        .map_err(|e| e.to_string())?;

    let mut calloc_signature = module.make_signature();
    calloc_signature.params.push(AbiParam::new(pointer_type));
    calloc_signature.params.push(AbiParam::new(pointer_type));
    calloc_signature.returns.push(AbiParam::new(pointer_type));
    let calloc_id = module
        .declare_function("calloc", Linkage::Import, &calloc_signature)
        .map_err(|e| e.to_string())?;

    let mut fread_signature = module.make_signature();
    fread_signature.params.push(AbiParam::new(pointer_type));
    fread_signature.params.push(AbiParam::new(pointer_type));
    fread_signature.params.push(AbiParam::new(pointer_type));
    fread_signature.params.push(AbiParam::new(pointer_type));
    fread_signature.returns.push(AbiParam::new(pointer_type));
    let fread_id = module
        .declare_function("fread", Linkage::Import, &fread_signature)
        .map_err(|e| e.to_string())?;

    let mut strlen_signature = module.make_signature();
    strlen_signature.params.push(AbiParam::new(pointer_type));
    strlen_signature.returns.push(AbiParam::new(pointer_type));
    let strlen_id = module
        .declare_function("strlen", Linkage::Import, &strlen_signature)
        .map_err(|e| e.to_string())?;

    let mut memcpy_signature = module.make_signature();
    memcpy_signature.params.push(AbiParam::new(pointer_type));
    memcpy_signature.params.push(AbiParam::new(pointer_type));
    memcpy_signature.params.push(AbiParam::new(pointer_type));
    memcpy_signature.returns.push(AbiParam::new(pointer_type));
    let memcpy_id = module
        .declare_function("memcpy", Linkage::Import, &memcpy_signature)
        .map_err(|e| e.to_string())?;

    let mut stdin_read_signature = module.make_signature();
    stdin_read_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let stdin_read_id = module
        .declare_function("cs_stdin_read", Linkage::Import, &stdin_read_signature)
        .map_err(|e| e.to_string())?;

    let mut print_signature = module.make_signature();
    print_signature.params.push(AbiParam::new(pointer_type));
    print_signature.returns.push(AbiParam::new(types::I32));
    let print_id = module
        .declare_function("cs_print", Linkage::Import, &print_signature)
        .map_err(|e| e.to_string())?;

    let mut stream_write_signature = module.make_signature();
    stream_write_signature
        .params
        .push(AbiParam::new(pointer_type));
    stream_write_signature
        .returns
        .push(AbiParam::new(types::I32));
    let stdout_write_id = module
        .declare_function("cs_stdout_write", Linkage::Import, &stream_write_signature)
        .map_err(|e| e.to_string())?;
    let stderr_write_id = module
        .declare_function("cs_stderr_write", Linkage::Import, &stream_write_signature)
        .map_err(|e| e.to_string())?;

    let mut exit_signature = module.make_signature();
    exit_signature.params.push(AbiParam::new(types::I32));
    let exit_id = module.declare_function("exit", Linkage::Import, &exit_signature)
        .map_err(|e| e.to_string())?;

    let mut free_signature = module.make_signature();
    free_signature.params.push(AbiParam::new(pointer_type));
    let free_id = module
        .declare_function("free", Linkage::Import, &free_signature)
        .map_err(|e| e.to_string())?;
    let mut global_string_set_signature = module.make_signature();
    global_string_set_signature.params.push(AbiParam::new(pointer_type));
    global_string_set_signature.params.push(AbiParam::new(pointer_type));
    let global_string_set_id = module.declare_function("cs_global_set_string", Linkage::Import, &global_string_set_signature)
        .map_err(|e| e.to_string())?;
    let mut global_number_set_signature = module.make_signature();
    global_number_set_signature.params.push(AbiParam::new(pointer_type));
    global_number_set_signature.params.push(AbiParam::new(types::F64));
    let global_number_set_id = module.declare_function("cs_global_set_number", Linkage::Import, &global_number_set_signature)
        .map_err(|e| e.to_string())?;
    let mut global_constant_signature = module.make_signature();
    global_constant_signature.params.push(AbiParam::new(pointer_type));
    let global_constant_id = module.declare_function("cs_global_mark_constant", Linkage::Import, &global_constant_signature)
        .map_err(|e| e.to_string())?;
    let mut global_boolean_set_signature = module.make_signature();
    global_boolean_set_signature.params.push(AbiParam::new(pointer_type));
    global_boolean_set_signature.params.push(AbiParam::new(types::I32));
    let global_boolean_set_id = module.declare_function("cs_global_set_boolean", Linkage::Import, &global_boolean_set_signature)
        .map_err(|e| e.to_string())?;

    let mut sleep_signature = module.make_signature();
    sleep_signature.params.push(AbiParam::new(types::I32));
    #[cfg(target_os = "windows")]
    let sleep_id = module
        .declare_function("Sleep", Linkage::Import, &sleep_signature)
        .map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "windows"))]
    let (sleep_seconds_id, sleep_microseconds_id) = (
        module
            .declare_function("sleep", Linkage::Import, &sleep_signature)
            .map_err(|e| e.to_string())?,
        module
            .declare_function("usleep", Linkage::Import, &sleep_signature)
            .map_err(|e| e.to_string())?,
    );

    let mut env_set_signature = module.make_signature();
    env_set_signature.params.push(AbiParam::new(pointer_type));
    env_set_signature.params.push(AbiParam::new(pointer_type));
    #[cfg(not(target_os = "windows"))]
    env_set_signature.params.push(AbiParam::new(types::I32));
    env_set_signature.returns.push(AbiParam::new(types::I32));
    #[cfg(target_os = "windows")]
    let env_set_id = module
        .declare_function("_putenv_s", Linkage::Import, &env_set_signature)
        .map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "windows"))]
    let env_set_id = module
        .declare_function("setenv", Linkage::Import, &env_set_signature)
        .map_err(|e| e.to_string())?;

    let mut env_remove_signature = module.make_signature();
    env_remove_signature
        .params
        .push(AbiParam::new(pointer_type));
    #[cfg(target_os = "windows")]
    env_remove_signature
        .params
        .push(AbiParam::new(pointer_type));
    env_remove_signature.returns.push(AbiParam::new(types::I32));
    #[cfg(target_os = "windows")]
    let env_remove_id = module
        .declare_function("_putenv_s", Linkage::Import, &env_remove_signature)
        .map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "windows"))]
    let env_remove_id = module
        .declare_function("unsetenv", Linkage::Import, &env_remove_signature)
        .map_err(|e| e.to_string())?;

    let mut process_start_args_signature = module.make_signature();
    process_start_args_signature.params.push(AbiParam::new(pointer_type));
    process_start_args_signature.params.push(AbiParam::new(pointer_type));
    process_start_args_signature.params.push(AbiParam::new(types::I32));
    process_start_args_signature.returns.push(AbiParam::new(pointer_type));
    let process_start_args_id = module.declare_function(
        "cs_process_start_with_args", Linkage::Import, &process_start_args_signature,
    ).map_err(|e| e.to_string())?;

    let mut process_handle_signature = module.make_signature();
    process_handle_signature
        .params
        .push(AbiParam::new(pointer_type));
    process_handle_signature
        .returns
        .push(AbiParam::new(types::I32));
    let process_wait_id = module
        .declare_function(
            "cs_process_wait",
            Linkage::Import,
            &process_handle_signature,
        )
        .map_err(|e| e.to_string())?;
    let process_kill_id = module
        .declare_function(
            "cs_process_kill",
            Linkage::Import,
            &process_handle_signature,
        )
        .map_err(|e| e.to_string())?;

    let mut tcp_connect_signature = module.make_signature();
    tcp_connect_signature
        .params
        .push(AbiParam::new(pointer_type));
    tcp_connect_signature.params.push(AbiParam::new(types::I32));
    tcp_connect_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let tcp_connect_id = module
        .declare_function("cs_tcp_connect", Linkage::Import, &tcp_connect_signature)
        .map_err(|e| e.to_string())?;

    let mut tcp_send_signature = module.make_signature();
    tcp_send_signature.params.push(AbiParam::new(pointer_type));
    tcp_send_signature.params.push(AbiParam::new(pointer_type));
    tcp_send_signature.returns.push(AbiParam::new(types::I32));
    let tcp_send_id = module
        .declare_function("cs_tcp_send", Linkage::Import, &tcp_send_signature)
        .map_err(|e| e.to_string())?;

    let mut tcp_receive_signature = module.make_signature();
    tcp_receive_signature
        .params
        .push(AbiParam::new(pointer_type));
    tcp_receive_signature.params.push(AbiParam::new(types::I32));
    tcp_receive_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let tcp_receive_id = module
        .declare_function("cs_tcp_receive", Linkage::Import, &tcp_receive_signature)
        .map_err(|e| e.to_string())?;

    let mut tcp_close_signature = module.make_signature();
    tcp_close_signature.params.push(AbiParam::new(pointer_type));
    tcp_close_signature.returns.push(AbiParam::new(types::I32));
    let tcp_close_id = module
        .declare_function("cs_tcp_close", Linkage::Import, &tcp_close_signature)
        .map_err(|e| e.to_string())?;

    let mut udp_open_signature = module.make_signature();
    udp_open_signature.params.push(AbiParam::new(types::I32));
    udp_open_signature.returns.push(AbiParam::new(pointer_type));
    let udp_open_id = module
        .declare_function("cs_udp_open", Linkage::Import, &udp_open_signature)
        .map_err(|e| e.to_string())?;

    let mut udp_send_signature = module.make_signature();
    udp_send_signature.params.push(AbiParam::new(pointer_type));
    udp_send_signature.params.push(AbiParam::new(pointer_type));
    udp_send_signature.params.push(AbiParam::new(pointer_type));
    udp_send_signature.params.push(AbiParam::new(types::I32));
    udp_send_signature.returns.push(AbiParam::new(types::I32));
    let udp_send_id = module
        .declare_function("cs_udp_send", Linkage::Import, &udp_send_signature)
        .map_err(|e| e.to_string())?;

    let mut udp_receive_signature = module.make_signature();
    udp_receive_signature
        .params
        .push(AbiParam::new(pointer_type));
    udp_receive_signature.params.push(AbiParam::new(types::I32));
    udp_receive_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let udp_receive_id = module
        .declare_function("cs_udp_receive", Linkage::Import, &udp_receive_signature)
        .map_err(|e| e.to_string())?;

    let mut secure_random_signature = module.make_signature();
    secure_random_signature
        .params
        .push(AbiParam::new(types::I32));
    secure_random_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let secure_random_id = module
        .declare_function(
            "cs_random_secure",
            Linkage::Import,
            &secure_random_signature,
        )
        .map_err(|e| e.to_string())?;

    let unicode_console_signature = module.make_signature();
    let unicode_console_id = module
        .declare_function("cs_init_unicode_console", Linkage::Import, &unicode_console_signature)
        .map_err(|e| e.to_string())?;

    let mut main_signature = module.make_signature();
    main_signature.params.push(AbiParam::new(types::I32));
    main_signature.params.push(AbiParam::new(pointer_type));
    main_signature.returns.push(AbiParam::new(types::I32));
    let main_id = module
        .declare_function("main", Linkage::Export, &main_signature)
        .map_err(|e| e.to_string())?;
    let mut function = cranelift_codegen::ir::Function::with_name_signature(
        UserFuncName::user(0, 0),
        main_signature,
    );

    {
        let mut context = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut function, &mut context);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let argc = builder.block_params(entry)[0];
        let argv = builder.block_params(entry)[1];
        builder.seal_block(entry);

        let unicode_console_ref = module.declare_func_in_func(unicode_console_id, builder.func);
        builder.ins().call(unicode_console_ref, &[]);
        let runtime_init_signature = module.make_signature();
        let runtime_init_id = module.declare_function("cs_runtime_initialize", Linkage::Import, &runtime_init_signature)
            .map_err(|e| e.to_string())?;
        let runtime_init_ref = module.declare_func_in_func(runtime_init_id, builder.func);
        builder.ins().call(runtime_init_ref, &[]);
        let mut runtime_args_signature = module.make_signature();
        runtime_args_signature.params.push(AbiParam::new(types::I32));
        runtime_args_signature.params.push(AbiParam::new(pointer_type));
        let runtime_args_id = module.declare_function("cs_runtime_set_arguments", Linkage::Import, &runtime_args_signature)
            .map_err(|e| e.to_string())?;
        let runtime_args_ref = module.declare_func_in_func(runtime_args_id, builder.func);
        builder.ins().call(runtime_args_ref, &[argc, argv]);

        let mut variables = HashMap::<String, Value>::new();
        let mut constants = HashSet::<String>::new();
        let mut file_actions = Vec::new();
        let functions = collect_functions(&program.statements, &variables)?;
        let mut top_level_return = None;
        APPLICATION_EXIT_CODE.with(|exit_code| exit_code.set(None));
        // Lower mutable top-level scalar assignments into runtime actions.
        let exit_code = {
            let _runtime_program = RuntimeBranchGuard::enter();
            match execute_statements(
                &program.statements,
                &mut variables,
                &mut constants,
                &functions,
                &mut file_actions,
                false,
                &mut top_level_return,
            )? {
                ExecutionFlow::Continue | ExecutionFlow::RuntimeExit => 0,
                ExecutionFlow::Exit(code) | ExecutionFlow::ExitApp(code) => code,
                ExecutionFlow::FunctionExit => {
                    return Err("Function control flow escaped its function".into());
                }
                ExecutionFlow::Break => return Err("break can only be used inside a loop".into()),
                ExecutionFlow::ContinueLoop => {
                    return Err("continue can only be used inside a loop".into());
                }
            }
        };
        let mut runtime_strings = HashMap::<String, StackSlot>::new();
        let mut runtime_booleans = HashMap::<String, StackSlot>::new();
        let mut runtime_numbers = HashMap::<String, StackSlot>::new();
        let mut process_handles = HashMap::<String, IrValue>::new();
        let mut network_handles = HashMap::<String, IrValue>::new();
        let mut runtime_branch_blocks = HashMap::<usize, (Block, Block, Block)>::new();
        let mut runtime_loop_blocks = HashMap::<usize, (Block, Block, Block)>::new();
        for action in &file_actions {
            match action {
                CompiledAction::BranchIfFalse { id, .. } => { runtime_branch_blocks.insert(*id, (builder.create_block(), builder.create_block(), builder.create_block())); }
                CompiledAction::LoopBegin { id, .. } => { runtime_loop_blocks.insert(*id, (builder.create_block(), builder.create_block(), builder.create_block())); }
                _ => {}
            }
        }
        for (index, action) in file_actions.iter().enumerate() {
            let declare_string = |label: &str,
                                  value: &str,
                                  module: &mut ObjectModule,
                                  builder: &mut FunctionBuilder|
             -> Result<cranelift_codegen::ir::Value, String> {
                let data_id = module
                    .declare_data(
                        &format!("ceescript_file_{label}_{index}"),
                        Linkage::Local,
                        false,
                        false,
                    )
                    .map_err(|e| e.to_string())?;
                let mut data = cranelift_module::DataDescription::new();
                let mut bytes = value.as_bytes().to_vec();
                bytes.push(0);
                data.define(bytes.into_boxed_slice());
                module
                    .define_data(data_id, &data)
                    .map_err(|e| e.to_string())?;
                let global = module.declare_data_in_func(data_id, builder.func);
                Ok(builder.ins().symbol_value(pointer_type, global))
            };
            let call_result = match action {
                CompiledAction::ExitRuntime { code } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_number(
                        code, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let minimum = builder.ins().f64const(i32::MIN as f64);
                    let maximum = builder.ins().f64const(i32::MAX as f64);
                    let above_minimum = builder.ins().fcmp(FloatCC::GreaterThanOrEqual, value, minimum);
                    let below_maximum = builder.ins().fcmp(FloatCC::LessThanOrEqual, value, maximum);
                    let in_range = builder.ins().band(above_minimum, below_maximum);
                    let converted = builder.ins().fcvt_to_sint_sat(types::I32, value);
                    let round_trip = builder.ins().fcvt_from_sint(types::F64, converted);
                    let whole_number = builder.ins().fcmp(FloatCC::Equal, value, round_trip);
                    let valid = builder.ins().band(in_range, whole_number);
                    let invalid = builder.ins().bnot(valid);
                    emit_return_if(&mut builder, invalid);
                    builder.ins().return_(&[converted]);
                    let unreachable = builder.create_block();
                    builder.switch_to_block(unreachable);
                    builder.seal_block(unreachable);
                    None
                }
                CompiledAction::Print { contents } => {
                    let address = declare_string("print", contents, &mut module, &mut builder)?;
                    let print_ref = module.declare_func_in_func(print_id, builder.func);
                    builder.ins().call(print_ref, &[address]);
                    None
                }
                CompiledAction::PrintRuntimeString { source } => {
                    let (address, should_free) = if let RuntimeStringSource::Variable(name) = source
                    {
                        (
                            builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?, 0),
                            false,
                        )
                    } else {
                        let imports = RuntimeImports {
                            fopen: fopen_id,
                            fclose: fclose_id,
                            getenv: getenv_id,
                            fseek: fseek_id,
                            ftell: ftell_id,
                            calloc: calloc_id,
                            fread: fread_id,
                            strlen: strlen_id,
                            memcpy: memcpy_id,
                            stdin_read: stdin_read_id,
                            tcp_receive: tcp_receive_id,
                            udp_receive: udp_receive_id,
                            secure_random: secure_random_id,
                        };
                        emit_runtime_string_source(
                            source,
                            index,
                            &mut module,
                            &mut builder,
                            pointer_type,
                            long_type,
                            &imports,
                            argc,
                            argv,
                            &runtime_strings,
                            &runtime_numbers,
                            &network_handles,
                        )?
                    };
                    let print_ref = module.declare_func_in_func(print_id, builder.func);
                    builder.ins().call(print_ref, &[address]);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[address]);
                    }
                    None
                }
                CompiledAction::LoadRuntimeNumber { name, source, global } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_number(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let slot = *runtime_numbers.entry(name.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3)));
                    builder.ins().stack_store(pointer_type, value, slot, 0);
                    if *global {
                        let global_name = name.strip_prefix("\0fileprivate:").unwrap_or(name);
                        let name_address = declare_string("global_name", global_name, &mut module, &mut builder)?;
                        let setter = module.declare_func_in_func(global_number_set_id, builder.func);
                        builder.ins().call(setter, &[name_address, value]);
                    }
                    None
                }
                CompiledAction::PrintRuntimeNumber { source } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_number(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(pointer_type));
                    let function = module.declare_function("cs_number_to_string", Linkage::Import, &signature)
                        .map_err(|e| e.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[value]);
                    let address = builder.inst_results(call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, address, null_pointer);
                    emit_return_if(&mut builder, failed);
                    let print_ref = module.declare_func_in_func(print_id, builder.func);
                    builder.ins().call(print_ref, &[address]);
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    builder.ins().call(free_ref, &[address]);
                    None
                }
                CompiledAction::GlobalConstant { name } => {
                    let global_name = name.strip_prefix("\0fileprivate:").unwrap_or(name);
                    let name_address = declare_string("global_constant_name", global_name, &mut module, &mut builder)?;
                    let marker = module.declare_func_in_func(global_constant_id, builder.func);
                    builder.ins().call(marker, &[name_address]);
                    None
                }
                CompiledAction::LoadRuntimeBoolean { name, source, global } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_boolean(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_booleans, &runtime_numbers, &network_handles,
                    )?;
                    let slot = *runtime_booleans.entry(name.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0)));
                    let one = builder.ins().iconst(types::I8, 1);
                    let zero = builder.ins().iconst(types::I8, 0);
                    let stored = builder.ins().select(value, one, zero);
                    builder.ins().stack_store(pointer_type, stored, slot, 0);
                    if *global {
                        let global_name = name.strip_prefix("\0fileprivate:").unwrap_or(name);
                        let name_address = declare_string("global_name", global_name, &mut module, &mut builder)?;
                        let setter = module.declare_func_in_func(global_boolean_set_id, builder.func);
                        let one32 = builder.ins().iconst(types::I32, 1);
                        let zero32 = builder.ins().iconst(types::I32, 0);
                        let boolean_value = builder.ins().select(value, one32, zero32);
                        builder.ins().call(setter, &[name_address, boolean_value]);
                    }
                    let true_address = declare_string("boolean_true", "true", &mut module, &mut builder)?;
                    let false_address = declare_string("boolean_false", "false", &mut module, &mut builder)?;
                    let text_address = builder.ins().select(value, true_address, false_address);
                    let text_slot = *runtime_strings.entry(name.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8)));
                    builder.ins().stack_store(pointer_type, text_address, text_slot, 0);
                    None
                }
                CompiledAction::PrintRuntimeBoolean { source } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_boolean(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_booleans, &runtime_numbers, &network_handles,
                    )?;
                    let true_address = declare_string("boolean_true", "true", &mut module, &mut builder)?;
                    let false_address = declare_string("boolean_false", "false", &mut module, &mut builder)?;
                    let text_address = builder.ins().select(value, true_address, false_address);
                    let print_ref = module.declare_func_in_func(print_id, builder.func);
                    builder.ins().call(print_ref, &[text_address]);
                    None
                }
                CompiledAction::LoopBegin { id, condition } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let (header, body, exit) = runtime_loop_blocks[id];
                    builder.ins().jump(header, &[]);
                    builder.switch_to_block(header);
                    let value = emit_runtime_boolean(condition, index, &mut module, &mut builder,
                        pointer_type, long_type, &imports, argc, argv, &runtime_strings,
                        &runtime_booleans, &runtime_numbers, &network_handles)?;
                    builder.ins().brif(value, body, &[], exit, &[]);
                    builder.switch_to_block(body);
                    None
                }
                CompiledAction::LoopEnd { id } => {
                    let (header, body, exit) = runtime_loop_blocks[id];
                    builder.ins().jump(header, &[]);
                    builder.switch_to_block(exit);
                    builder.seal_block(header);
                    builder.seal_block(body);
                    builder.seal_block(exit);
                    None
                }
                CompiledAction::LoopBreak { id } => {
                    let (_, _, exit) = runtime_loop_blocks[id];
                    builder.ins().jump(exit, &[]);
                    let unreachable = builder.create_block();
                    builder.switch_to_block(unreachable);
                    builder.seal_block(unreachable);
                    None
                }
                CompiledAction::LoopContinue { id } => {
                    let (header, _, _) = runtime_loop_blocks[id];
                    builder.ins().jump(header, &[]);
                    let unreachable = builder.create_block();
                    builder.switch_to_block(unreachable);
                    builder.seal_block(unreachable);
                    None
                }
                CompiledAction::BranchIfFalse { id, condition } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let value = emit_runtime_boolean(
                        condition, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_booleans, &runtime_numbers, &network_handles,
                    )?;
                    let (then_block, else_block, _) = runtime_branch_blocks[id];
                    builder.ins().brif(value, then_block, &[], else_block, &[]);
                    builder.switch_to_block(then_block);
                    None
                }
                CompiledAction::BranchElse { id } => {
                    let (_, else_block, end_block) = runtime_branch_blocks[id];
                    builder.ins().jump(end_block, &[]);
                    builder.switch_to_block(else_block);
                    None
                }
                CompiledAction::BranchEnd { id } => {
                    let (_, _, end_block) = runtime_branch_blocks[id];
                    builder.ins().jump(end_block, &[]);
                    builder.switch_to_block(end_block);
                    None
                }
                CompiledAction::ArraySplice { array_variable, result_variable, start, delete_count, inserted } => {
                    let array_slot = *runtime_strings.get(array_variable)
                        .ok_or_else(|| format!("Runtime array '{array_variable}' was used before it was initialized"))?;
                    let array_address = builder.ins().stack_load(pointer_type, pointer_type, array_slot, 0);
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let start_value = match start {
                        RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                        RuntimeNumberOperand::Runtime(value) => emit_runtime_number(value, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?,
                    };
                    let delete_value = match delete_count {
                        RuntimeNumberOperand::Static(value) => builder.ins().f64const(*value),
                        RuntimeNumberOperand::Runtime(value) => emit_runtime_number(value, index + 1, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?,
                    };
                    let (inserted_address, owned_inserted) = emit_process_argument_array(
                        inserted, index + 2, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let updated_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8));
                    let updated_address = builder.ins().stack_addr(pointer_type, updated_slot, 0);
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(types::F64));
                    signature.params.push(AbiParam::new(types::F64));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.returns.push(AbiParam::new(pointer_type));
                    let function = module.declare_function("cs_array_splice", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let count = builder.ins().iconst(pointer_type, inserted.len() as i64);
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[array_address, start_value, delete_value, inserted_address, count, updated_address]);
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    builder.ins().call(free_ref, &[inserted_address]);
                    for address in owned_inserted { builder.ins().call(free_ref, &[address]); }
                    let removed = builder.inst_results(call)[0];
                    let null = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, removed, null);
                    emit_return_if(&mut builder, failed);
                    let updated = builder.ins().stack_load(pointer_type, pointer_type, updated_slot, 0);
                    let update_failed = builder.ins().icmp(IntCC::Equal, updated, null);
                    emit_return_if(&mut builder, update_failed);
                    builder.ins().stack_store(pointer_type, updated, array_slot, 0);
                    let result_slot = *runtime_strings.entry(result_variable.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8)));
                    builder.ins().stack_store(pointer_type, removed, result_slot, 0);
                    None
                }
                CompiledAction::ArrayRemove { array_variable, result_variable, from_start } => {
                    let array_slot = *runtime_strings.get(array_variable)
                        .ok_or_else(|| format!("Runtime array '{array_variable}' was used before it was initialized"))?;
                    let updated_slot = builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8));
                    let updated_address = builder.ins().stack_addr(pointer_type, updated_slot, 0);
                    let array_address = builder.ins().stack_load(pointer_type, pointer_type, array_slot, 0);
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(types::I32));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.returns.push(AbiParam::new(pointer_type));
                    let function = module.declare_function("cs_array_remove", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let from_start = builder.ins().iconst(types::I32, i64::from(*from_start));
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[array_address, from_start, updated_address]);
                    let removed = builder.inst_results(call)[0];
                    let null = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, removed, null);
                    emit_return_if(&mut builder, failed);
                    let updated = builder.ins().stack_load(pointer_type, pointer_type, updated_slot, 0);
                    let update_failed = builder.ins().icmp(IntCC::Equal, updated, null);
                    emit_return_if(&mut builder, update_failed);
                    builder.ins().stack_store(pointer_type, updated, array_slot, 0);
                    let result_slot = *runtime_strings.entry(result_variable.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8)));
                    builder.ins().stack_store(pointer_type, removed, result_slot, 0);
                    None
                }
                CompiledAction::LoadRuntimeString { name, source, global } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id,
                        fclose: fclose_id,
                        getenv: getenv_id,
                        fseek: fseek_id,
                        ftell: ftell_id,
                        calloc: calloc_id,
                        fread: fread_id,
                        strlen: strlen_id,
                        memcpy: memcpy_id,
                        stdin_read: stdin_read_id,
                        tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id,
                        secure_random: secure_random_id,
                    };
                    let (address, _owned) = emit_runtime_string_source(
                        source,
                        index,
                        &mut module,
                        &mut builder,
                        pointer_type,
                        long_type,
                        &imports,
                        argc,
                        argv,
                        &runtime_strings,
                        &runtime_numbers,
                        &network_handles,
                    )?;
                    let slot = *runtime_strings.entry(name.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, pointer_type.bytes(), pointer_type.bytes().trailing_zeros() as u8)));
                    builder.ins().stack_store(pointer_type, address, slot, 0);
                    if *global {
                        let global_name = name.strip_prefix("\0fileprivate:").unwrap_or(name);
                        let name_address = declare_string("global_name", global_name, &mut module, &mut builder)?;
                        let setter = module.declare_func_in_func(global_string_set_id, builder.func);
                        builder.ins().call(setter, &[name_address, address]);
                    }
                    None
                }
                CompiledAction::RaiseError { message } => {
                    let (address, should_free) = match message {
                        StringOperand::Static(value) => (declare_string("error_message", value, &mut module, &mut builder)?, false),
                        StringOperand::Runtime(RuntimeStringSource::Variable(name)) => (
                            builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| format!("Runtime string '{name}' was used before it was initialized"))?, 0), false),
                        StringOperand::Runtime(source) => {
                            let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                            emit_runtime_string_source(source, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?
                        }
                    };
                    let write_ref = module.declare_func_in_func(stderr_write_id, builder.func);
                    builder.ins().call(write_ref, &[address]);
                    if should_free { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[address]); }
                    let newline = declare_string("error_newline", "\n", &mut module, &mut builder)?;
                    builder.ins().call(write_ref, &[newline]);
                    let exit_ref = module.declare_func_in_func(exit_id, builder.func);
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().call(exit_ref, &[code]);
                    None
                }
                CompiledAction::StreamWrite { stream, contents } => {
                    let (address, should_free) = match contents {
                        StringOperand::Static(value) => (
                            declare_string("stream_contents", value, &mut module, &mut builder)?,
                            false,
                        ),
                        StringOperand::Runtime(RuntimeStringSource::Variable(name)) => (
                            builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?, 0),
                            false,
                        ),
                        StringOperand::Runtime(source) => {
                            let imports = RuntimeImports {
                                fopen: fopen_id,
                                fclose: fclose_id,
                                getenv: getenv_id,
                                fseek: fseek_id,
                                ftell: ftell_id,
                                calloc: calloc_id,
                                fread: fread_id,
                                strlen: strlen_id,
                                memcpy: memcpy_id,
                                udp_receive: udp_receive_id,
                                secure_random: secure_random_id,
                                tcp_receive: tcp_receive_id,
                                stdin_read: stdin_read_id,
                            };
                            emit_runtime_string_source(
                                source,
                                index,
                                &mut module,
                                &mut builder,
                                pointer_type,
                                long_type,
                                &imports,
                                argc,
                                argv,
                                &runtime_strings,
                                &runtime_numbers,
                                &network_handles,
                            )?
                        }
                    };
                    let write_id = match stream {
                        StreamKind::Stdout => stdout_write_id,
StreamKind::Stderr => stderr_write_id,
                    };
                    let write_ref = module.declare_func_in_func(write_id, builder.func);
                    let write_call = builder.ins().call(write_ref, &[address]);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[address]);
                    }
                    Some(write_call)
                }
                CompiledAction::Write {
                    path,
                    contents,
                    mode,
                } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
                    let mode_text = match mode {
                        parser::WriteMode::Overwrite => "w",
                        parser::WriteMode::Append => "a",
                    };
                    let mode_address =
                        declare_string("mode", mode_text, &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let handle_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    let handle = builder.inst_results(handle_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    let failed_block = builder.create_block();
                    let write_block = builder.create_block();
                    builder
                        .ins()
                        .brif(failed, failed_block, &[], write_block, &[]);
                    builder.switch_to_block(failed_block);
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().return_(&[code]);
                    builder.seal_block(failed_block);
                    builder.switch_to_block(write_block);
                    builder.seal_block(write_block);
                    let content_address =
                        declare_string("contents", contents, &mut module, &mut builder)?;
                    let fputs_ref = module.declare_func_in_func(fputs_id, builder.func);
                    let write_call = builder.ins().call(fputs_ref, &[content_address, handle]);
                    let write_result = builder.inst_results(write_call)[0];
                    let write_failed =
                        builder
                            .ins()
                            .icmp_imm_s(IntCC::SignedLessThan, write_result, 0);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    let close_call = builder.ins().call(fclose_ref, &[handle]);
                    let close_result = builder.inst_results(close_call)[0];
                    let close_failed = builder.ins().icmp_imm_s(IntCC::NotEqual, close_result, 0);
                    emit_return_if(&mut builder, write_failed);
                    emit_return_if(&mut builder, close_failed);
                    None
                }
                CompiledAction::WriteRuntimeString { path, source, mode } => {
                    let (path_address, path_should_free) = match path {
                        StringOperand::Static(value) => (
                            declare_string("runtime_write_path", value, &mut module, &mut builder)?,
                            false,
                        ),
                        StringOperand::Runtime(source) => {
                            let imports = RuntimeImports {
                                fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                                ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                                memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                                udp_receive: udp_receive_id, secure_random: secure_random_id,
                            };
                            emit_runtime_string_source(
                                source, index, &mut module, &mut builder, pointer_type, long_type,
                                &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                            )?
                        }
                    };
                    let mode_text = match mode {
                        parser::WriteMode::Overwrite => "w",
                        parser::WriteMode::Append => "a",
                    };
                    let mode_address =
                        declare_string("runtime_write_mode", mode_text, &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let open_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    if path_should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[path_address]);
                    }
                    let handle = builder.inst_results(open_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let open_failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    emit_return_if(&mut builder, open_failed);
                    let (contents_address, should_free) =
                        if let RuntimeStringSource::Variable(name) = source {
                            (
                                builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| {
                                    format!(
                                        "Runtime string '{name}' was used before it was initialized"
                                    )
                                })?, 0),
                                false,
                            )
                        } else {
                            let imports = RuntimeImports {
                                fopen: fopen_id,
                                fclose: fclose_id,
                                getenv: getenv_id,
                                fseek: fseek_id,
                                ftell: ftell_id,
                                calloc: calloc_id,
                                fread: fread_id,
                                strlen: strlen_id,
                                memcpy: memcpy_id,
                                stdin_read: stdin_read_id,
                                tcp_receive: tcp_receive_id,
                                udp_receive: udp_receive_id,
                                secure_random: secure_random_id,
                            };
                            emit_runtime_string_source(
                                source,
                                index,
                                &mut module,
                                &mut builder,
                                pointer_type,
                                long_type,
                                &imports,
                                argc,
                                argv,
                                &runtime_strings,
                                &runtime_numbers,
                                &network_handles,
                            )?
                        };
                    let fputs_ref = module.declare_func_in_func(fputs_id, builder.func);
                    let write_call = builder.ins().call(fputs_ref, &[contents_address, handle]);
                    let write_result = builder.inst_results(write_call)[0];
                    let write_failed =
                        builder
                            .ins()
                            .icmp_imm_s(IntCC::SignedLessThan, write_result, 0);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    let close_call = builder.ins().call(fclose_ref, &[handle]);
                    let close_result = builder.inst_results(close_call)[0];
                    let close_failed = builder.ins().icmp_imm_s(IntCC::NotEqual, close_result, 0);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[contents_address]);
                    }
                    emit_return_if(&mut builder, write_failed);
                    emit_return_if(&mut builder, close_failed);
                    None
                }
                CompiledAction::Create { path } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
                    let mode_address = declare_string("mode", "wx", &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let handle_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    let handle = builder.inst_results(handle_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    let failed_block = builder.create_block();
                    let success_block = builder.create_block();
                    builder
                        .ins()
                        .brif(failed, failed_block, &[], success_block, &[]);
                    builder.switch_to_block(failed_block);
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().return_(&[code]);
                    builder.seal_block(failed_block);
                    builder.switch_to_block(success_block);
                    builder.seal_block(success_block);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    builder.ins().call(fclose_ref, &[handle]);
                    None
                }
                CompiledAction::Delete { path } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
                    let remove_ref = module.declare_func_in_func(remove_id, builder.func);
                    Some(builder.ins().call(remove_ref, &[path_address]))
                }
                CompiledAction::CreateRuntime { path } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (path_address, should_free) = emit_runtime_string_source(path, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let mode_address = declare_string("mode", "wx", &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let handle_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    let handle = builder.inst_results(handle_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    let failed_block = builder.create_block();
                    let success_block = builder.create_block();
                    builder.ins().brif(failed, failed_block, &[], success_block, &[]);
                    builder.switch_to_block(failed_block);
                    if should_free { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[path_address]); }
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().return_(&[code]);
                    builder.seal_block(failed_block);
                    builder.switch_to_block(success_block);
                    builder.seal_block(success_block);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    builder.ins().call(fclose_ref, &[handle]);
                    if should_free { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[path_address]); }
                    None
                }
                CompiledAction::DeleteRuntime { path } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (path_address, should_free) = emit_runtime_string_source(path, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let remove_ref = module.declare_func_in_func(remove_id, builder.func);
                    let result = builder.ins().call(remove_ref, &[path_address]);
                    if should_free { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[path_address]); }
                    Some(result)
                }
                CompiledAction::RenameRuntime { source, destination } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (source_address, free_source) = emit_runtime_string_source(source, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let (destination_address, free_destination) = emit_runtime_string_source(destination, index + 1, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let rename_ref = module.declare_func_in_func(rename_id, builder.func);
                    let result = builder.ins().call(rename_ref, &[source_address, destination_address]);
                    if free_source { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[source_address]); }
                    if free_destination { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[destination_address]); }
                    Some(result)
                }
                CompiledAction::Rename {
                    source,
                    destination,
                } => {
                    let source_address =
                        declare_string("source", source, &mut module, &mut builder)?;
                    let destination_address =
                        declare_string("destination", destination, &mut module, &mut builder)?;
                    let rename_ref = module.declare_func_in_func(rename_id, builder.func);
                    Some(
                        builder
                            .ins()
                            .call(rename_ref, &[source_address, destination_address]),
                    )
                }
                CompiledAction::Sleep { milliseconds } => {
                    #[cfg(target_os = "windows")]
                    {
                        let duration = builder.ins().iconst(types::I32, *milliseconds as i64);
                        let sleep_ref = module.declare_func_in_func(sleep_id, builder.func);
                        builder.ins().call(sleep_ref, &[duration]);
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let seconds = *milliseconds / 1000;
                        let microseconds = (*milliseconds % 1000) * 1000;
                        if seconds > 0 {
                            let duration = builder.ins().iconst(types::I32, seconds as i64);
                            let sleep_ref = module.declare_func_in_func(sleep_seconds_id, builder.func);
                            builder.ins().call(sleep_ref, &[duration]);
                        }
                        if microseconds > 0 {
                            let duration = builder.ins().iconst(types::I32, microseconds as i64);
                            let sleep_ref = module.declare_func_in_func(sleep_microseconds_id, builder.func);
                            builder.ins().call(sleep_ref, &[duration]);
                        }
                    }
                    None
                }
                CompiledAction::SleepRuntime { milliseconds } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let value = emit_runtime_number(milliseconds, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(types::I32));
                    let function = module.declare_function("cs_sleep_milliseconds", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    Some(builder.ins().call(function_ref, &[value]))
                }
                CompiledAction::EnvironmentSet { name, value } => {
                    let name_address =
                        declare_string("environment_name", name, &mut module, &mut builder)?;
                    let value_address =
                        declare_string("environment_value", value, &mut module, &mut builder)?;
                    let env_ref = module.declare_func_in_func(env_set_id, builder.func);
                    #[cfg(target_os = "windows")]
                    {
                        Some(builder.ins().call(env_ref, &[name_address, value_address]))
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let overwrite = builder.ins().iconst(types::I32, 1);
                        Some(
                            builder
                                .ins()
                                .call(env_ref, &[name_address, value_address, overwrite]),
                        )
                    }
                }
                CompiledAction::EnvironmentSetRuntime { name, value } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let mut owned = Vec::new();
                    let mut emit_operand = |operand: &StringOperand, index: usize, module: &mut ObjectModule, builder: &mut FunctionBuilder| -> Result<IrValue, String> {
                        match operand {
                            StringOperand::Static(value) => declare_runtime_string(module, builder, pointer_type, "environment_value", index, value),
                            StringOperand::Runtime(source) => {
                                let (address, should_free) = emit_runtime_string_source(source, index, module, builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                                if should_free { owned.push(address); }
                                Ok(address)
                            }
                        }
                    };
                    let name_address = emit_operand(name, index * 2, &mut module, &mut builder)?;
                    let value_address = emit_operand(value, index * 2 + 1, &mut module, &mut builder)?;
                    let env_ref = module.declare_func_in_func(env_set_id, builder.func);
                    #[cfg(target_os = "windows")]
                    let call = builder.ins().call(env_ref, &[name_address, value_address]);
                    #[cfg(not(target_os = "windows"))]
                    let call = {
                        let overwrite = builder.ins().iconst(types::I32, 1);
                        builder.ins().call(env_ref, &[name_address, value_address, overwrite])
                    };
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    for address in owned { builder.ins().call(free_ref, &[address]); }
                    Some(call)
                }
                CompiledAction::EnvironmentRemoveRuntime { name } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (name_address, should_free) = match name {
                        StringOperand::Static(value) => (declare_runtime_string(&mut module, &mut builder, pointer_type, "environment_name", index, value)?, false),
                        StringOperand::Runtime(source) => emit_runtime_string_source(source, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?,
                    };
                    let env_ref = module.declare_func_in_func(env_remove_id, builder.func);
                    #[cfg(target_os = "windows")]
                    let call = {
                        let empty = declare_runtime_string(&mut module, &mut builder, pointer_type, "environment_empty", index, "")?;
                        builder.ins().call(env_ref, &[name_address, empty])
                    };
                    #[cfg(not(target_os = "windows"))]
                    let call = builder.ins().call(env_ref, &[name_address]);
                    if should_free { let free_ref = module.declare_func_in_func(free_id, builder.func); builder.ins().call(free_ref, &[name_address]); }
                    Some(call)
                }
                CompiledAction::EnvironmentRemove { name } => {
                    let name_address =
                        declare_string("environment_name", name, &mut module, &mut builder)?;
                    let env_ref = module.declare_func_in_func(env_remove_id, builder.func);
                    #[cfg(target_os = "windows")]
                    {
                        let empty =
                            declare_string("environment_empty", "", &mut module, &mut builder)?;
                        Some(builder.ins().call(env_ref, &[name_address, empty]))
                    }
                    #[cfg(not(target_os = "windows"))]
                    Some(builder.ins().call(env_ref, &[name_address]))
                }
                CompiledAction::UdpOpen { variable, port } => {
                    let port = builder.ins().iconst(types::I32, *port as i64);
                    let open_ref = module.declare_func_in_func(udp_open_id, builder.func);
                    let open_call = builder.ins().call(open_ref, &[port]);
                    let handle = builder.inst_results(open_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    network_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::UdpOpenRuntime { variable, port } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let port = emit_runtime_number(port, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(pointer_type));
                    let function = module.declare_function("cs_udp_open_dynamic", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[port]);
                    let handle = builder.inst_results(call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    network_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::UdpSendRuntime { variable, contents, host, port } => {
                    let handle = *network_handles.get(variable).ok_or_else(|| format!("UDP socket '{variable}' was used before it was opened"))?;
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (contents_address, contents_should_free) = match contents {
                        StringOperand::Static(value) => (declare_string("udp_send_data", value, &mut module, &mut builder)?, false),
                        StringOperand::Runtime(source) => emit_runtime_string_source(source, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?,
                    };
                    let (host_address, host_should_free) = emit_runtime_string_source(host, index + 1, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let port = emit_runtime_number(port, index + 2, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(types::I32));
                    let function = module.declare_function("cs_udp_send_dynamic", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[handle, contents_address, host_address, port]);
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    if contents_should_free { builder.ins().call(free_ref, &[contents_address]); }
                    if host_should_free { builder.ins().call(free_ref, &[host_address]); }
                    Some(call)
                }
                CompiledAction::UdpSend {
                    variable,
                    contents,
                    host,
                    port,
                } => {
                    let handle = *network_handles.get(variable).ok_or_else(|| {
                        format!("UDP socket '{variable}' was used before it was opened")
                    })?;
                    let host_address =
                        declare_string("udp_destination_host", host, &mut module, &mut builder)?;
                    let port = builder.ins().iconst(types::I32, *port as i64);
                    let (address, should_free) = match contents {
                        StringOperand::Static(value) => (
                            declare_string("udp_send_data", value, &mut module, &mut builder)?,
                            false,
                        ),
                        StringOperand::Runtime(RuntimeStringSource::Variable(name)) => (
                            builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?, 0),
                            false,
                        ),
                        StringOperand::Runtime(source) => {
                            let imports = RuntimeImports {
                                fopen: fopen_id,
                                fclose: fclose_id,
                                getenv: getenv_id,
                                fseek: fseek_id,
                                ftell: ftell_id,
                                calloc: calloc_id,
                                fread: fread_id,
                                strlen: strlen_id,
                                memcpy: memcpy_id,
                                stdin_read: stdin_read_id,
                                tcp_receive: tcp_receive_id,
                                udp_receive: udp_receive_id,
                                secure_random: secure_random_id,
                            };
                            emit_runtime_string_source(
                                source,
                                index,
                                &mut module,
                                &mut builder,
                                pointer_type,
                                long_type,
                                &imports,
                                argc,
                                argv,
                                &runtime_strings,
                                &runtime_numbers,
                                &network_handles,
                            )?
                        }
                    };
                    let send_ref = module.declare_func_in_func(udp_send_id, builder.func);
                    let send_call = builder
                        .ins()
                        .call(send_ref, &[handle, address, host_address, port]);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[address]);
                    }
                    Some(send_call)
                }
                CompiledAction::TcpConnect {
                    variable,
                    host,
                    port,
                } => {
                    let host_address = declare_string("tcp_host", host, &mut module, &mut builder)?;
                    let port = builder.ins().iconst(types::I32, *port as i64);
                    let connect_ref = module.declare_func_in_func(tcp_connect_id, builder.func);
                    let connect_call = builder.ins().call(connect_ref, &[host_address, port]);
                    let handle = builder.inst_results(connect_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    network_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::TcpConnectRuntime { variable, host, port } => {
                    let imports = RuntimeImports { fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id, ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id, memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id, udp_receive: udp_receive_id, secure_random: secure_random_id };
                    let (host_address, host_should_free) = emit_runtime_string_source(host, index, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let port = emit_runtime_number(port, index + 1, &mut module, &mut builder, pointer_type, long_type, &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles)?;
                    let mut signature = module.make_signature();
                    signature.params.push(AbiParam::new(pointer_type));
                    signature.params.push(AbiParam::new(types::F64));
                    signature.returns.push(AbiParam::new(pointer_type));
                    let function = module.declare_function("cs_tcp_connect_dynamic", Linkage::Import, &signature).map_err(|error| error.to_string())?;
                    let function_ref = module.declare_func_in_func(function, builder.func);
                    let call = builder.ins().call(function_ref, &[host_address, port]);
                    if host_should_free {
                        let mut free_signature = module.make_signature();
                        free_signature.params.push(AbiParam::new(pointer_type));
                        let free = module.declare_function("free", Linkage::Import, &free_signature).map_err(|error| error.to_string())?;
                        let free_ref = module.declare_func_in_func(free, builder.func);
                        builder.ins().call(free_ref, &[host_address]);
                    }
                    let handle = builder.inst_results(call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    network_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::TcpSend { variable, contents } => {
                    let handle = *network_handles.get(variable).ok_or_else(|| {
                        format!("TCP connection '{variable}' was used before it was connected")
                    })?;
                    let (address, should_free) = match contents {
                        StringOperand::Static(value) => (
                            declare_string("tcp_send_data", value, &mut module, &mut builder)?,
                            false,
                        ),
                        StringOperand::Runtime(RuntimeStringSource::Variable(name)) => (
                            builder.ins().stack_load(pointer_type, pointer_type, *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?, 0),
                            false,
                        ),
                        StringOperand::Runtime(source) => {
                            let imports = RuntimeImports {
                                fopen: fopen_id,
                                fclose: fclose_id,
                                getenv: getenv_id,
                                fseek: fseek_id,
                                ftell: ftell_id,
                                calloc: calloc_id,
                                fread: fread_id,
                                strlen: strlen_id,
                                udp_receive: udp_receive_id,
                                secure_random: secure_random_id,
                                memcpy: memcpy_id,
                                stdin_read: stdin_read_id,
                                tcp_receive: tcp_receive_id,
                            };
                            emit_runtime_string_source(
                                source,
                                index,
                                &mut module,
                                &mut builder,
                                pointer_type,
                                long_type,
                                &imports,
                                argc,
                                argv,
                                &runtime_strings,
                                &runtime_numbers,
                                &network_handles,
                            )?
                        }
                    };
                    let send_ref = module.declare_func_in_func(tcp_send_id, builder.func);
                    let send_call = builder.ins().call(send_ref, &[handle, address]);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[address]);
                    }
                    Some(send_call)
                }
                CompiledAction::TcpClose { variable } => {
                    let handle = *network_handles.get(variable).ok_or_else(|| {
                        format!("TCP connection '{variable}' was used before it was connected")
                    })?;
                    let close_ref = module.declare_func_in_func(tcp_close_id, builder.func);
                    Some(builder.ins().call(close_ref, &[handle]))
                }
                CompiledAction::ProcessStart { variable, path, arguments } => {
                    let path_address = declare_string("process_path", path, &mut module, &mut builder)?;
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let (arguments_address, argument_buffers) = emit_process_argument_array(
                        arguments, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let count = builder.ins().iconst(types::I32, arguments.len() as i64);
                    let start_ref = module.declare_func_in_func(process_start_args_id, builder.func);
                    let start_call = builder.ins().call(start_ref, &[path_address, arguments_address, count]);
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    builder.ins().call(free_ref, &[arguments_address]);
                    for address in argument_buffers { builder.ins().call(free_ref, &[address]); }
                    let handle = builder.inst_results(start_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    process_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::ProcessStartRuntime { variable, source, arguments } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let (path_address, path_should_free) = emit_runtime_string_source(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let (arguments_address, argument_buffers) = emit_process_argument_array(
                        arguments, index + 1, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &runtime_numbers, &network_handles,
                    )?;
                    let count = builder.ins().iconst(types::I32, arguments.len() as i64);
                    let start_ref = module.declare_func_in_func(process_start_args_id, builder.func);
                    let start_call = builder.ins().call(start_ref, &[path_address, arguments_address, count]);
                    let free_ref = module.declare_func_in_func(free_id, builder.func);
                    builder.ins().call(free_ref, &[arguments_address]);
                    for address in argument_buffers { builder.ins().call(free_ref, &[address]); }
                    if path_should_free { builder.ins().call(free_ref, &[path_address]); }
                    let handle = builder.inst_results(start_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    process_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::ProcessWait { variable, result } => {
                    let handle = *process_handles.get(variable).ok_or_else(|| {
                        format!("Process handle '{variable}' was used before it was started")
                    })?;
                    let wait_ref = module.declare_func_in_func(process_wait_id, builder.func);
                    let wait_call = builder.ins().call(wait_ref, &[handle]);
                    let wait_result = builder.inst_results(wait_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, wait_result, -1);
                    emit_return_if(&mut builder, failed);
                    if let Some(name) = result {
                        let value = builder.ins().fcvt_from_sint(types::F64, wait_result);
                        let slot = *runtime_numbers.entry(name.clone()).or_insert_with(|| builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3)));
                        builder.ins().stack_store(pointer_type, value, slot, 0);
                    }
                    None
                }
                CompiledAction::ProcessKill { variable } => {
                    let handle = *process_handles.get(variable).ok_or_else(|| {
                        format!("Process handle '{variable}' was used before it was started")
                    })?;
                    let kill_ref = module.declare_func_in_func(process_kill_id, builder.func);
                    Some(builder.ins().call(kill_ref, &[handle]))
                }
            };
            if let Some(call) = call_result {
                let result = builder.inst_results(call)[0];
                let failed = builder.ins().icmp_imm_s(IntCC::NotEqual, result, 0);
                let failed_block = builder.create_block();
                let success_block = builder.create_block();
                builder
                    .ins()
                    .brif(failed, failed_block, &[], success_block, &[]);
                builder.switch_to_block(failed_block);
                let code = builder.ins().iconst(types::I32, 1);
                builder.ins().return_(&[code]);
                builder.seal_block(failed_block);
                builder.switch_to_block(success_block);
                builder.seal_block(success_block);
            }
        }

        for (_, (then_block, else_block, end_block)) in runtime_branch_blocks {
            builder.seal_block(then_block);
            builder.seal_block(else_block);
            builder.seal_block(end_block);
        }
        let result = builder.ins().iconst(types::I32, exit_code as i64);
        builder.ins().return_(&[result]);
        builder.finalize(frontend_config);
    }

    let mut context = module.make_context();
    context.func = function;
    module
        .define_function(main_id, &mut context)
        .map_err(|e| format!("{e:?}"))?;
    module.clear_context(&mut context);
    let product = module.finish();
    fs::write(path, product.emit().map_err(|e| e.to_string())?)
        .map_err(|e| format!("Could not write object file: {e}"))?;
    Ok(())
}


fn c_runtime_expression_is_numeric(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> bool {
    match expression {
        parser::Expression::Number(_) => true,
        parser::Expression::Variable(name) => {
            if parameters.contains_key(name) {
                !runtime_c_parameter_is_string(parameters, string_parameters, name)
                    && !locals.get(name).is_some_and(|local| local.starts_with("@boolean:") || local.starts_with("@globalboolean:") || local.starts_with("@array") || local.starts_with("@globalarray:"))
            } else {
                locals.get(name).is_some_and(|local| !local.starts_with("@string:") && !local.starts_with("@globalstring:") && !local.starts_with("@boolean:") && !local.starts_with("@globalboolean:") && !local.starts_with("@array") && !local.starts_with("@globalarray:"))
            }
        }
        parser::Expression::Index(receiver, _) => c_runtime_expression_is_array(receiver, locals, functions),
        parser::Expression::UnaryMinus(value) => c_runtime_expression_is_numeric(value, parameters, locals, string_parameters, functions),
        parser::Expression::Binary { left, op, right } if matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder) =>
            c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                && c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions),
        parser::Expression::MethodCall { name, .. } if name == "length" || name == "indexof" => true,
        parser::Expression::Property { name, .. } if name == "length" => true,
        parser::Expression::Call { name, .. } => {
            functions.get(name).and_then(|function| function.runtime_kind) == Some(FunctionReturnKind::Number)
                || matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send")
        }
        _ => false,
    }
}
fn c_runtime_expression_is_string(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> bool {
    match expression {
        parser::Expression::Null | parser::Expression::String(_) | parser::Expression::FileRead(_) | parser::Expression::Array(_) | parser::Expression::Index(_, _) => true,
        parser::Expression::Variable(name) => runtime_c_parameter_is_string(parameters, string_parameters, name)
            || locals.get(name).is_some_and(|local| local.starts_with("@string:") || local.starts_with("@array") || local.starts_with("@globalstring:") || local.starts_with("@globalarray:")),
        parser::Expression::Binary { left, op: parser::BinaryOp::Add, right } => {
            if c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                && c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions) {
                false
            } else {
                c_runtime_expression_is_string(left, parameters, locals, string_parameters, functions)
                    || c_runtime_expression_is_string(right, parameters, locals, string_parameters, functions)
            }
        },
        parser::Expression::MethodCall { receiver, name, .. } =>
            matches!(name.as_str(), "slice" | "tolowercase" | "touppercase" | "pop" | "shift")
                || (name == "splice" && c_runtime_expression_is_array(receiver, locals, functions)),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                c_runtime_expression_is_string(&method, parameters, locals, string_parameters, functions)
            } else {
                matches!(name.as_str(),
                    "input" | "args.get" | "env.get" | "env.set" | "env.remove" | "stdin.read" | "rpls" | "replacescreen" | "rplacescreen" | "numbertostring" | "numbertohexstring" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "net.receive" | "net.udp.receive"
                    | "random.secure" | "system.info" | "terminal.info" | "getconsolesize" | "cursor.hide"
                    | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput")
                    || functions.get(name).is_some_and(|function| function.runtime_kind == Some(FunctionReturnKind::String))
            }
        },
        _ => false,
    }
}

fn c_runtime_expression_is_array(
    expression: &parser::Expression,
    locals: &HashMap<String, String>,
    functions: &HashMap<String, UserFunction>,
) -> bool {
    c_runtime_array_depth(expression, locals, functions) > 0
}

fn c_runtime_string_coercion(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> Result<(String, bool), String> {
    if matches!(expression, parser::Expression::Null) {
        return Ok(("cs_duplicate_text(\"null\")".into(), true));
    }
    let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
    if c_runtime_expression_is_boolean(expression, locals, functions) {
        return Ok((format!("cs_boolean_to_string({value})"), true));
    }
    if c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions) {
        return Ok((value, c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions)));
    }
    Ok((format!("cs_number_to_string({value})"), true))
}

fn c_runtime_expression_is_owned_string(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> bool {
    c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions)
        && !matches!(expression, parser::Expression::String(value) if !value.contains('('))
        && !matches!(expression, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name))
}

fn c_runtime_expression_is_boolean(
    expression: &parser::Expression,
    locals: &HashMap<String, String>,
    functions: &HashMap<String, UserFunction>,
) -> bool {
    match expression {
        parser::Expression::Boolean(_) => true,
        parser::Expression::Binary { op, .. } => matches!(op,
            parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater
            | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual
            | parser::BinaryOp::And | parser::BinaryOp::Or),
        parser::Expression::Variable(name) =>
            locals.get(name).is_some_and(|local| local.starts_with("@boolean:") || local.starts_with("@globalboolean:"))
                || functions.values().any(|function| function.runtime_global_types.get(name) == Some(&FunctionReturnKind::Boolean)),
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                c_runtime_expression_is_boolean(&method, locals, functions)
            } else {
                name == "file.isdir"
                    || functions.get(name).is_some_and(|function| function.runtime_kind == Some(FunctionReturnKind::Boolean))
            }
        },
        parser::Expression::MethodCall { name, .. } => matches!(name.as_str(), "contains" | "includes"),
        _ => false,
    }
}

fn c_runtime_string_literal(value: &str) -> Result<String, String> {
    if value.as_bytes().contains(&0) {
        return Err("Runtime-native strings cannot contain embedded NUL bytes".into());
    }
    let mut literal = String::from("\"");
    for byte in value.as_bytes() {
        match *byte {
            b'"' => literal.push_str("\\\""),
            b'\\' => literal.push_str("\\\\"),
            0x20..=0x7e => literal.push(*byte as char),
            byte => literal.push_str(&format!("\\{:03o}", byte)),
        }
    }
    literal.push('"');
    Ok(literal)
}

fn c_runtime_interpolation_expression(
    value: &str,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> Result<String, String> {
    let mut parts = Vec::<String>::new();
    let mut remaining = value;
    while let Some(open) = remaining.find('(') {
        let static_text = &remaining[..open];
        if !static_text.is_empty() {
            parts.push(format!("cs_duplicate_text({})", c_runtime_string_literal(static_text)?));
        }
        let after_open = &remaining[open + 1..];
        let mut depth = 1usize;
        let mut close = None;
        let mut in_string = false;
        let mut escaped = false;
        for (index, character) in after_open.char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                    continue;
                }
                if character == '/' {
                    escaped = true;
                    continue;
                }
                if character == '"' { in_string = false; }
                continue;
            }
            match character {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 { close = Some(index); break; }
                }
                _ => {}
            }
        }
        let close = close.ok_or("Unclosed string interpolation in runtime-native function")?;
        let source_expression = after_open[..close].trim();
        let parsed = parser::parse(&format!("__interpolation = {source_expression};"))?;
        let expression = match parsed.statements.first() {
            Some(parser::Statement::Assign { value, .. }) => value,
            _ => return Err("Invalid runtime string interpolation expression".into()),
        };
        let part = match expression {
            parser::Expression::Null => "cs_duplicate_text(\"null\")".to_owned(),
            expression if c_runtime_expression_is_boolean(expression, locals, functions) => {
                let code = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                format!("cs_boolean_to_string({code})")
            }
            expression if c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions) => {
                let code = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                if c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions) {
                    code
                } else {
                    format!("cs_duplicate_text({code})")
                }
            }
            expression => {
                let code = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                format!("cs_number_to_string({code})")
            }
        };
        parts.push(part);
        remaining = &after_open[close + 1..];
    }
    if !remaining.is_empty() {
        parts.push(format!("cs_duplicate_text({})", c_runtime_string_literal(remaining)?));
    }
    if parts.is_empty() {
        return Ok("cs_duplicate_text(\"\")".into());
    }
    let mut result = parts.remove(0);
    for part in parts {
        result = format!("cs_string_concat_owned({result}, {part})");
    }
    Ok(result)
}

fn c_runtime_expression(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> Result<String, String> {
    match expression {
        parser::Expression::Number(value) if value.is_finite() => Ok(format!("{value:?}")),
        parser::Expression::Null => Ok("cs_duplicate_text(\"null\")".into()),
        parser::Expression::Array(items) => {
            let values = items.iter().map(|item| {
                if matches!(item, parser::Expression::Null) {
                    return Ok("cs_duplicate_text(\"null\")".to_owned());
                }
                let value = c_runtime_expression(item, parameters, locals, string_parameters, functions)?;
                if c_runtime_expression_is_boolean(item, locals, functions) {
                    Ok(format!("cs_boolean_to_string({value})"))
                } else if c_runtime_expression_is_string(item, parameters, locals, string_parameters, functions) {
                    if c_runtime_expression_is_owned_string(item, parameters, locals, string_parameters, functions) {
                        Ok(value)
                    } else {
                        Ok(format!("cs_duplicate_text({value})"))
                    }
                } else {
                    Ok(format!("cs_number_to_string({value})"))
                }
            }).collect::<Result<Vec<_>, String>>()?;
            if values.is_empty() {
                Ok("cs_array_build_owned(NULL, 0)".into())
            } else {
                Ok(format!("cs_array_build_owned((char *[]){{{}}}, {})", values.join(", "), values.len()))
            }
        }
        parser::Expression::Index(array, index) => {
            let array_value = c_runtime_expression(array, parameters, locals, string_parameters, functions)?;
            let index_value = c_runtime_expression(index, parameters, locals, string_parameters, functions)?;
            let owned = c_runtime_expression_is_owned_string(array, parameters, locals, string_parameters, functions);
            let helper = if c_runtime_expression_is_array(array, locals, functions) {
                if owned { "cs_array_get_dynamic_owned" } else { "cs_array_get_dynamic" }
            } else if owned {
                "cs_utf8_character_at_dynamic_owned"
            } else {
                "cs_utf8_character_at_dynamic"
            };
            Ok(format!("{helper}({array_value}, {index_value})"))
        }
        parser::Expression::FileRead(path) => match &**path {
            parser::Expression::String(value) => Ok(format!("cs_file_read_text_checked({value:?})")),
            parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name) => {
                Ok(format!("cs_file_read_text_checked(arg{})", parameters[name]))
            }
            _ => {
                let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                Ok(format!("cs_file_read_checked_owned_path({path_value})"))
            }
        },
        parser::Expression::String(value) => {
            if value.contains('(') {
                c_runtime_interpolation_expression(value, parameters, locals, string_parameters, functions)
            } else {
                c_runtime_string_literal(value)
            }
        },
        parser::Expression::Boolean(value) => Ok(if *value { "1".into() } else { "0".into() }),
        parser::Expression::Variable(name) => parameters.get(name)
            .map(|index| format!("arg{index}"))
            .or_else(|| locals.get(name).map(|local| {
                if local.starts_with("@globalstring:") || local.starts_with("@globalarray:") {
                    format!("cs_global_get_string_owned({name:?})")
                } else if local.starts_with("@globalboolean:") {
                    format!("cs_global_get_boolean({name:?})")
                } else if local.starts_with("@globalnumber:") {
                    format!("cs_global_get_number({name:?})")
                } else {
                    local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local))
                        .map(|value| format!("cs_duplicate_text({value})"))
                        .unwrap_or_else(|| local.clone())
                }
            }))
            .ok_or_else(|| format!("Runtime-native function references unsupported variable '{name}'")),
        parser::Expression::MethodCall { receiver, name, arguments } => {
            let receiver_value = c_runtime_expression(receiver, parameters, locals, string_parameters, functions)?;
            let receiver_owned = c_runtime_expression_is_owned_string(receiver, parameters, locals, string_parameters, functions);
            match name.as_str() {
                "length" if arguments.is_empty() => {
                    if c_runtime_expression_is_array(receiver, locals, functions) {
                        if receiver_owned { Ok(format!("cs_array_length_owned({receiver_value})")) }
                        else { Ok(format!("((double)cs_array_length({receiver_value}))")) }
                    } else if receiver_owned { Ok(format!("((double)cs_utf8_length_owned({receiver_value}))")) }
                    else { Ok(format!("((double)cs_utf8_length({receiver_value}))")) }
                }
                "slice" if (1..=2).contains(&arguments.len()) => {
                    let start = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
                    let end = if arguments.len() == 2 {
                        c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?
                    } else { "NAN".to_owned() };
                    if c_runtime_expression_is_array(receiver, locals, functions) {
                        if receiver_owned { Ok(format!("cs_array_slice_owned({receiver_value}, {start}, {end})")) }
                        else { Ok(format!("cs_array_slice({receiver_value}, {start}, {end})")) }
                    } else if receiver_owned {
                        Ok(format!("cs_utf8_substring_dynamic_owned({receiver_value}, {start}, {end})"))
                    } else {
                        Ok(format!("cs_utf8_substring_dynamic({receiver_value}, {start}, {end})"))
                    }
                }
                "tolowercase" | "touppercase" if arguments.is_empty() => {
                    let uppercase = if name == "touppercase" { 1 } else { 0 };
                    if receiver_owned {
                        Ok(format!("cs_utf8_case_convert_owned({receiver_value}, {uppercase})"))
                    } else {
                        Ok(format!("cs_utf8_case_convert({receiver_value}, {uppercase})"))
                    }
                }
                "append" | "prepend" | "push" | "unshift" if c_runtime_expression_is_array(receiver, locals, functions) && !arguments.is_empty() => {
                    let parser::Expression::Variable(variable) = receiver.as_ref() else {
                        return Err("Runtime-native array insertion requires a mutable local array receiver".into());
                    };
                    let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray:")) else {
                        return Err("Runtime-native array insertion requires a mutable array receiver".into());
                    };
                    let target = strip_runtime_array_marker(local).unwrap_or(variable);
                    let global_array = local.starts_with("@globalarray:");
                    let items = arguments.iter().map(|argument| {
                        if matches!(argument, parser::Expression::Null) {
                            return Ok("cs_duplicate_text(\"null\")".to_owned());
                        }
                        let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                        if c_runtime_expression_is_boolean(argument, locals, functions) {
                            Ok(format!("cs_boolean_to_string({value})"))
                        } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                            if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) { Ok(value) }
                            else { Ok(format!("cs_duplicate_text({value})")) }
                        } else {
                            Ok(format!("cs_number_to_string({value})"))
                        }
                    }).collect::<Result<Vec<_>, String>>()?;
                    let prepend = if matches!(name.as_str(), "prepend" | "unshift") { 1 } else { 0 };
                    if global_array {
                        Ok(format!("cs_global_array_insert_owned_ref({variable:?}, (char *[]){{{}}}, {}, {prepend})", items.join(", "), items.len()))
                    } else {
                        Ok(format!("cs_array_insert_owned_ref(&{target}, (char *[]){{{}}}, {}, {prepend})", items.join(", "), items.len()))
                    }
                }
                "splice" if arguments.len() >= 2 => {
                    let parser::Expression::Variable(variable) = receiver.as_ref() else {
                        return Err("Runtime-native array splice requires a mutable local array receiver".into());
                    };
                    let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray:")) else {
                        return Err("Runtime-native array splice requires a mutable array receiver".into());
                    };
                    let target = strip_runtime_array_marker(local).unwrap_or(variable);
                    let global_array = local.starts_with("@globalarray:");
                    let start = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
                    let remove_count = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
                    let items = arguments[2..].iter().map(|argument| {
                        if matches!(argument, parser::Expression::Null) {
                            return Ok("cs_duplicate_text(\"null\")".to_owned());
                        }
                        let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                        if c_runtime_expression_is_boolean(argument, locals, functions) {
                            Ok(format!("cs_boolean_to_string({value})"))
                        } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                            if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) { Ok(value) }
                            else { Ok(format!("cs_duplicate_text({value})")) }
                        } else {
                            Ok(format!("cs_number_to_string({value})"))
                        }
                    }).collect::<Result<Vec<_>, String>>()?;
                    if global_array {
                        Ok(format!("cs_global_array_splice_owned_ref({variable:?}, {start}, {remove_count}, (char *[]){{{}}}, {})", items.join(", "), items.len()))
                    } else {
                        Ok(format!("cs_array_splice_owned_ref(&{target}, {start}, {remove_count}, (char *[]){{{}}}, {})", items.join(", "), items.len()))
                    }
                }
                "pop" | "shift" if arguments.is_empty() => {
                    let parser::Expression::Variable(variable) = receiver.as_ref() else {
                        return Err(format!("Runtime-native array '{name}' requires a mutable local array receiver"));
                    };
                    let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray:")) else {
                        return Err(format!("Runtime-native array '{name}' requires a mutable array receiver"));
                    };
                    if local.starts_with("@globalarray:") {
                        Ok(format!("cs_global_array_remove_owned_ref({variable:?}, {})", if name == "shift" { 1 } else { 0 }))
                    } else {
                        let target = strip_runtime_array_marker(local).unwrap();
                        Ok(format!("cs_array_remove_owned_ref(&{target}, {})", if name == "shift" { 1 } else { 0 }))
                    }
                }
                "indexof" if c_runtime_expression_is_array(receiver, locals, functions) && arguments.len() == 1 => {
                    let argument = &arguments[0];
                    let (needle, needle_owned) = if matches!(argument, parser::Expression::Null) {
                        ("cs_duplicate_text(\"null\")".to_owned(), true)
                    } else if c_runtime_expression_is_boolean(argument, locals, functions) {
                        (format!("cs_boolean_to_string({})", c_runtime_expression(argument, parameters, locals, string_parameters, functions)?), true)
                    } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                        (c_runtime_expression(argument, parameters, locals, string_parameters, functions)?, c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions))
                    } else {
                        (format!("cs_number_to_string({})", c_runtime_expression(argument, parameters, locals, string_parameters, functions)?), true)
                    };
                    let helper = match (receiver_owned, needle_owned) {
                        (true, true) => "cs_array_index_of_owned",
                        (true, false) => "cs_array_index_of_receiver_owned",
                        (false, true) => "cs_array_index_of_needle_owned",
                        (false, false) => "cs_array_index_of",
                    };
                    Ok(format!("((double){helper}({receiver_value}, {needle}))"))
                }
                "contains" | "includes" if c_runtime_expression_is_array(receiver, locals, functions) && arguments.len() == 1 => {
                    let argument = &arguments[0];
                    let (needle, needle_owned) = if matches!(argument, parser::Expression::Null) {
                        ("cs_duplicate_text(\"null\")".to_owned(), true)
                    } else if c_runtime_expression_is_boolean(argument, locals, functions) {
                        (format!("cs_boolean_to_string({})", c_runtime_expression(argument, parameters, locals, string_parameters, functions)?), true)
                    } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                        (c_runtime_expression(argument, parameters, locals, string_parameters, functions)?, c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions))
                    } else {
                        (format!("cs_number_to_string({})", c_runtime_expression(argument, parameters, locals, string_parameters, functions)?), true)
                    };
                    let helper = match (receiver_owned, needle_owned) {
                        (true, true) => "cs_array_contains_owned",
                        (true, false) => "cs_array_contains_receiver_owned",
                        (false, true) => "cs_array_contains_needle_owned",
                        (false, false) => "cs_array_contains",
                    };
                    Ok(format!("{helper}({receiver_value}, {needle})"))
                }
                "indexof" if arguments.len() == 1 && c_runtime_expression_is_string(&arguments[0], parameters, locals, string_parameters, functions) => {
                    let needle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
                    let needle_owned = c_runtime_expression_is_owned_string(&arguments[0], parameters, locals, string_parameters, functions);
                    let helper = match (receiver_owned, needle_owned) {
                        (true, true) => "cs_utf8_index_of_owned",
                        (true, false) => "cs_utf8_index_of_receiver_owned",
                        (false, true) => "cs_utf8_index_of_needle_owned",
                        (false, false) => "cs_utf8_index_of",
                    };
                    Ok(format!("((double){helper}({receiver_value}, {needle}))"))
                }
                _ => Err(format!("Unsupported runtime-native string method '{name}'")),
            }
        }
        parser::Expression::Property { receiver, name } if name == "length" => {
            if !c_runtime_expression_is_string(receiver, parameters, locals, string_parameters, functions) {
                return Err("Runtime-native .length requires a string or array value".into());
            }
            let value = c_runtime_expression(receiver, parameters, locals, string_parameters, functions)?;
            let owned = c_runtime_expression_is_owned_string(receiver, parameters, locals, string_parameters, functions);
            if c_runtime_expression_is_array(receiver, locals, functions) {
                if owned { Ok(format!("((double)cs_array_length_owned({value}))")) }
                else { Ok(format!("((double)cs_array_length({value}))")) }
            } else if owned {
                Ok(format!("((double)cs_utf8_length_owned({value}))"))
            } else {
                Ok(format!("((double)cs_utf8_length({value}))"))
            }
        }
        parser::Expression::UnaryMinus(value) => Ok(format!("(-{})", c_runtime_expression(value, parameters, locals, string_parameters, functions)?)),
        parser::Expression::Binary { left, op, right } => {
            if matches!(op, parser::BinaryOp::And | parser::BinaryOp::Or) {
                let left_value = c_runtime_expression(left, parameters, locals, string_parameters, functions)?;
                let right_value = c_runtime_expression(right, parameters, locals, string_parameters, functions)?;
                let operator = if *op == parser::BinaryOp::And { "&&" } else { "||" };
                return Ok(format!("({{ __auto_type csc_left = {left_value}; (csc_left {operator} ({right_value})); }})"));
            }
            let left_is_string = c_runtime_expression_is_string(left, parameters, locals, string_parameters, functions);
            let right_is_string = c_runtime_expression_is_string(right, parameters, locals, string_parameters, functions);
            if matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual)
                && left_is_string && right_is_string {
                let left_value = c_runtime_expression(left, parameters, locals, string_parameters, functions)?;
                let right_value = c_runtime_expression(right, parameters, locals, string_parameters, functions)?;
                let left_owned = c_runtime_expression_is_owned_string(left, parameters, locals, string_parameters, functions);
                let right_owned = c_runtime_expression_is_owned_string(right, parameters, locals, string_parameters, functions);
                let helper = match (left_owned, right_owned) {
                    (true, true) => "cs_string_compare_owned",
                    (true, false) => "cs_string_compare_left_owned",
                    (false, true) => "cs_string_compare_right_owned",
                    (false, false) => "strcmp",
                };
                let operator = match op {
                    parser::BinaryOp::Equal => "== 0", parser::BinaryOp::NotEqual => "!= 0",
                    parser::BinaryOp::Greater => "> 0", parser::BinaryOp::Less => "< 0",
                    parser::BinaryOp::GreaterEqual => ">= 0", parser::BinaryOp::LessEqual => "<= 0",
                    _ => unreachable!(),
                };
                return Ok(format!("({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; ({helper}(csc_left, csc_right) {operator}); }})"));
            }
            let numeric_addition = *op == parser::BinaryOp::Add
                && c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                && c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions);
            if *op == parser::BinaryOp::Add && (left_is_string || right_is_string) && !numeric_addition {
                let (left_value, left_owned) = c_runtime_string_coercion(left, parameters, locals, string_parameters, functions)?;
                let (right_value, right_owned) = c_runtime_string_coercion(right, parameters, locals, string_parameters, functions)?;
                let helper = match (left_owned, right_owned) {
                    (true, true) => "cs_string_concat_owned",
                    (true, false) => "cs_string_concat_left_owned",
                    (false, true) => "cs_string_concat_right_owned",
                    (false, false) => "cs_string_concat",
                };
                return Ok(format!("({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; {helper}(csc_left, csc_right); }})"));
            }
            let left_value = c_runtime_numeric_expression(left, parameters, locals, string_parameters, functions)?;
            let right_value = c_runtime_numeric_expression(right, parameters, locals, string_parameters, functions)?;
            let operator = match op {
                parser::BinaryOp::Add => "+", parser::BinaryOp::Subtract => "-",
                parser::BinaryOp::Multiply => "*", parser::BinaryOp::Divide => "/",
                parser::BinaryOp::Remainder => "%", parser::BinaryOp::Equal => "==",
                parser::BinaryOp::NotEqual => "!=", parser::BinaryOp::Greater => ">",
                parser::BinaryOp::Less => "<", parser::BinaryOp::GreaterEqual => ">=",
                parser::BinaryOp::LessEqual => "<=", parser::BinaryOp::And | parser::BinaryOp::Or => unreachable!(),
            };
            let expression = if *op == parser::BinaryOp::Remainder {
                "fmod(csc_left, csc_right)".to_owned()
            } else { format!("(csc_left {operator} csc_right)") };
            Ok(format!("({{ double csc_left = {left_value}; double csc_right = {right_value}; {expression}; }})"))
        }
        parser::Expression::Call { name, arguments } if name == "env.set" => {
            if arguments.len() != 2 { return Err("env.set expects exactly two string arguments".into()); }
            let values = arguments.iter().map(|argument| {
                let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                if !matches!(argument, parser::Expression::String(_)) && c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                    Ok(value)
                } else {
                    Ok(format!("cs_duplicate_text({value})"))
                }
            }).collect::<Result<Vec<_>, String>>()?;
            Ok(format!("cs_native_env_set_owned({}, {})", values[0], values[1]))
        }
        parser::Expression::Call { name, arguments } if name == "env.remove" => {
            if arguments.len() != 1 { return Err("env.remove expects exactly one string argument".into()); }
            let value = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            if !matches!(arguments[0], parser::Expression::String(_)) && c_runtime_expression_is_owned_string(&arguments[0], parameters, locals, string_parameters, functions) {
                Ok(format!("cs_native_env_remove_owned({value})"))
            } else {
                Ok(format!("cs_native_env_remove_owned(cs_duplicate_text({value}))"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "file.watch" || name == "bluetooth.pair" || name == "signal.wait" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let operation = match name.as_str() { "file.watch" => 3, "bluetooth.pair" => 8, "signal.wait" => 7, _ => unreachable!() };
            let argument = &arguments[0];
            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            if !matches!(argument, parser::Expression::String(_)) && c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                Ok(format!("cs_native_call_owned1({operation}, {value})"))
            } else {
                Ok(format!("cs_native_call_owned1({operation}, cs_duplicate_text({value}))"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "bluetooth.scan" => {
            if !arguments.is_empty() { return Err("bluetooth.scan expects no arguments".into()); }
            Ok("cs_native_call(6, \"\", \"\", \"\")".into())
        }
        parser::Expression::Call { name, arguments } if name == "serial.read" || name == "serial.write" => {
            if arguments.len() != 3 { return Err(format!("{name} expects exactly three arguments")); }
            let path = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let path = if !matches!(arguments[0], parser::Expression::String(_)) && c_runtime_expression_is_owned_string(&arguments[0], parameters, locals, string_parameters, functions) { path } else { format!("cs_duplicate_text({path})") };
            let baud = format!("cs_number_to_string({})", c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?);
            let third = if name == "serial.read" {
                format!("cs_number_to_string({})", c_runtime_expression(&arguments[2], parameters, locals, string_parameters, functions)?)
            } else {
                let value = c_runtime_expression(&arguments[2], parameters, locals, string_parameters, functions)?;
                if !matches!(arguments[2], parser::Expression::String(_)) && c_runtime_expression_is_owned_string(&arguments[2], parameters, locals, string_parameters, functions) { value } else { format!("cs_duplicate_text({value})") }
            };
            let operation = if name == "serial.read" { 4 } else { 5 };
            Ok(format!("cs_native_call_owned3({operation}, {path}, {baud}, {third})"))
        }
        parser::Expression::Call { name, arguments } if name == "process.start" => {
            if arguments.is_empty() { return Err("process.start expects an executable path".into()); }
            let (path, path_owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            if !c_runtime_expression_is_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("process.start executable path must be a string".into());
            }
            let path = if path_owned { path } else { format!("cs_duplicate_text({path})") };
            let mut argument_values = Vec::new();
            for argument in arguments.iter().skip(1) {
                if !c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                    return Err("process.start arguments must be strings".into());
                }
                let (value, owned) = c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions)?;
                argument_values.push(if owned { value } else { format!("cs_duplicate_text({value})") });
            }
            let count = argument_values.len();
            let array = if count == 0 { "(char *[]) { NULL }".to_owned() }
                else { format!("(char *[]) {{ {} }}", argument_values.join(", ")) };
            Ok(format!("((double)cs_process_start_with_args_owned({path}, {array}, {count}u))"))
        }
        parser::Expression::Call { name, arguments } if name == "process.wait" || name == "process.kill" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one process handle")); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let helper = if name == "process.wait" { "cs_process_wait_dynamic" } else { "cs_process_kill_dynamic" };
            Ok(format!("((double){helper}({handle}))"))
        }
        parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let (contents, owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            if !c_runtime_expression_is_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err(format!("{name} argument must be a string"));
            }
            if owned { Ok(format!("cs_native_call_owned1(10, {contents})")) }
            else { Ok(format!("cs_native_call(10, {contents}, NULL, NULL)")) }
        }
        parser::Expression::Call { name, arguments } if name == "getconsolesize" => {
            if arguments.len() > 1 { return Err("getConsoleSize expects zero or one argument".into()); }
            if arguments.is_empty() {
                return Ok("cs_native_call(14, \"\", NULL, NULL)".into());
            }
            if let parser::Expression::Variable(axis) = &arguments[0] {
                if axis == "x" || axis == "y" {
                    return Ok(format!("cs_native_call(14, {axis:?}, NULL, NULL)"));
                }
            }
            let (axis, owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            if owned {
                Ok(format!("cs_native_call_owned1(14, {axis})"))
            } else {
                Ok(format!("cs_native_call(14, {axis}, NULL, NULL)"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "args.get" => {
            if arguments.len() != 1 { return Err("args.get expects exactly one numeric index".into()); }
            let index = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("cs_duplicate_text(cs_argument_at_dynamic(0, NULL, {index}))"))
        }
        parser::Expression::Call { name, arguments } if name == "getkey" => {
            if !arguments.is_empty() { return Err("getKey expects no arguments".into()); }
            Ok("cs_native_call(18, \"\", \"\", \"\")".into())
        }
        parser::Expression::Call { name, arguments } if name == "file.list" => {
            if arguments.len() != 1 { return Err("file.list expects exactly one path".into()); }
            match &arguments[0] {
                parser::Expression::String(value) => Ok(format!("cs_native_call(17, {value:?}, \"\", \"\")")),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) =>
                    Ok(format!("cs_native_call(17, arg{}, \"\", \"\")", parameters[variable])),
                expression => Ok(format!("cs_native_file_list_owned({})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
            }
        }
        parser::Expression::Call { name, arguments } if name == "listinput" => {
            if arguments.len() == 1 {
                let argument = &arguments[0];
                match argument {
                    parser::Expression::String(value) => Ok(format!("cs_list_input({value:?})")),
                    parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) =>
                        Ok(format!("cs_list_input(arg{})", parameters[variable])),
                    expression => Ok(format!("cs_list_input_owned({})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
                }
            } else if !arguments.is_empty() {
                let values = arguments.iter().map(|argument| c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions))
                    .collect::<Result<Vec<_>, _>>()?;
                let value_list = values.iter().map(|(value, _)| value.as_str()).collect::<Vec<_>>().join(", ");
                let ownership_list = values.iter().map(|(_, owned)| if *owned { "1" } else { "0" }).collect::<Vec<_>>().join(", ");
                Ok(format!("cs_list_input_values_owned({}, (const char *const[]){{ {} }}, (const uint8_t[]){{ {} }})", values.len(), value_list, ownership_list))
            } else {
                Err("listInput expects at least one choice".into())
            }
        }
        parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            let function = if name == "stringtonumber" { "cs_string_to_number" } else { "cs_hex_to_number" };
            let owned_function = if name == "stringtonumber" { "cs_string_to_number_owned" } else { "cs_hex_to_number_owned" };
            match argument {
                parser::Expression::String(value) => Ok(format!("{function}({value:?})")),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) => {
                    Ok(format!("{function}(arg{})", parameters[variable]))
                }
                expression => Ok(format!("{owned_function}({})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
            }
        }
        parser::Expression::Call { name, arguments } if name == "error" => {
            if arguments.len() != 1 { return Err("error expects exactly one message".into()); }
            let argument = &arguments[0];
            let message = match argument {
                parser::Expression::String(value) => format!("cs_duplicate_text({value:?})"),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) =>
                    format!("cs_duplicate_text(arg{})", parameters[variable]),
                expression => {
                    let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                    if c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions) {
                        value
                    } else {
                        format!("cs_duplicate_text({value})")
                    }
                }
            };
            Ok(format!("cs_native_error_owned({message})"))
        }
        parser::Expression::Call { name, arguments } if name == "warn" || name == "info" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let operation = if name == "warn" { 15 } else { 16 };
            let argument = &arguments[0];
            match argument {
                parser::Expression::String(value) => Ok(format!("cs_native_call({operation}, {value:?}, \"\", \"\")")),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) => {
                    Ok(format!("cs_native_call({operation}, arg{}, \"\", \"\")", parameters[variable]))
                }
                expression => Ok(format!("cs_native_message_owned({operation}, {})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
            }
        }

        parser::Expression::Call { name, arguments } if matches!(name.as_str(), "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear") => {
            if !arguments.is_empty() { return Err(format!("{name} expects no arguments")); }
            let operation = match name.as_str() {
                "system.info" => 1,
                "terminal.info" => 2,
                "cursor.hide" => 20,
                "cursor.show" => 21,
                "cls" | "clearscreen" | "clear" => 13,
                _ => unreachable!(),
            };
            Ok(format!("cs_native_call({operation}, \"\", \"\", \"\")"))
        }
        parser::Expression::Call { name, arguments } if name == "random.secure" => {
            if arguments.len() != 1 { return Err("random.secure expects exactly one byte count".into()); }
            let argument = &arguments[0];
            if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                let (count, owned) = c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions)?;
                if owned { Ok(format!("cs_random_secure_from_text_owned({count})")) }
                else { Ok(format!("cs_random_secure_from_text({count})")) }
            } else {
                let count = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                Ok(format!("cs_random_secure_checked({count})"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "stdin.read" => {
            if !arguments.is_empty() { return Err("stdin.read expects no arguments".into()); }
            Ok("cs_stdin_read()".into())
        }
        parser::Expression::Call { name, arguments } if name == "input" || name == "env.get" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            let (value, owned) = match argument {
                parser::Expression::String(value) => (format!("{value:?}"), false),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) => (format!("arg{}", parameters[variable]), false),
                expression => (c_runtime_expression(expression, parameters, locals, string_parameters, functions)?, true),
            };
            let helper = match (name.as_str(), owned) {
                ("input", false) => "cs_input_prompt",
                ("input", true) => "cs_input_prompt_owned",
                ("env.get", false) => "cs_native_call(19, ",
                ("env.get", true) => "cs_native_env_get_owned",
                _ => unreachable!(),
            };
            if name == "env.get" && !owned {
                Ok(format!("cs_native_call(19, {value}, \"\", \"\")"))
            } else {
                Ok(format!("{helper}({value})"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "file.isdir" => {
            if arguments.len() != 1 { return Err("file.isDir expects exactly one path".into()); }
            match &arguments[0] {
                parser::Expression::String(value) => Ok(format!("cs_file_is_dir({value:?})")),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) => {
                    Ok(format!("cs_file_is_dir(arg{})", parameters[variable]))
                }
                expression => Ok(format!("cs_file_is_dir_owned_path({})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
            }
        }
        parser::Expression::Call { name, arguments } if name == "net.tcp.connect" => {
            if arguments.len() != 2 { return Err("net.tcp.connect expects a host and port".into()); }
            let (host, owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            if !c_runtime_expression_is_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("net.tcp.connect host must be a string".into());
            }
            let port = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            if owned { Ok(format!("((double)cs_tcp_connect_owned_host({host}, {port}))")) }
            else { Ok(format!("((double)cs_tcp_connect_owned_host(cs_duplicate_text({host}), {port}))")) }
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.open" => {
            if arguments.len() != 1 { return Err("net.udp.open expects one local port".into()); }
            let port = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("((double)cs_udp_open_dynamic({port}))"))
        }
        parser::Expression::Call { name, arguments } if name == "net.send" => {
            if arguments.len() != 2 { return Err("net.send expects a handle and text".into()); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let (text_value, owned) = c_runtime_string_coercion(&arguments[1], parameters, locals, string_parameters, functions)?;
            if owned { Ok(format!("((double)cs_tcp_send_owned_text((intptr_t)({handle}), {text_value}))")) }
            else { Ok(format!("((double)cs_tcp_send_owned_text((intptr_t)({handle}), cs_duplicate_text({text_value})))")) }
        }
        parser::Expression::Call { name, arguments } if name == "net.receive" => {
            if arguments.len() != 2 { return Err("net.receive expects a handle and maximum byte count".into()); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let maximum = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            Ok(format!("cs_tcp_receive_dynamic((intptr_t)({handle}), {maximum})"))
        }
        parser::Expression::Call { name, arguments } if name == "net.close" => {
            if arguments.len() != 1 { return Err("net.close expects exactly one handle".into()); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("((double)cs_tcp_close((intptr_t)({handle})))"))
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.send" => {
            if arguments.len() != 4 { return Err("net.udp.send expects a handle, text, host and port".into()); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let (text_value, text_owned) = c_runtime_string_coercion(&arguments[1], parameters, locals, string_parameters, functions)?;
            let (host_value, host_owned) = c_runtime_string_coercion(&arguments[2], parameters, locals, string_parameters, functions)?;
            let port = c_runtime_expression(&arguments[3], parameters, locals, string_parameters, functions)?;
            let text_value = if text_owned { text_value } else { format!("cs_duplicate_text({text_value})") };
            let host_value = if host_owned { host_value } else { format!("cs_duplicate_text({host_value})") };
            Ok(format!("((double)cs_udp_send_owned_text_host((intptr_t)({handle}), {text_value}, {host_value}, {port}))"))
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.receive" => {
            if arguments.len() != 2 { return Err("net.udp.receive expects a handle and maximum byte count".into()); }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let maximum = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            Ok(format!("cs_udp_receive_dynamic((intptr_t)({handle}), {maximum})"))
        }
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                return c_runtime_expression(&method, parameters, locals, string_parameters, functions);
            }
            if let Some(function) = functions.get(name) {
                if function.runtime_kind.is_none() {
                    return Err(format!("Runtime-native function call '{name}' is not supported"));
                }
                fn argument_is_number(
                    expression: &parser::Expression,
                    parameters: &HashMap<String, usize>,
                    locals: &HashMap<String, String>,
                    string_parameters: &[bool],
                    functions: &HashMap<String, UserFunction>,
                ) -> bool {
                    match expression {
                        parser::Expression::Number(_) => true,
                        parser::Expression::Variable(variable) => locals.get(variable).is_some_and(|local|
                            !local.starts_with("@string:") && strip_runtime_array_marker(local).is_none()
                                && !local.starts_with("@globalstring:") && !local.starts_with("@globalarray:") && !local.starts_with("@globalboolean:"))
                            || (parameters.contains_key(variable) && !runtime_c_parameter_is_string(parameters, string_parameters, variable) && !locals.get(variable).is_some_and(|local| local.starts_with("@boolean:"))),
                        parser::Expression::Index(receiver, _) => c_runtime_expression_is_array(receiver, locals, functions),
                        parser::Expression::UnaryMinus(value) => argument_is_number(value, parameters, locals, string_parameters, functions),
                        parser::Expression::Binary { left, op, right } if matches!(op,
                            parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply
                            | parser::BinaryOp::Divide | parser::BinaryOp::Remainder
                        ) => argument_is_number(left, parameters, locals, string_parameters, functions)
                            && argument_is_number(right, parameters, locals, string_parameters, functions),
                        parser::Expression::Property { .. } => true,
                        parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "length" | "indexof") => true,
                        parser::Expression::Call { name, .. } => functions.get(name).is_some_and(|called| called.runtime_kind == Some(FunctionReturnKind::Number))
                            || matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send"),
                        _ => false,
                    }
                }
                for (index, argument) in arguments.iter().take(function.parameters.len()).enumerate() {
                    let matches_type = if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                        c_runtime_expression_is_array(argument, locals, functions)
                    } else if function.runtime_string_parameters.get(index).copied().unwrap_or(false) {
                        c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions)
                    } else {
                        argument_is_number(argument, parameters, locals, string_parameters, functions)
                    };
                    if !matches_type {
                        return Err(format!("Runtime-native function '{name}' received an argument with the wrong type"));
                    }
                }
                let mut prelude = Vec::new();
                let mut call_arguments = Vec::with_capacity(function.parameters.len());
                let mut cleanup = Vec::new();
                for (index, _parameter) in function.parameters.iter().enumerate() {
                    let Some(argument) = arguments.get(index) else {
                        call_arguments.push(if function.runtime_array_parameters.get(index).copied().unwrap_or(false)
                            || function.runtime_string_parameters.get(index).copied().unwrap_or(false) {
                            "NULL".to_owned()
                        } else if function.runtime_boolean_parameters.get(index).copied().unwrap_or(false) {
                            "INT32_MIN".to_owned()
                        } else {
                            "NAN".to_owned()
                        });
                        continue;
                    };
                    let value = if function.runtime_string_parameters.get(index).copied().unwrap_or(false)
                        || function.runtime_array_parameters.get(index).copied().unwrap_or(false)
                        || function.runtime_boolean_parameters.get(index).copied().unwrap_or(false) {
                        c_runtime_expression(argument, parameters, locals, string_parameters, functions)?
                    } else {
                        c_runtime_numeric_expression(argument, parameters, locals, string_parameters, functions)?
                    };
                    let takes_array = function.runtime_array_parameters.get(index).copied().unwrap_or(false);
                    let takes_string = function.runtime_string_parameters.get(index).copied().unwrap_or(false);
                    let owned = (takes_array || takes_string)
                        && c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions);
                    let temporary = format!("csc_call_arg_{index}");
                    if takes_array || (takes_string && owned) {
                        prelude.push(format!("char *{temporary} = {value};"));
                        if owned { cleanup.push(format!("free({temporary});")); }
                    } else if takes_string {
                        prelude.push(format!("const char *{temporary} = {value};"));
                    } else {
                        prelude.push(format!("double {temporary} = {value};"));
                    }
                    call_arguments.push(temporary);
                }
                let call = format!("{}({})", runtime_function_symbol(name), call_arguments.join(", "));
                if prelude.is_empty() {
                    Ok(call)
                } else {
                    let return_type = match function.runtime_kind.unwrap() {
                        FunctionReturnKind::Number => "double",
                        FunctionReturnKind::Boolean => "int32_t",
                        FunctionReturnKind::String => "char *",
                    };
                    Ok(format!(
                        "({{ {} {return_type} csc_call_result = {call}; {} csc_call_result; }})",
                        prelude.join(" "),
                        cleanup.join(" "),
                    ))
                }
            } else {
                let args = arguments.iter()
                    .map(|argument| match argument {
                        parser::Expression::String(value) => Ok(format!("{value:?}")),
                        _ => c_runtime_expression(argument, parameters, locals, string_parameters, functions),
                    })
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
                let builtin = match name.as_str() {
                    "abs" => "fabs", "round" => "round", "floor" => "floor", "ceil" => "ceil",
                    "sin" => "sin", "cos" => "cos", "tan" => "tan", "asin" => "asin",
                    "acos" => "acos", "atan" => "atan", "sqrt" => "sqrt", "pow" => "pow",
                    "numbertostring" => "cs_number_to_string", "numbertohexstring" => "cs_number_to_hex",
                    "stringtonumber" => "cs_string_to_number", "hexstringtonumber" => "cs_hex_to_number",
                    "time.sleep" => "cs_sleep_milliseconds",
                    _ => return Err(format!("Unsupported runtime-native call '{name}'")),
                };
                Ok(format!("{builtin}({args})"))
            }
        }
        _ => Err("Expression is not supported in a runtime-native function".into()),
    }
}

fn c_runtime_local_name(locals: &HashMap<String, String>, name: &str) -> Option<String> {
    locals.get(name).map(|local| local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local)).or_else(|| local.strip_prefix("@boolean:")).unwrap_or(local).to_owned())
}

fn c_runtime_numeric_expression(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> Result<String, String> {
    match expression {
        parser::Expression::Index(receiver, _) if c_runtime_expression_is_array(receiver, locals, functions) => {
            let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
            Ok(format!("cs_string_to_number_owned({value})"))
        }
        parser::Expression::UnaryMinus(value) => Ok(format!("(-({}))", c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)?)),
        parser::Expression::Binary { left, op, right } if matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder) => {
            let left = c_runtime_numeric_expression(left, parameters, locals, string_parameters, functions)?;
            let right = c_runtime_numeric_expression(right, parameters, locals, string_parameters, functions)?;
            if *op == parser::BinaryOp::Remainder { Ok(format!("fmod({left}, {right})")) }
            else {
                let operator = match op { parser::BinaryOp::Add => "+", parser::BinaryOp::Subtract => "-", parser::BinaryOp::Multiply => "*", parser::BinaryOp::Divide => "/", _ => unreachable!() };
                Ok(format!("({left} {operator} {right})"))
            }
        }
        _ => c_runtime_expression(expression, parameters, locals, string_parameters, functions),
    }
}
fn c_runtime_statements(
    statements: &[parser::Statement],
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
    string_return: bool,
    program_entry: bool,
    indent: usize,
) -> Result<String, String> {
    let pad = "    ".repeat(indent);
    let mut output = String::new();
    for statement in statements {
        match statement {
            parser::Statement::Return(expression) => {
                let mut value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                if string_return && (
                    matches!(expression, parser::Expression::String(_))
                        || !c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions)
                ) {
                    value = format!("cs_duplicate_text({value})");
                }
                if string_return {
                    output.push_str(&format!("{pad}{{ char *next_result = {value}; free(result); result = next_result; }}\n"));
                } else {
                    output.push_str(&format!("{pad}result = {value};\n"));
                }
            }
            parser::Statement::Print(expression) => {
                let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                let is_array = c_runtime_expression_is_array(expression, locals, functions);
                let is_string = c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions);
                let is_boolean = c_runtime_expression_is_boolean(expression, locals, functions);
                if is_array && matches!(expression, parser::Expression::Variable(name) if parameters.contains_key(name)) {
                    output.push_str(&format!("{pad}{{ char *printed = cs_array_to_display({value}); if (printed != NULL) {{ (void)cs_print(printed); free(printed); }} }}\n"));
                } else if is_array {
                    output.push_str(&format!("{pad}{{ char *printed = cs_array_to_display_owned({value}); if (printed != NULL) {{ (void)cs_print(printed); free(printed); }} }}\n"));
                } else if is_string && matches!(expression, parser::Expression::Variable(name) if parameters.contains_key(name)) {
                    output.push_str(&format!("{pad}(void)cs_print({value});\n"));
                } else if is_string && matches!(expression, parser::Expression::String(_)) {
                    output.push_str(&format!("{pad}(void)cs_print({value});\n"));
                } else if is_string {
                    output.push_str(&format!("{pad}{{ char *printed = {value}; if (printed != NULL) {{ (void)cs_print(printed); free(printed); }} }}\n"));
                } else if is_boolean {
                    output.push_str(&format!("{pad}(void)cs_print(({value}) ? \"true\" : \"false\");\n"));
                } else {
                    output.push_str(&format!("{pad}{{ char *printed = cs_number_to_string({value}); if (printed != NULL) {{ (void)cs_print(printed); free(printed); }} }}\n"));
                }
            }
            parser::Statement::FileWrite { path, contents, mode } => {
                let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let (contents_value, contents_owned) = c_runtime_string_coercion(contents, parameters, locals, string_parameters, functions)?;
                let path_free = !matches!(path, parser::Expression::String(_))
                    && !matches!(path, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name));
                let contents_free = contents_owned;
                let mode = if *mode == parser::WriteMode::Append { "ab" } else { "wb" };
                output.push_str(&format!(
                    "{pad}{{ const char *runtime_path = {path_value}; const char *runtime_contents = {contents_value}; if (runtime_path == NULL || runtime_contents == NULL) {{ (void)cs_stderr_write(\"Ceescript runtime error: file.write received a null value\\n\"); }} else {{ FILE *runtime_file = fopen(runtime_path, \"{mode}\"); if (runtime_file == NULL) {{ (void)cs_stderr_write(\"Ceescript runtime error: file.write failed\\n\"); }} else {{ size_t runtime_length = strlen(runtime_contents); if (fwrite(runtime_contents, 1, runtime_length, runtime_file) != runtime_length) (void)cs_stderr_write(\"Ceescript runtime error: file.write failed\\n\"); if (fclose(runtime_file) != 0) (void)cs_stderr_write(\"Ceescript runtime error: file.write failed\\n\"); }} }} {} {} }}\n",
                    if path_free { "free((void *)runtime_path);" } else { "" },
                    if contents_free { "free((void *)runtime_contents);" } else { "" },
                ));
            }
            parser::Statement::FileCreate(path) => {
                let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let path_free = !matches!(path, parser::Expression::String(_))
                    && !matches!(path, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name));
                output.push_str(&format!(
                    "{pad}{{ const char *runtime_path = {path_value}; FILE *runtime_file = runtime_path == NULL ? NULL : fopen(runtime_path, \"ab\"); if (runtime_file == NULL) (void)cs_stderr_write(\"Ceescript runtime error: file.create failed\\n\"); else if (fclose(runtime_file) != 0) (void)cs_stderr_write(\"Ceescript runtime error: file.create failed\\n\"); {} }}\n",
                    if path_free { "free((void *)runtime_path);" } else { "" },
                ));
            }
            parser::Statement::FileDelete(path) => {
                let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let path_free = !matches!(path, parser::Expression::String(_))
                    && !matches!(path, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name));
                output.push_str(&format!(
                    "{pad}{{ const char *runtime_path = {path_value}; if (runtime_path == NULL || remove(runtime_path) != 0) (void)cs_stderr_write(\"Ceescript runtime error: file.delete failed\\n\"); {} }}\n",
                    if path_free { "free((void *)runtime_path);" } else { "" },
                ));
            }
            parser::Statement::FileRename { source, destination } => {
                let source_value = c_runtime_expression(source, parameters, locals, string_parameters, functions)?;
                let destination_value = c_runtime_expression(destination, parameters, locals, string_parameters, functions)?;
                let source_free = !matches!(source, parser::Expression::String(_))
                    && !matches!(source, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name));
                let destination_free = !matches!(destination, parser::Expression::String(_))
                    && !matches!(destination, parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name));
                output.push_str(&format!(
                    "{pad}{{ const char *runtime_source = {source_value}; const char *runtime_destination = {destination_value}; if (runtime_source == NULL || runtime_destination == NULL || rename(runtime_source, runtime_destination) != 0) (void)cs_stderr_write(\"Ceescript runtime error: file.rename failed\\n\"); {} {} }}\n",
                    if source_free { "free((void *)runtime_source);" } else { "" },
                    if destination_free { "free((void *)runtime_destination);" } else { "" },
                ));
            }
                        parser::Statement::Exit(expression) => {
                if program_entry {
                    let code = c_runtime_numeric_expression(expression, parameters, locals, string_parameters, functions)?;
                    output.push_str(&format!("{pad}result = (double)((int32_t)({code})); goto csc_cleanup;\n"));
                } else {
                    output.push_str(&format!("{pad}goto csc_cleanup;\n"));
                }
            },
            parser::Statement::ExitApp(expression) => {
                let code = c_runtime_numeric_expression(expression, parameters, locals, string_parameters, functions)?;
                output.push_str(&format!("{pad}exit((int)({code}));\n"));
            },
            parser::Statement::Assign { name, value, .. }
            | parser::Statement::PrivateAssign { name, value } => {
                if matches!(statement, parser::Statement::Assign { constant: true, .. }) {
                    if parameters.contains_key(name) {
                        return Err(format!("Runtime-native constant '{name}' cannot replace a function parameter"));
                    }
                    if let Some(local) = locals.get(name).filter(|local| !local.starts_with("@global")) {
                        let local_name = local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local)).or_else(|| local.strip_prefix("@boolean:")).unwrap_or(local);
                        let escaped_name = name.replace('\\', "\\\\").replace('"', "\\\"");
                        output.push_str(&format!("{pad}if ({local_name}_initialized) {{ (void)cs_stderr_write(\"Ceescript runtime error: constant '{escaped_name}' cannot be reassigned\\n\"); exit(EXIT_FAILURE); }} {local_name}_initialized = 1;\n"));
                    }
                }
                if let Some(global_type) = locals.get(name).filter(|local| local.starts_with("@globalstring:") || local.starts_with("@globalarray:") || local.starts_with("@globalnumber:") || local.starts_with("@globalboolean:")) {
                    if global_type.starts_with("@globalstring:") || global_type.starts_with("@globalarray:") {
                        let (value_code, owned) = c_runtime_string_coercion(value, parameters, locals, string_parameters, functions)?;
                        let mark_constant = if matches!(statement, parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() };
                        output.push_str(&format!("{pad}{{ char *next_global = {value_code}; cs_global_set_string({name:?}, next_global);{mark_constant} {} }}\n",
                            if owned { "free(next_global);" } else { "" }));
                    } else {
                        let value_code = if global_type.starts_with("@globalboolean:") { c_runtime_expression(value, parameters, locals, string_parameters, functions)? } else { c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)? };
                        if global_type.starts_with("@globalboolean:") {
                            output.push_str(&format!("{pad}cs_global_set_boolean({name:?}, (int32_t)({value_code}));{}\n",
                                if matches!(statement, parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() }));
                        } else {
                            output.push_str(&format!("{pad}cs_global_set_number({name:?}, (double)({value_code}));{}\n",
                                if matches!(statement, parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() }));
                        }
                    }
                    continue;
                }
                let target = parameters.get(name).map(|index| format!("arg{index}"))
                    .or_else(|| c_runtime_local_name(locals, name))
                    .ok_or_else(|| format!("Unsupported runtime-native assignment target '{name}'"))?;
                let target_is_string = runtime_c_parameter_is_string(parameters, string_parameters, name)
                    || locals.get(name).is_some_and(|local| local.starts_with("@string:") || local.starts_with("@array"));
                let target_is_boolean = locals.get(name).is_some_and(|local| local.starts_with("@boolean:"));
                let value_code = if target_is_string || target_is_boolean {
                    c_runtime_expression(value, parameters, locals, string_parameters, functions)?
                } else {
                    c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)?
                };
                if target_is_string {
                    let value_code = if c_runtime_expression_is_owned_string(value, parameters, locals, string_parameters, functions) {
                        value_code
                    } else {
                        format!("cs_duplicate_text({value_code})")
                    };
                    output.push_str(&format!("{pad}{{ char *next_value = {value_code}; free({target}); {target} = next_value; }}\n"));
                } else {
                    output.push_str(&format!("{pad}{target} = {value_code};\n"));
                }
            }
            parser::Statement::Increment { name, amount } => {
                if locals.get(name).is_some_and(|local| local.starts_with("@globalnumber:")) {
                    output.push_str(&format!("{pad}cs_global_set_number({name:?}, cs_global_get_number({name:?}) + ({amount:?}));\n"));
                    continue;
                }
                let target = parameters.get(name).map(|index| format!("arg{index}"))
                    .or_else(|| c_runtime_local_name(locals, name))
                    .ok_or_else(|| format!("Unsupported runtime-native increment target '{name}'"))?;
                output.push_str(&format!("{pad}{target} += ({amount:?});\n"));
            }
            parser::Statement::CompoundAssign { name, op, value } => {
                if locals.get(name).is_some_and(|local| local.starts_with("@globalstring:") || local.starts_with("@globalarray:")) {
                    if *op != parser::BinaryOp::Add { return Err("String globals only support += in runtime-native functions".into()); }
                    let (right_value, right_owned) = c_runtime_string_coercion(value, parameters, locals, string_parameters, functions)?;
                    let concat = if right_owned { "cs_string_concat_owned" } else { "cs_string_concat_left_owned" };
                    output.push_str(&format!("{pad}{{ char *next_global = {concat}(cs_global_get_string_owned({name:?}), {right_value}); cs_global_set_string({name:?}, next_global); free(next_global); }}\n"));
                    continue;
                }
                if locals.get(name).is_some_and(|local| local.starts_with("@globalnumber:")) {
                    let value_code = c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)?;
                    let current = format!("cs_global_get_number({name:?})");
                    let next = match op {
                        parser::BinaryOp::Add => format!("{current} + ({value_code})"),
                        parser::BinaryOp::Subtract => format!("{current} - ({value_code})"),
                        parser::BinaryOp::Multiply => format!("{current} * ({value_code})"),
                        parser::BinaryOp::Divide => format!("{current} / ({value_code})"),
                        parser::BinaryOp::Remainder => format!("fmod({current}, ({value_code}))"),
                        _ => return Err("Unsupported runtime-native compound assignment operator".into()),
                    };
                    output.push_str(&format!("{pad}cs_global_set_number({name:?}, {next});\n"));
                    continue;
                }
                let target = parameters.get(name).map(|index| format!("arg{index}"))
                    .or_else(|| c_runtime_local_name(locals, name))
                    .ok_or_else(|| format!("Unsupported runtime-native compound assignment target '{name}'"))?;
                let value_expression = value;
                let target_owned = locals.get(name).is_some_and(|local| local.starts_with("@string:") || local.starts_with("@array"));
                let target_boolean = locals.get(name).is_some_and(|local| local.starts_with("@boolean:"));
                let value = if runtime_c_parameter_is_string(parameters, string_parameters, name) || target_owned || target_boolean {
                    c_runtime_expression(value_expression, parameters, locals, string_parameters, functions)?
                } else {
                    c_runtime_numeric_expression(value_expression, parameters, locals, string_parameters, functions)?
                };
                if (runtime_c_parameter_is_string(parameters, string_parameters, name) || target_owned) && *op == parser::BinaryOp::Add {
                    let (value, value_owned) = c_runtime_string_coercion(value_expression, parameters, locals, string_parameters, functions)?;
                    let helper = match (target_owned, value_owned) {
                        (true, true) => "cs_string_concat_owned",
                        (true, false) => "cs_string_concat_left_owned",
                        (false, true) => "cs_string_concat_right_owned",
                        (false, false) => "cs_string_concat",
                    };
                    output.push_str(&format!("{pad}{target} = {helper}({target}, {value});\n"));
                    continue;
                }
                match op {
                    parser::BinaryOp::Add => output.push_str(&format!("{pad}{target} += ({value});\n")),
                    parser::BinaryOp::Subtract => output.push_str(&format!("{pad}{target} -= ({value});\n")),
                    parser::BinaryOp::Multiply => output.push_str(&format!("{pad}{target} *= ({value});\n")),
                    parser::BinaryOp::Divide => output.push_str(&format!("{pad}{target} /= ({value});\n")),
                    parser::BinaryOp::Remainder => output.push_str(&format!("{pad}{target} = fmod({target}, ({value}));\n")),
                    _ => return Err("Unsupported runtime-native compound assignment operator".into()),
                }
            }
            parser::Statement::If { condition, then_branch, else_branch } => {
                output.push_str(&format!("{pad}if ({}) {{\n", c_runtime_expression(condition, parameters, locals, string_parameters, functions)?));
                output.push_str(&c_runtime_statements(then_branch, parameters, locals, string_parameters, functions, string_return, program_entry, indent + 1)?);
                if else_branch.is_empty() {
                    output.push_str(&format!("{pad}}}\n"));
                } else {
                    output.push_str(&format!("{pad}}} else {{\n"));
                    output.push_str(&c_runtime_statements(else_branch, parameters, locals, string_parameters, functions, string_return, program_entry, indent + 1)?);
                    output.push_str(&format!("{pad}}}\n"));
                }
            }
            parser::Statement::While { condition, body } => {
                output.push_str(&format!("{pad}while ({}) {{\n", c_runtime_expression(condition, parameters, locals, string_parameters, functions)?));
                output.push_str(&c_runtime_statements(body, parameters, locals, string_parameters, functions, string_return, program_entry, indent + 1)?);
                output.push_str(&format!("{pad}}}\n"));
            }
            parser::Statement::Break => output.push_str(&format!("{pad}break;\n")),
            parser::Statement::Continue => output.push_str(&format!("{pad}continue;\n")),
            parser::Statement::Expression(parser::Expression::Call { name, arguments })
                if name == "stdout.write" || name == "stderr.write" => {
                let value = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
                let writer = if name == "stdout.write" { "cs_stdout_write" } else { "cs_stderr_write" };
                if c_runtime_expression_is_owned_string(&arguments[0], parameters, locals, string_parameters, functions) {
                    output.push_str(&format!("{pad}{{ char *stream_text = {value}; if (stream_text != NULL) (void){writer}(stream_text); free(stream_text); }}\n"));
                } else {
                    output.push_str(&format!("{pad}(void){writer}({value});\n"));
                }
            }
            parser::Statement::Expression(expression @ parser::Expression::Call { name, .. })
                if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen" | "signal.wait") => {
                let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                output.push_str(&format!("{pad}{{ char *result_text = {value}; if (result_text != NULL) {{ (void)cs_print(result_text); free(result_text); }} }}\n"));
            }
            parser::Statement::Expression(expression) => {
                let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                if c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions)
                    && c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions) {
                    output.push_str(&format!("{pad}{{ char *discarded_result = {value}; free(discarded_result); }}\n"));
                } else {
                    output.push_str(&format!("{pad}(void){value};\n"));
                }
            }
            _ => return Err("Statement is not supported in a runtime-native function".into()),
        }
    }
    Ok(output)
}

fn generate_runtime_function_source(program: &parser::Program) -> Result<String, String> {
    let functions = collect_functions(&program.statements, &HashMap::new())?;
    let eligible = functions.iter()
        .filter(|(_, function)| function.runtime_kind.is_some())
        .collect::<Vec<_>>();
    if eligible.is_empty() { return Ok(String::new()); }

    let mut known = functions.iter()
        .filter_map(|(name, function)| function.runtime_kind.map(|kind| (name.clone(), kind)))
        .collect::<HashMap<_, _>>();
    for function in functions.values() {
        for (global, kind) in &function.runtime_global_types {
            known.entry(global.clone()).or_insert(*kind);
        }
    }
    let mut source = String::from("\n/* Runtime-native user functions. */\n");
    for (name, function) in &eligible {
        let return_type = match function.runtime_kind.unwrap() {
            FunctionReturnKind::Number => "double",
            FunctionReturnKind::Boolean => "int32_t",
            FunctionReturnKind::String => "char *",
        };
        let parameters = (0..function.parameters.len())
            .map(|index| {
                if function.runtime_array_parameters.get(index).copied().unwrap_or(false) { format!("char *arg{index}") }
                else if function.runtime_string_parameters.get(index).copied().unwrap_or(false) { format!("const char *arg{index}") }
                else { format!("double arg{index}") }
            })
            .collect::<Vec<_>>()
            .join(", ");
        source.push_str(&format!("{return_type} {}({});\n", runtime_function_symbol(name), if parameters.is_empty() { "void" } else { parameters.as_str() }));
    }

    for (name, function) in eligible {
        let return_type = match function.runtime_kind.unwrap() {
            FunctionReturnKind::Number => "double",
            FunctionReturnKind::Boolean => "int32_t",
            FunctionReturnKind::String => "char *",
        };
        let parameters = function.parameters.iter().enumerate()
            .map(|(index, parameter)| (parameter.clone(), index))
            .collect::<HashMap<_, _>>();
        let mut local_names = collect_runtime_private_names(&function.body).into_iter().collect::<Vec<_>>();

        if name == "__csc_internal_program_entry" {
            local_names.retain(|local| !function.runtime_global_types.contains_key(local));
        }
        local_names.sort();
        let string_local_names = collect_runtime_string_private_names(
            &function.body, &function.parameters, &function.runtime_string_parameters, &known,
        );
        let boolean_local_names = collect_runtime_boolean_private_names(&function.body, &known);
        let mut array_return_names = functions.iter()
            .filter_map(|(function_name, function)| function.runtime_array_return.then_some(function_name.clone()))
            .collect::<HashSet<_>>();
        array_return_names.extend(function.runtime_global_arrays.iter().cloned());
        let mut array_return_depths = functions.iter()
            .filter_map(|(function_name, function)| (function.runtime_array_return_depth > 0).then_some((function_name.clone(), function.runtime_array_return_depth)))
            .collect::<HashMap<_, _>>();
        for global in &function.runtime_global_arrays { array_return_depths.entry(global.clone()).or_insert(1); }
        let mut array_local_names = collect_runtime_array_private_names(
            &function.body, &function.parameters, &function.runtime_string_parameters, &known, &array_return_names,
        );
        let array_depths = collect_runtime_array_depth_private_names(
            &function.body, &function.parameters, &function.runtime_array_parameter_depths, &array_return_depths,
        );
        array_local_names.extend(array_depths.keys().cloned());
        let mut locals = local_names.iter().enumerate()
            .map(|(index, local)| (
                local.clone(),
                if array_local_names.contains(local) {
                    let depth = array_depths.get(local).copied().unwrap_or(1);
                    if depth > 1 { format!("@array{depth}:local{index}") } else { format!("@array:local{index}") }
                }
                else if string_local_names.contains(local) { format!("@string:local{index}") }
                else if boolean_local_names.contains(local) { format!("@boolean:local{index}") }
                else { format!("local{index}") },
            ))
            .collect::<HashMap<_, _>>();
        for (global, kind) in &function.runtime_global_types {
            if parameters.contains_key(global) || locals.contains_key(global) { continue; }
            let marker = match kind {
                FunctionReturnKind::String if function.runtime_global_arrays.contains(global) => format!("@globalarray:{global}"),
                FunctionReturnKind::String => format!("@globalstring:{global}"),
                FunctionReturnKind::Boolean => format!("@globalboolean:{global}"),
                FunctionReturnKind::Number => format!("@globalnumber:{global}"),
            };
            locals.insert(global.clone(), marker);
        }
        for (index, parameter) in function.parameters.iter().enumerate() {
            if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                let depth = function.runtime_array_parameter_depths.get(index).copied().unwrap_or(1).max(1);
                let marker = if depth > 1 { format!("@array{depth}:arg{index}") } else { format!("@array:arg{index}") };
                locals.insert(parameter.clone(), marker);
            }
        }
        let parameter_list = (0..function.parameters.len())
            .map(|index| {
                if function.runtime_array_parameters.get(index).copied().unwrap_or(false) { format!("char *arg{index}") }
                else if function.runtime_string_parameters.get(index).copied().unwrap_or(false) { format!("const char *arg{index}") }
                else { format!("double arg{index}") }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let initial = match function.runtime_kind.unwrap() { FunctionReturnKind::Boolean => "0", FunctionReturnKind::Number => "0.0", FunctionReturnKind::String => "NULL" };
        source.push_str(&format!("{return_type} {}({}) {{\n    {return_type} result = {initial};\n",
            runtime_function_symbol(name), if parameter_list.is_empty() { "void" } else { parameter_list.as_str() }));
        /* Array arguments arrive as owned values and are released at this call boundary. */
        for (name, local) in &locals {
            if parameters.contains_key(name) || local.starts_with("@global") { continue; }
            let local_name = local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local)).or_else(|| local.strip_prefix("@boolean:")).unwrap_or(local);
            if local.starts_with("@string:") || local.starts_with("@array") {
                source.push_str(&format!("    char *{local_name} = NULL;\n"));
            } else if local.starts_with("@boolean:") {
                source.push_str(&format!("    int32_t {local_name} = 0;\n"));
            } else {
                source.push_str(&format!("    double {local_name} = 0.0;\n"));
            }
            source.push_str(&format!("    int {local_name}_initialized = 0;\n"));
        }
        source.push_str(&c_runtime_statements(
            &function.body,
            &parameters,
            &locals,
            &function.runtime_string_parameters,
            &functions,
            function.runtime_kind == Some(FunctionReturnKind::String),
            name == "__csc_internal_program_entry",
            1,
        )?);
        source.push_str("csc_cleanup:\n");
        for (name, local) in &locals {
            if parameters.contains_key(name) || local.starts_with("@global") { continue; }
            if let Some(local_name) = local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local)) {
                source.push_str(&format!("    free({local_name});\n"));
            }
        }
        for (index, is_array) in function.runtime_array_parameters.iter().enumerate() {
            if *is_array {
                if function.runtime_kind == Some(FunctionReturnKind::String) {
                    source.push_str(&format!("    if (result != arg{index}) free(arg{index});\n"));
                } else {
                    source.push_str(&format!("    free(arg{index});\n"));
                }
            }
        }
        source.push_str("    return result;\n}\n");
    }
    Ok(source)
}

fn first_unsupported_runtime_statement_shape(
    function: &UserFunction,
    known_functions: &HashMap<String, FunctionReturnKind>,
) -> String {
    let mut locals = collect_runtime_private_names(&function.body);
    for (index, parameter) in function.parameters.iter().enumerate() {
        if function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
            locals.insert(format!("@array:{parameter}"));
        }
    }
    for local in collect_runtime_string_private_names(
        &function.body,
        &function.parameters,
        &function.runtime_string_parameters,
        known_functions,
    ) {
        locals.insert(format!("@string:{local}"));
    }
    for local in collect_runtime_boolean_private_names(&function.body, known_functions) {
        locals.insert(format!("@boolean:{local}"));
    }
    for local in collect_runtime_array_private_names(
        &function.body,
        &function.parameters,
        &function.runtime_string_parameters,
        known_functions,
        &function.runtime_global_arrays,
    ) {
        locals.insert(format!("@array:{local}"));
    }
    add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.parameters);
    fn expression_kind(expression: &parser::Expression) -> String {
        match expression {
            parser::Expression::Number(_) => "number".into(),
            parser::Expression::Boolean(_) => "boolean".into(),
            parser::Expression::String(_) => "string".into(),
            parser::Expression::Null => "null".into(),
            parser::Expression::Variable(name) => format!("variable:{name}"),
            parser::Expression::Call { name, arguments } => format!("call:{name}/{}({})", arguments.len(), arguments.iter().map(expression_kind).collect::<Vec<_>>().join(",")),
            parser::Expression::MethodCall { name, arguments, .. } => format!("method:{name}/{}", arguments.len()),
            parser::Expression::Binary { op, .. } => format!("binary:{op:?}"),
            parser::Expression::UnaryMinus(_) => "unary-minus".into(),
            parser::Expression::Array(items) => format!("array:{}", items.len()),
            parser::Expression::Index(_, _) => "index".into(),
            parser::Expression::Property { name, .. } => format!("property:{name}"),
            parser::Expression::FileRead(_) => "file-read".into(),
        }
    }

    fn find(
        statements: &[parser::Statement],
        function: &UserFunction,
        locals: &HashSet<String>,
        known_functions: &HashMap<String, FunctionReturnKind>,
    ) -> Option<String> {
        for statement in statements {
            if runtime_function_body_supported(
                std::slice::from_ref(statement),
                &function.parameters,
                locals,
                &function.runtime_string_parameters,
                known_functions,
            ) {
                continue;
            }
            match statement {
                parser::Statement::If { condition, then_branch, else_branch } => {
                    if let Some(shape) = find(then_branch, function, locals, known_functions) {
                        return Some(shape);
                    }
                    if let Some(shape) = find(else_branch, function, locals, known_functions) {
                        return Some(shape);
                    }
                    return Some(format!(
                        "if-condition[shape={}, boolean_shape={}, known_global_types={:?}]",
                        expression_kind(condition),
                        matches!(condition, parser::Expression::Boolean(_) | parser::Expression::Binary { op: parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual | parser::BinaryOp::And | parser::BinaryOp::Or, .. })
                            || matches!(condition, parser::Expression::MethodCall { name, .. } if matches!(name.as_str(), "contains" | "includes")),
                        function.runtime_global_types,
                    ));;
                }
                parser::Statement::While { body, .. } => {
                    if let Some(shape) = find(body, function, locals, known_functions) {
                        return Some(shape);
                    }
                }
                parser::Statement::Return(expression) => {
                    return Some(format!(
                        "return[value_shape={}, supported={}, inferred_type={:?}]",
                        expression_kind(expression),
                        runtime_function_body_supported(
                            &[parser::Statement::Return(expression.clone())],
                            &function.parameters,
                            locals,
                            &function.runtime_string_parameters,
                            known_functions,
                        ),
                        infer_function_return_kind(
                            &[parser::Statement::Return(expression.clone())],
                            &function.parameters,
                            locals,
                            &function.runtime_string_parameters,
                            known_functions,
                        ),
                    ));
                }
                parser::Statement::Print(expression) => {
                    return Some(format!(
                        "print[value_shape={}, supported={}]",
                        expression_kind(expression),
                        runtime_function_body_supported(
                            &[parser::Statement::Print(expression.clone())],
                            &function.parameters,
                            locals,
                            &function.runtime_string_parameters,
                            known_functions,
                        ),
                    ));
                }
                parser::Statement::Expression(expression) => {
                    if let parser::Expression::Call { name, arguments } = expression {
                        if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                            if let parser::Expression::MethodCall { receiver, name: method_name, .. } = method {
                                if let parser::Expression::Variable(receiver_name) = receiver.as_ref() {
                                    return Some(format!(
                                        "expression_statement[dotted_method={method_name},receiver={receiver_name},array_local={},string_local={},known_parameter={},locals={:?}]",
                                        runtime_local_is_array(locals, receiver_name),
                                        runtime_local_is_string(locals, receiver_name),
                                        function.parameters.contains(receiver_name),
                                        locals,
                                    ));
                                }
                            }
                        }
                    }
                    return Some(format!("expression_statement[value_shape={}]", expression_kind(expression)));
                }
                parser::Statement::Assign { name, value, constant } => {
                    let value_kind = if contains_string_expression(value, known_functions) {
                        "string"
                    } else {
                        "number-or-other"
                    };
                    let target_kind = if runtime_local_is_string(locals, name) {
                        "string"
                    } else if runtime_local_is_array(locals, name) {
                        "array"
                    } else if runtime_local_is_boolean(locals, name) {
                        "boolean"
                    } else {
                        "number-or-untyped"
                    };
                    let target_known = function.parameters.contains(name) || locals.contains(name);
                    let inferred_value_type = infer_function_return_kind(
                        &[parser::Statement::Return(value.clone())],
                        &function.parameters,
                        locals,
                        &function.runtime_string_parameters,
                        known_functions,
                    );
                    return Some(format!("assign[name={name},value={value_kind},value_shape={},inferred_value_type={inferred_value_type:?},constant={constant},target={target_kind},target_known={target_known},global_type={:?},known_globals={:?}]", expression_kind(value), function.runtime_global_types.get(name), function.runtime_global_types.keys().collect::<Vec<_>>()));
                }
                _ => {}
            }
            return Some(runtime_function_shape(std::slice::from_ref(statement)));
        }
        None
    }
    find(&function.body, function, &locals, known_functions)
        .unwrap_or_else(|| "unknown".to_string())
}

fn runtime_program_with_entry(program: &parser::Program) -> Result<parser::Program, String> {
    const ENTRY_NAME: &str = "__csc_internal_program_entry";
    if program.statements.iter().any(|statement| matches!(
        statement,
        parser::Statement::Function { name, .. } if name == ENTRY_NAME
    )) {
        return Err(format!("Function name '{ENTRY_NAME}' is reserved for the native program entry"));
    }
    let body = program.statements.iter()
        .filter(|statement| !matches!(
            statement,
            parser::Statement::Function { .. } | parser::Statement::FunctionAlias { .. }
        ))
        .cloned()
        .chain(std::iter::once(parser::Statement::Return(parser::Expression::Number(0.0))))
        .collect::<Vec<_>>();
    let mut runtime_program = program.clone();
    runtime_program.statements.push(parser::Statement::Function {
        name: ENTRY_NAME.to_string(),
        parameters: Vec::new(),
        body,
        private: true,
    });
    Ok(runtime_program)
}

fn compile_runtime_support(object: &Path, program: &parser::Program, opt_level: &str) -> Result<(PathBuf, PathBuf), String> {
    let source_path = object.with_extension("csc-runtime.c");
    let runtime_object = object.with_extension("csc-runtime.o");
    let mut runtime_source = include_str!("runtime.c").to_owned();
    let runtime_program = runtime_program_with_entry(program)?;
    let mut runtime_functions = collect_functions(&runtime_program.statements, &HashMap::new())?;
    infer_runtime_function_kinds(&mut runtime_functions, &runtime_program.statements);
    let entry_function = runtime_functions
        .get("__csc_internal_program_entry")
        .ok_or_else(|| "Native program entry function was not collected".to_string())?;
    if entry_function.runtime_kind.is_none() {
        return Err(format!(
            "Top-level program could not be lowered to native runtime code: {}; AST shape: {}; first unsupported operation: {}",
            runtime_function_rejection_reason(entry_function, &runtime_functions),
            runtime_function_shape(&entry_function.body),
            first_unsupported_runtime_statement_shape(entry_function, &runtime_functions.iter().filter_map(|(name, function)| function.runtime_kind.map(|kind| (name.clone(), kind))).collect())
        ));
    }
    let runtime_function_source = generate_runtime_function_source(&runtime_program)?;
    runtime_source.push_str(&runtime_function_source);
    let entry_symbol = runtime_function_symbol("__csc_internal_program_entry");
    runtime_source.push_str(&format!(
        "\nint main(int argc, char **argv) {{\n    cs_runtime_set_arguments(argc, argv);\n    cs_runtime_initialize();\n    double exit_code = {entry_symbol}();\n    if (!isfinite(exit_code) || exit_code < (double)INT_MIN || exit_code > (double)INT_MAX) return EXIT_FAILURE;\n    return (int)exit_code;\n}}\n"
    ));
    fs::write(&source_path, &runtime_source)
        .map_err(|e| format!("Could not write native runtime support source: {e}"))?;
    let compiler = "clang";
    let result = Command::new(compiler)
        .arg(format!("-O{opt_level}"))
        .arg("-c")
        .arg(&source_path)
        .arg("-o")
        .arg(&runtime_object)
        .output()
        .map_err(|e| format!("Could not start runtime support compiler '{compiler}': {e}"))?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let source_line = stderr.lines().find_map(|line| {
            let mut parts = line.split(':');
            let _path = parts.next()?;
            let line_number = parts.next()?.parse::<usize>().ok()?;
            let _column = parts.next()?;
            Some(line_number)
        });
        let source_context = source_line
            .and_then(|line| runtime_source.lines().nth(line.saturating_sub(1)).map(|text| format!("Generated C line {line}: {text}")))
            .unwrap_or_default();
        return Err(format!(
            "Could not compile Ceescript runtime support:\n{stderr}{source_context}"
        ));
    }
    Ok((source_path, runtime_object))
}

fn link_object(
    object: &Path,
    output: &Path,
    resource: Option<&Path>,
    runtime: Option<&Path>,
) -> Result<(), String> {
    let linker = "clang";
    let mut command = Command::new(linker);
    command.arg(object);
    if let Some(resource) = resource {
        command.arg(resource);
    }
    if let Some(runtime) = runtime {
        command.arg(runtime);
    }
    #[cfg(target_os = "windows")]
    command.args(["-lws2_32", "-lbcrypt", "-lbthprops", "-luser32", "-lshell32"]);
    #[cfg(not(target_os = "windows"))]
    command.arg("-lm");
    let result = command
        .arg("-o")
        .arg(output)
        .output()
        .map_err(|e| format!("Could not start linker '{linker}': {e}. Install LLVM/Clang and ensure clang is on PATH."))?;
    if !result.status.success() {
        return Err(format!(
            "Native linker failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    Ok(())
}

fn release_version_is_newer(candidate: &str, current: &str) -> bool {
    let numbers = |value: &str| -> Vec<u64> {
        value.trim_start_matches('v').split('.')
            .map(|part| part.chars().take_while(|ch| ch.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
            .collect()
    };
    numbers(candidate) > numbers(current)
}

fn print_update_banner() {
    let current = env!("CARGO_PKG_VERSION");
    let latest = Command::new("curl")
        .args(["--connect-timeout", "2", "--max-time", "4", "-fsSL", "https://api.github.com/repos/Ceebug/Ceescript/releases/latest"])
        .output().ok().filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|body| {
            let key = "\"tag_name\"";
            let start = body.find(key)? + key.len();
            let colon = body[start..].find(':')? + start;
            let quote = body[colon + 1..].find('\"')? + colon + 1;
            let end = body[quote + 1..].find('\"')? + quote + 1;
            Some(body[quote + 1..end].to_owned())
        });
    let Some(latest) = latest.filter(|version| release_version_is_newer(version, current)) else { return; };
    let lines = ["Update available!".to_owned(), format!("Current version: {current}"),
        format!("New version: {latest}"), "Download: github.com/Ceebug/Ceescript/releases/latest".to_owned()];
    let inner_width = lines.iter().map(|line| line.chars().count()).max().unwrap_or(0).max(40);
    let border = "─".repeat(inner_width + 2);
    println!("\x1b[38;2;230;201;14m╭{border}╮");
    for line in lines { println!("│ \x1b[97m{line:<inner_width$}\x1b[38;2;230;201;14m │"); }
    println!("╰{border}╯\x1b[0m");
}

fn usage() -> String {
    format!("\x1b[97m{}\x1b[0m", concat!(
        "Usage: csc <source.ces> [options]\n",
        "Options:\n",
        "  -o, --output <path>          Set executable output path\n",
        "  -ol, --opt-level <0|1|2|3>  Set optimization level (default: 2)\n",
        "  --reload                    Re-download remote imports instead of using the cache\n",
        "  --an, --app-name <name>     Set application name\n",
        "  --av, --app-version <version> Set application version metadata\n",
        "  --ad, --app-description <text> Set application description metadata\n",
        "  --aa, --app-author <name>    Set application author metadata\n",
        "  --i, --icon <path>           Set application icon\n",
        "  --v, --version                Show the compiler version\n",
        "  -h, --help                   Show this help\n"
    ))
}