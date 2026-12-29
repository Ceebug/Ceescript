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
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};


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
    let mut args = env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--__csc-update-helper") {
        args.next();
        return run_update_helper(args.collect());
    }
    print_update_banner();
    if args.peek().is_some_and(|arg| arg == "--update" || arg == "--u") {
        return update_csc();
    }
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
        .is_some_and(|arg| arg == "--help" || arg == "--h")
    {
        println!("{}", usage());
        return Ok(());
    }

    let mut input = None::<PathBuf>;
    let mut output = None::<PathBuf>;
    let mut opt_level = "2".to_owned();
    let mut metadata = AppMetadata::default();
    let mut reload_remote_modules = false;
    let mut target = CompilationTarget::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--reload" => reload_remote_modules = true,
            "--o" | "--output" => {
                output = Some(PathBuf::from(
                    args.next().ok_or("Expected a path after --output")?,
                ));
            }
            "--ol" | "--opt-level" => {
                opt_level = args
                    .next()
                    .ok_or("Expected 0, 1, 2, or 3 after --opt-level")?;
                if !matches!(opt_level.as_str(), "0" | "1" | "2" | "3") {
                    return Err("Optimization level must be 0, 1, 2, or 3".into());
                }
            }
            "--target" | "--t" => {
                target.triple = Some(args.next().ok_or("Expected a target triple after --target")?);
            }
            "--sysroot" => {
                target.sysroot = Some(PathBuf::from(args.next().ok_or("Expected a path after --sysroot")?));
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
            "--help" | "--h" => {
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

    target.validate()?;
    if target.triple.is_some() && metadata.has_values() {
        return Err("Application metadata is not supported with an explicit --target yet; compile without --app-* or --icon options.".into());
    }
    let source_path = input.ok_or_else(usage)?;
    let spinner = CompilationSpinner::start();

    let source = fs::read_to_string(&source_path)
        .map_err(|e| format!("Could not read '{}': {e}", source_path.display()))?;
    let source = namespace_private_symbols(&source, &private_namespace(&source_path.to_string_lossy()));
    let expanded_source = expand_imports(&source, &source_path, reload_remote_modules)?;
    let standard_library = namespace_private_symbols(include_str!("../libs.ces"), "standard_library");
    let standard_library_prefix = format!("{standard_library}\n");
    let source_line_offset = standard_library_prefix.matches('\n').count();
    let source = format!("{standard_library_prefix}{expanded_source}");
    let program = parser::parse_with_line_offset(&source, source_line_offset)?;

    let requested_output = output.unwrap_or_else(|| {
        let mut path = source_path.with_extension("");
        path.set_extension(if target.is_windows() { "exe" } else { "out" });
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

    let object_path = executable_path.with_extension(if target.is_windows() { "obj" } else { "o" });
    let (runtime_source_path, runtime_object_path) = compile_runtime_support(&object_path, &program, &opt_level, &target)?;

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
        &target,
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

#[derive(Clone)]
struct CompilationTarget {
    triple: Option<String>,
    sysroot: Option<PathBuf>,
}

impl Default for CompilationTarget {
    fn default() -> Self { Self { triple: None, sysroot: None } }
}

impl CompilationTarget {
    fn os(&self) -> &'static str {
        let Some(triple) = self.triple.as_deref() else { return env::consts::OS; };
        if triple.contains("windows") || triple.contains("mingw") { "windows" }
        else if triple.contains("android") { "unsupported" }
        else if triple.contains("darwin") || triple.contains("macos") { "macos" }
        else if triple.contains("linux") { "linux" }
        else { "unsupported" }
    }

    fn is_windows(&self) -> bool { self.os() == "windows" }
    fn is_linux(&self) -> bool { self.os() == "linux" }
    fn is_macos(&self) -> bool { self.os() == "macos" }

    fn validate(&self) -> Result<(), String> {
        let Some(triple) = self.triple.as_deref() else { return Ok(()); };
        if triple.is_empty() || !triple.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
            return Err(format!("Invalid target triple '{triple}'."));
        }
        if self.os() == "unsupported" {
            return Err(format!("Target triple '{triple}' does not identify a supported target OS (Linux, Windows, or macOS)."));
        }
        if self.is_linux() && !triple.split('-').any(|part| part == "musl") {
            return Err("Linux targets must use the musl ABI; use a target such as 'x86_64-linux-musl'.".into());
        }
        Ok(())
    }

    fn zig_target_triple(&self) -> Option<String> {
        let triple = self.triple.as_deref()?;
        let architecture = triple.split('-').next()?;
        let operating_system = match self.os() {
            "linux" => "linux",
            "windows" => "windows",
            "macos" => "macos",
            _ => return None,
        };
        let abi = match operating_system {
            "linux" => "musl",
            "windows" => "gnu",
            "macos" => return Some(format!("{architecture}-macos")),
            _ => unreachable!(),
        };
        Some(format!("{architecture}-{operating_system}-{abi}"))
    }

    fn apply_to(&self, command: &mut Command) {
        command.arg("cc");
        let target_triple = self.zig_target_triple().or_else(|| match env::consts::OS {
            "linux" => Some(format!("{}-linux-musl", env::consts::ARCH)),
            "windows" => Some(format!("{}-windows-gnu", env::consts::ARCH)),
            _ => None,
        });
        if let Some(triple) = target_triple {
            command.arg("-target").arg(triple);
        }
        if let Some(sysroot) = &self.sysroot {
            command.arg(format!("--sysroot={}", sysroot.display()));
        }
    }

    fn compiler_command(&self) -> Command {
        Command::new("zig")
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
            eprintln!("[Insert spinner here (This environment doesn't support it properly)] Compiling...");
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

    let tool = "zig";
    let result = Command::new(tool)
        .arg("rc")
        .arg("/fo")
        .arg(&resource_path)
        .arg(&rc_path)
        .output()
        .map_err(|e| format!("Could not start Windows resource compiler '{tool}': {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "Windows resource compiler failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let _ = fs::remove_file(&rc_path);
    Ok(resource_path)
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
    runtime_global_array_depths: HashMap<String, usize>,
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
            parser::Expression::Call { name: _, arguments } => {
                features.push("call".into());
                for argument in arguments { expression_shape(argument, features); }
            }
            parser::Expression::MethodCall { receiver, name: _, arguments } => {
                features.push("method".into());
                expression_shape(receiver, features);
                for argument in arguments { expression_shape(argument, features); }
            }
            parser::Expression::Property { receiver, name: _ } => {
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
            match parser::unwrap_statement(statement) {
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
                parser::Statement::Located { .. } => unreachable!("located statements are unwrapped before feature analysis"),
            }
        }
    }
    let mut features = Vec::new();
    visit(statements, &mut features);
    features.sort();
    features.dedup();
    features.join(", ")
}

fn runtime_function_symbol(name: &str) -> String {
    let encoded = name.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    format!("csc_user_fn_{encoded}")
}
fn collect_functions(statements: &[parser::Statement]) -> Result<HashMap<String, UserFunction>, String> {
    fn collect_variable_names(statements: &[parser::Statement], inside_function: bool, names: &mut HashSet<String>) {
        for statement in statements {
            match parser::unwrap_statement(statement) {
                parser::Statement::Assign { name, .. } => { names.insert(name.clone()); }
                parser::Statement::PrivateAssign { name, .. } if !inside_function => { names.insert(name.clone()); }
                parser::Statement::Function { body, .. } => collect_variable_names(body, true, names),
                parser::Statement::If { then_branch, else_branch, .. } => {
                    collect_variable_names(then_branch, inside_function, names);
                    collect_variable_names(else_branch, inside_function, names);
                }
                parser::Statement::While { body, .. } => collect_variable_names(body, inside_function, names),
                _ => {}
            }
        }
    }
    let mut variables = HashSet::new();
    collect_variable_names(statements, false, &mut variables);
    let mut functions = HashMap::new();
    let mut aliases = Vec::new();
    for statement in statements {
        match parser::unwrap_statement(statement) {
            parser::Statement::Function {
                name,
                parameters,
                body,
                private,
            } => {
                let _is_private_function = *private;
                if variables.contains(name) {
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
                            runtime_global_array_depths: HashMap::new(),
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
            if variables.contains(&alias) {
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

fn collect_runtime_private_names(statements: &[parser::Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    for statement in statements {
        match parser::unwrap_statement(statement) {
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

fn collect_runtime_constant_names(statements: &[parser::Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    for statement in statements {
        match parser::unwrap_statement(statement) {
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

fn add_runtime_global_locals(
    locals: &mut HashSet<String>,
    global_types: &HashMap<String, FunctionReturnKind>,
    global_arrays: &HashSet<String>,
    global_array_depths: &HashMap<String, usize>,
    parameters: &[String],
) {
    for (name, kind) in global_types {
        if parameters.contains(name) { continue; }
        locals.insert(name.clone());
        if global_arrays.contains(name) {
            let depth = global_array_depths.get(name).copied().unwrap_or(1);
            locals.insert(if depth > 1 { format!("@globalarray{depth}:{name}") } else { format!("@globalarray:{name}") });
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
                matches!(name.as_str(), "input" | "args.get" | "env.get" | "stdin.read" | "rpls" | "replacescreen" | "rplacescreen" | "numbertostring" | "numbertohexstring" | "random.secure" | "system.info" | "terminal.info" | "getconsolesize" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "net.receive" | "net.udp.receive" | "env.set" | "env.remove")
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            if let Some(rest) = local.strip_prefix("@globalarray") {
                let (depth, _) = rest.split_once(':')?;
                Some(depth.parse::<usize>().ok().filter(|depth| *depth >= 2).unwrap_or(1))
            } else if local.starts_with("@array:") {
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
    let other_parameters: HashSet<String> = HashSet::new();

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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
            let assignment = match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
                    let then_variables = current_variables.clone();
                    let else_variables = current_variables.clone();
                    visit_statements(then_branch, functions, &then_variables, hints, conflicts);
                    visit_statements(else_branch, functions, &else_variables, hints, conflicts);
                    current_variables.retain(|name, value_type| then_variables.get(name) == Some(value_type) && else_variables.get(name) == Some(value_type));
                }
                parser::Statement::While { condition, body } => {
                    visit_expression(condition, functions, &current_variables, hints, conflicts);
                    let body_variables = current_variables.clone();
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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


fn collect_runtime_global_arrays(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
) -> HashSet<String> {
    collect_runtime_global_array_depths(statements, functions)
        .into_keys()
        .collect()
}
fn collect_runtime_global_array_depths(
    statements: &[parser::Statement],
    functions: &HashMap<String, UserFunction>,
) -> HashMap<String, usize> {
    fn collect(
        statements: &[parser::Statement],
        in_function: bool,
        assignments: &mut Vec<(String, parser::Expression)>,
    ) {
        for statement in statements {
            match parser::unwrap_statement(statement) {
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
    fn expression_depth(
        expression: &parser::Expression,
        depths: &HashMap<String, usize>,
        functions: &HashMap<String, UserFunction>,
    ) -> usize {
        match expression {
            parser::Expression::Array(items) => {
                if items.is_empty() { return 1; }
                1 + items.iter()
                    .map(|item| expression_depth(item, depths, functions))
                    .max()
                    .unwrap_or(0)
            }
            parser::Expression::Variable(name) => depths.get(name).copied().unwrap_or(0),
            parser::Expression::Index(receiver, _) =>
                expression_depth(receiver, depths, functions).saturating_sub(1),
            parser::Expression::MethodCall { receiver, name, .. }
                if matches!(name.as_str(), "slice" | "splice") =>
                expression_depth(receiver, depths, functions),
            parser::Expression::Call { name, arguments } => {
                if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                    expression_depth(&method, depths, functions)
                } else if matches!(name.as_str(), "file.list" | "getkey") {
                    1
                } else {
                    functions.get(name).map(|function| function.runtime_array_return_depth).unwrap_or(0)
                }
            }
            _ => 0,
        }
    }
    let mut assignments = Vec::new();
    collect(statements, false, &mut assignments);
    let mut depths = HashMap::<String, usize>::new();
    for _ in 0..assignments.len().max(1) {
        let mut changed = false;
        for (name, expression) in &assignments {
            let depth = expression_depth(expression, &depths, functions);
            if depth > depths.get(name).copied().unwrap_or(0) {
                depths.insert(name.clone(), depth);
                changed = true;
            }
        }
        if !changed { break; }
    }
    depths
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
            match parser::unwrap_statement(statement) {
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
            match parser::unwrap_statement(statement) {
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
        statements.iter().any(|statement| match parser::unwrap_statement(statement) {
            parser::Statement::Exit(_) | parser::Statement::ExitApp(_) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_function_exit(then_branch) || has_function_exit(else_branch),
            parser::Statement::While { body, .. } => has_function_exit(body),
            _ => false,
        })
    }
    fn has_return(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match parser::unwrap_statement(statement) {
            parser::Statement::Return(_) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_return(then_branch) || has_return(else_branch),
            parser::Statement::While { body, .. } => has_return(body),
            _ => false,
        })
    }
    fn infer_base_return_kind(statements: &[parser::Statement], functions: &HashMap<String, UserFunction>) -> Option<FunctionReturnKind> {
        fn collect(statements: &[parser::Statement], functions: &HashMap<String, UserFunction>, kind: &mut Option<FunctionReturnKind>, has_call: &mut bool, invalid: &mut bool) {
            for statement in statements {
                match parser::unwrap_statement(statement) {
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
        statements.iter().any(|statement| match parser::unwrap_statement(statement) {
            parser::Statement::Return(parser::Expression::Number(_)) => true,
            parser::Statement::If { then_branch, else_branch, .. } => has_numeric_base_return(then_branch) || has_numeric_base_return(else_branch),
            parser::Statement::While { body, .. } => has_numeric_base_return(body),
            _ => false,
        })
    }
    fn has_numeric_operation_return(statements: &[parser::Statement]) -> bool {
        statements.iter().any(|statement| match parser::unwrap_statement(statement) {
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
                match parser::unwrap_statement(statement) {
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
    let global_arrays = collect_runtime_global_arrays(statements, functions);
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
    let mut global_array_depths = collect_runtime_global_array_depths(statements, functions);
    for (name, depth) in &global_array_depths {
        array_return_depths
            .entry(name.clone())
            .and_modify(|known| *known = (*known).max(*depth))
            .or_insert(*depth);
    }
    for _ in 0..functions.len().max(1) {
        let mut changed = false;
        for (name, function) in functions.iter() {
            if !function.runtime_array_return { continue; }
            let depth = infer_function_array_return_depth(function, &array_return_depths);
            let previous = array_return_depths.get(name).copied().unwrap_or(1);
            if depth > previous {
                array_return_depths.insert(name.clone(), depth);
                changed = true;
            }
        }
        for (name, function) in functions.iter_mut() {
            function.runtime_array_return_depth = array_return_depths.get(name).copied().unwrap_or(0);
        }
        if !changed { break; }
    }
    global_array_depths = collect_runtime_global_array_depths(statements, functions);
    for (name, depth) in &global_array_depths {
        array_return_depths
            .entry(name.clone())
            .and_modify(|known| *known = (*known).max(*depth))
            .or_insert(*depth);
    }
    for function in functions.values_mut() {
        function.runtime_global_array_depths = global_array_depths.clone();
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
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.runtime_global_array_depths, &function.parameters);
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
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.runtime_global_array_depths, &function.parameters);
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
            add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.runtime_global_array_depths, &function.parameters);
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
    let refined_global_arrays = collect_runtime_global_arrays(statements, functions);
    let refined_global_array_depths = collect_runtime_global_array_depths(statements, functions);
    for function in functions.values_mut() {
        function.runtime_global_types = refined_global_types.clone();
        function.runtime_global_arrays = refined_global_arrays.clone();
        function.runtime_global_array_depths = refined_global_array_depths.clone();
    }
    if refined_global_types != global_types
        || refined_global_arrays != global_arrays
        || refined_global_array_depths != global_array_depths
    {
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
            match parser::unwrap_statement(statement) {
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
    add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.runtime_global_array_depths, &function.parameters);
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
            parser::Expression::Call { name, .. } if matches!(name.as_str(), "net.receive" | "net.udp.receive" | "input" | "args.get" | "env.get" | "getconsolesize" | "stdin.read" | "numbertostring" | "numbertohexstring" | "random.secure" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "warn" | "info" | "listinput" | "file.list" | "getkey" | "file.watch" | "serial.read" | "serial.write" | "bluetooth.scan" | "bluetooth.pair" | "signal.wait" | "env.set" | "env.remove") => Some(FunctionReturnKind::String),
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
            match parser::unwrap_statement(statement) {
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
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "process.start" =>
                !arguments.is_empty()
                    && expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && arguments[1..].iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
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

    fn truthy_expression_supported(
        expression: &parser::Expression,
        parameters: &[String],
        locals: &HashSet<String>,
        string_parameters: &[bool],
        known: &HashMap<String, FunctionReturnKind>,
    ) -> bool {
        matches!(expression, parser::Expression::Null)
            || expression_returns_boolean(expression, locals, known)
            || numeric_expression_supported(expression, parameters, locals, string_parameters, known)
            || printable_string_expression(expression, parameters, locals, string_parameters, known)
            || contains_string_expression(expression, known)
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
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "listinput" =>
                !arguments.is_empty() && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") =>
                arguments.len() == 1 && printable_string_expression(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "getconsolesize" =>
                arguments.is_empty() || (arguments.len() == 1 && (
                    matches!(&arguments[0], parser::Expression::Variable(axis) if axis == "x" || axis == "y")
                        || expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                )),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "stdin.read" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear") =>
                arguments.is_empty(),

            parser::Expression::Call { name, arguments } if name == "stdout.write" || name == "stderr.write" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "error" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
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
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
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
                let strict_equality = matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual);
                let string_comparison = matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual)
                    && printable_string_expression(left, parameters, locals, string_parameters, known)
                    && printable_string_expression(right, parameters, locals, string_parameters, known);
                let string_addition = *op == parser::BinaryOp::Add
                    && (printable_string_expression(left, parameters, locals, string_parameters, known)
                        || printable_string_expression(right, parameters, locals, string_parameters, known));
                let numeric_operation = matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder | parser::BinaryOp::Equal | parser::BinaryOp::NotEqual | parser::BinaryOp::Greater | parser::BinaryOp::Less | parser::BinaryOp::GreaterEqual | parser::BinaryOp::LessEqual)
                    && numeric_expression_supported(left, parameters, locals, string_parameters, known)
                    && numeric_expression_supported(right, parameters, locals, string_parameters, known);
                if strict_equality || string_comparison || (string_addition && !numeric_operation) || numeric_operation {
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
                    && expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && expression_supported(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.open" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.send" =>
                arguments.len() == 2
                    && expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && expression_supported(&arguments[1], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.receive" || name == "net.udp.receive" =>
                arguments.len() == 2 && arguments.iter().all(|argument| numeric_expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "net.close" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "net.udp.send" =>
                arguments.len() == 4
                    && numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[1], parameters, locals, string_parameters, known)
                    && printable_string_expression(&arguments[2], parameters, locals, string_parameters, known)
                    && numeric_expression_supported(&arguments[3], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if matches!(name.as_str(), "stdin.read" | "system.info" | "terminal.info" | "cursor.hide" | "cursor.show" | "cls" | "clearscreen" | "clear" | "getkey") =>
                arguments.is_empty(),
            parser::Expression::Call { name, arguments } if name == "getconsolesize" =>
                arguments.is_empty() || (arguments.len() == 1 && (
                    matches!(&arguments[0], parser::Expression::Variable(axis) if axis == "x" || axis == "y")
                        || expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                )),
            parser::Expression::Call { name, arguments } if name == "error" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "args.get" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "process.start" =>
                !arguments.is_empty()
                    && expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    && arguments[1..].iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "process.wait" || name == "process.kill" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "file.isdir" || name == "input" || name == "env.get" || name == "warn" || name == "info" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "listinput" =>
                !arguments.is_empty() && arguments.iter().all(|argument| printable_string_expression(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if runtime_dotted_method_expression(name, arguments).is_some() => {
                let method = runtime_dotted_method_expression(name, arguments).unwrap();
                expression_supported(&method, parameters, locals, string_parameters, known)
            }
            parser::Expression::Call { name, arguments } if known.contains_key(name) =>
                arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "numbertostring" || name == "numbertohexstring" =>
                arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
            parser::Expression::Call { name, arguments } if name == "random.secure" =>
                arguments.len() == 1 && (numeric_expression_supported(&arguments[0], parameters, locals, string_parameters, known)
                    || expression_supported(&arguments[0], parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } if known.get(name).is_some_and(|kind| *kind != FunctionReturnKind::String) =>
                arguments.iter().all(|argument| expression_supported(argument, parameters, locals, string_parameters, known)),
            parser::Expression::Call { name, arguments } => {
                matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "stringtonumber" | "hexstringtonumber" | "time.sleep" | "process.start" | "process.wait" | "process.kill" | "net.tcp.connect" | "net.udp.open" | "net.send" | "net.close" | "net.udp.send")
                    && arguments.iter().all(|argument| !contains_string_expression(argument, known) && expression_supported(argument, parameters, locals, string_parameters, known))
            }
            _ => false,
        }
    }

    statements.iter().all(|statement| match parser::unwrap_statement(statement) {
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
                && if locals.get(name).is_some_and(|local| local.starts_with("@globalstring:") || local.starts_with("@globalarray")) {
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
                && truthy_expression_supported(condition, parameters, locals, string_parameters, known)
                && runtime_function_body_supported(then_branch, parameters, locals, string_parameters, known)
                && runtime_function_body_supported(else_branch, parameters, locals, string_parameters, known),
        parser::Statement::While { condition, body } =>
            expression_supported(condition, parameters, locals, string_parameters, known)
                && truthy_expression_supported(condition, parameters, locals, string_parameters, known)
                && runtime_function_body_supported(body, parameters, locals, string_parameters, known),
        parser::Statement::Expression(parser::Expression::Call { name, arguments }) if name == "error" =>
            arguments.len() == 1 && expression_supported(&arguments[0], parameters, locals, string_parameters, known),
        parser::Statement::Expression(parser::Expression::Call { name, .. })
            if matches!(name.as_str(), "stdout.write" | "stderr.write" | "net.receive" | "net.udp.receive" | "serial.read" | "serial.write") => true,
        parser::Statement::Expression(expression) =>
            expression_supported(expression, parameters, locals, string_parameters, known)
                || printable_string_expression(expression, parameters, locals, string_parameters, known),
        _ => false,
    })
}


fn c_runtime_expression_is_resource(expression: &parser::Expression) -> bool {
    matches!(
        expression,
        parser::Expression::Call { name, .. }
            if matches!(name.as_str(), "process.start" | "net.tcp.connect" | "net.udp.open")
    )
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
                    && !locals.get(name).is_some_and(|local| local.starts_with("@boolean:") || local.starts_with("@globalboolean:") || local.starts_with("@array") || local.starts_with("@globalarray"))
            } else {
                locals.get(name).is_some_and(|local| !local.starts_with("@string:") && !local.starts_with("@globalstring:") && !local.starts_with("@boolean:") && !local.starts_with("@globalboolean:") && !local.starts_with("@array") && !local.starts_with("@globalarray"))
            }
        }
        parser::Expression::Index(receiver, _) => c_runtime_expression_is_array(receiver, locals, functions),
        parser::Expression::UnaryMinus(value) => c_runtime_expression_is_numeric(value, parameters, locals, string_parameters, functions),
        parser::Expression::Binary { left, op, right } if matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder) =>
            c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                && c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions),
        parser::Expression::MethodCall { name, .. } if name == "length" || name == "indexof" => true,
        parser::Expression::Property { name, .. } if name == "length" => true,
        parser::Expression::Call { name, arguments } => {
            if let Some(method) = runtime_dotted_method_expression(name, arguments) {
                return c_runtime_expression_is_numeric(&method, parameters, locals, string_parameters, functions);
            }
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
            || locals.get(name).is_some_and(|local| local.starts_with("@string:") || local.starts_with("@array") || local.starts_with("@globalstring:") || local.starts_with("@globalarray")),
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

fn c_runtime_expression_is_plain_string(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> bool {
    !matches!(expression, parser::Expression::Null)
        && !c_runtime_expression_is_array(expression, locals, functions)
        && c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions)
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

fn c_runtime_expression_supports_truthiness(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> bool {
    matches!(expression, parser::Expression::Null)
        || c_runtime_expression_is_boolean(expression, locals, functions)
        || c_runtime_expression_is_numeric(expression, parameters, locals, string_parameters, functions)
        || c_runtime_expression_is_array(expression, locals, functions)
        || c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions)
}

fn c_runtime_truthy_expression(
    expression: &parser::Expression,
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
) -> Result<String, String> {
    if matches!(expression, parser::Expression::Null) {
        return Ok("0".into());
    }
    let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
    if c_runtime_expression_is_boolean(expression, locals, functions) {
        return Ok(value);
    }
    if c_runtime_expression_is_array(expression, locals, functions) {
        let cleanup = if c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions) {
            "free(csc_truth_value);"
        } else {
            ""
        };
        return Ok(format!(
            "({{ char *csc_truth_value = {value}; int csc_truth_result = csc_truth_value != NULL && cs_array_length(csc_truth_value) != 0; {cleanup} csc_truth_result; }})"
        ));
    }
    if c_runtime_expression_is_string(expression, parameters, locals, string_parameters, functions) {
        let cleanup = if c_runtime_expression_is_owned_string(expression, parameters, locals, string_parameters, functions) {
            "free(csc_truth_value);"
        } else {
            ""
        };
        return Ok(format!(
            "({{ char *csc_truth_value = {value}; int csc_truth_result = csc_truth_value != NULL && csc_truth_value[0] != '\\0'; {cleanup} csc_truth_result; }})"
        ));
    }
    if c_runtime_expression_is_numeric(expression, parameters, locals, string_parameters, functions) {
        return Ok(format!("({{ double csc_truth_number = {value}; !isnan(csc_truth_number) && csc_truth_number != 0.0; }})"));
    }
    Err("Condition must be a supported value".into())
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
        let expression = match parsed.statements.first().map(parser::unwrap_statement) {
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
        parser::Expression::Null => Ok("NULL".into()),
        parser::Expression::Array(items) => {
            if items.is_empty() {
                return Ok("cs_array_build_owned(NULL, 0)".into());
            }
            let mut declarations = Vec::new();
            let mut values = Vec::new();
            for (index, item) in items.iter().enumerate() {
                let value = if matches!(item, parser::Expression::Null) {
                    "cs_duplicate_text(\"null\")".to_owned()
                } else {
                    let value = c_runtime_expression(item, parameters, locals, string_parameters, functions)?;
                    if c_runtime_expression_is_array(item, locals, functions) {
                        let owned = c_runtime_expression_is_owned_string(item, parameters, locals, string_parameters, functions);
                        let value = if owned { value } else { format!("cs_duplicate_text({value})") };
                        format!("cs_array_mark_nested_owned({value})")
                    } else if c_runtime_expression_is_boolean(item, locals, functions) {
                        format!("cs_boolean_to_string({value})")
                    } else if c_runtime_expression_is_string(item, parameters, locals, string_parameters, functions) {
                        if c_runtime_expression_is_owned_string(item, parameters, locals, string_parameters, functions) {
                            value
                        } else {
                            format!("cs_duplicate_text({value})")
                        }
                    } else {
                        format!("cs_number_to_string({value})")
                    }
                };
                let temporary = format!("csc_array_value_{index}");
                declarations.push(format!("char *{temporary} = {value};"));
                values.push(temporary);
            }
            Ok(format!(
                "({{ {} cs_array_build_owned((char *[]){{{}}}, {}); }})",
                declarations.join(" "),
                values.join(", "),
                values.len()
            ))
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
            let receiver_type = if owned { "char *" } else { "const char *" };
            Ok(format!(
                "({{ {receiver_type} csc_index_receiver = {array_value}; double csc_index_value = {index_value}; {helper}(csc_index_receiver, csc_index_value); }})"
            ))
        }
        parser::Expression::FileRead(path) => {
            if !c_runtime_expression_is_plain_string(path, parameters, locals, string_parameters, functions) {
                return Err("file.read path must be a string".into());
            }
            match &**path {
                parser::Expression::String(value) => Ok(format!("cs_file_read_text_checked({value:?})")),
                parser::Expression::Variable(name) if runtime_c_parameter_is_string(parameters, string_parameters, name) => {
                    Ok(format!("cs_file_read_text_checked(arg{})", parameters[name]))
                }
                _ => {
                    let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                    Ok(format!("cs_file_read_checked_owned_path({path_value})"))
                }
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
                if local.starts_with("@globalstring:") {
                    format!("cs_global_get_string_owned({name:?})")
                } else if local.starts_with("@globalarray") {
                    format!("cs_global_get_array_owned({name:?})")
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
                    let receiver_type = if receiver_owned { "char *" } else { "const char *" };
                    let call = if c_runtime_expression_is_array(receiver, locals, functions) {
                        if receiver_owned {
                            "cs_array_slice_owned(csc_slice_receiver, csc_slice_start, csc_slice_end)"
                        } else {
                            "cs_array_slice(csc_slice_receiver, csc_slice_start, csc_slice_end)"
                        }
                    } else if receiver_owned {
                        "cs_utf8_substring_dynamic_owned(csc_slice_receiver, csc_slice_start, csc_slice_end)"
                    } else {
                        "cs_utf8_substring_dynamic(csc_slice_receiver, csc_slice_start, csc_slice_end)"
                    };
                    Ok(format!(
                        "({{ {receiver_type} csc_slice_receiver = {receiver_value}; double csc_slice_start = {start}; double csc_slice_end = {end}; {call}; }})"
                    ))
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
                    let nested_receiver = matches!(receiver.as_ref(), parser::Expression::Index(_, _));
                    let (variable, target, global_array, mut declarations) = match receiver.as_ref() {
                        parser::Expression::Variable(variable) => {
                            let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray")) else {
                                return Err("Runtime-native array insertion requires a mutable array receiver".into());
                            };
                            (variable.clone(), strip_runtime_array_marker(local).unwrap_or(variable).to_owned(), local.starts_with("@globalarray"), Vec::new())
                        }
                        parser::Expression::Index(parent, index) => {
                            let parser::Expression::Variable(variable) = parent.as_ref() else {
                                return Err("Nested runtime-native array mutation requires a named parent array".into());
                            };
                            let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray")) else {
                                return Err("Nested runtime-native array mutation requires a mutable parent array".into());
                            };
                            let parent_value = c_runtime_expression(parent, parameters, locals, string_parameters, functions)?;
                            let index_value = c_runtime_numeric_expression(index, parameters, locals, string_parameters, functions)?;
                            let setup = vec![
                                format!("char *csc_parent_array = {parent_value};"),
                                format!("double csc_parent_index = {index_value};"),
                                "char *csc_nested_array = cs_array_get_dynamic_owned(csc_parent_array, csc_parent_index);".to_owned(),
                                "if (csc_nested_array == NULL) cs_runtime_fail(\"Nested array insertion receiver is not an array\");".to_owned(),
                            ];
                            (variable.clone(), strip_runtime_array_marker(local).unwrap_or(variable).to_owned(), local.starts_with("@globalarray"), setup)
                        }
                        _ => return Err("Runtime-native array insertion requires a mutable array receiver".into()),
                    };
                    let mut items = Vec::new();
                    for (index, argument) in arguments.iter().enumerate() {
                        let value = if matches!(argument, parser::Expression::Null) {
                            "cs_duplicate_text(\"null\")".to_owned()
                        } else {
                            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                            if c_runtime_expression_is_array(argument, locals, functions) {
                                let owned = c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions);
                                let value = if owned { value } else { format!("cs_duplicate_text({value})") };
                                format!("cs_array_mark_nested_owned({value})")
                            } else if c_runtime_expression_is_boolean(argument, locals, functions) {
                                format!("cs_boolean_to_string({value})")
                            } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                                if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) { value }
                                else { format!("cs_duplicate_text({value})") }
                            } else {
                                format!("cs_number_to_string({value})")
                            }
                        };
                        let temporary = format!("csc_array_item_{index}");
                        declarations.push(format!("char *{temporary} = {value};"));
                        items.push(temporary);
                    }
                    let prepend = if matches!(name.as_str(), "prepend" | "unshift") { 1 } else { 0 };
                    let call = if nested_receiver {
                        let commit = if global_array {
                            format!("cs_global_array_splice_owned_ref({variable:?}, csc_parent_index, 1, (char *[]){{ csc_nested_array }}, 1)")
                        } else {
                            format!("cs_array_splice_owned_ref(&{target}, csc_parent_index, 1, (char *[]){{ csc_nested_array }}, 1)")
                        };
                        format!(
                            "double csc_nested_length = cs_array_insert_owned_ref(&csc_nested_array, (char *[]){{{}}}, {}, {prepend}); if (!isfinite(csc_nested_length)) {{ free(csc_nested_array); cs_runtime_fail(\"Nested array insertion failed\"); }} csc_nested_array = cs_array_mark_nested_owned(csc_nested_array); if (csc_nested_array == NULL) cs_runtime_fail(\"Nested array allocation failed\"); char *csc_removed_nested = {commit}; if (csc_removed_nested == NULL) cs_runtime_fail(\"Nested array update failed\"); free(csc_removed_nested); csc_nested_length",
                            items.join(", "),
                            items.len()
                        )
                    } else if global_array {
                        format!("cs_global_array_insert_owned_ref({variable:?}, (char *[]){{{}}}, {}, {prepend})", items.join(", "), items.len())
                    } else {
                        format!("cs_array_insert_owned_ref(&{target}, (char *[]){{{}}}, {}, {prepend})", items.join(", "), items.len())
                    };
                    Ok(format!("({{ {} {call}; }})", declarations.join(" ")))
                }
                "splice" if arguments.len() >= 2 => {
                    let parser::Expression::Variable(variable) = receiver.as_ref() else {
                        return Err("Runtime-native array splice requires a mutable local array receiver".into());
                    };
                    let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray")) else {
                        return Err("Runtime-native array splice requires a mutable array receiver".into());
                    };
                    let target = strip_runtime_array_marker(local).unwrap_or(variable);
                    let global_array = local.starts_with("@globalarray");
                    let start = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
                    let remove_count = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
                    let mut declarations = vec![
                        format!("double csc_array_start = {start};"),
                        format!("double csc_array_remove_count = {remove_count};"),
                    ];
                    let mut items = Vec::new();
                    for (index, argument) in arguments[2..].iter().enumerate() {
                        let value = if matches!(argument, parser::Expression::Null) {
                            "cs_duplicate_text(\"null\")".to_owned()
                        } else {
                            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                            if c_runtime_expression_is_array(argument, locals, functions) {
                                let owned = c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions);
                                let value = if owned { value } else { format!("cs_duplicate_text({value})") };
                                format!("cs_array_mark_nested_owned({value})")
                            } else if c_runtime_expression_is_boolean(argument, locals, functions) {
                                format!("cs_boolean_to_string({value})")
                            } else if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                                if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) { value }
                                else { format!("cs_duplicate_text({value})") }
                            } else {
                                format!("cs_number_to_string({value})")
                            }
                        };
                        let temporary = format!("csc_splice_item_{index}");
                        declarations.push(format!("char *{temporary} = {value};"));
                        items.push(temporary);
                    }
                    let call = if global_array {
                        format!("cs_global_array_splice_owned_ref({variable:?}, csc_array_start, csc_array_remove_count, (char *[]){{{}}}, {})", items.join(", "), items.len())
                    } else {
                        format!("cs_array_splice_owned_ref(&{target}, csc_array_start, csc_array_remove_count, (char *[]){{{}}}, {})", items.join(", "), items.len())
                    };
                    Ok(format!("({{ {} {call}; }})", declarations.join(" ")))
                }
                "pop" | "shift" if arguments.is_empty() => {
                    let parser::Expression::Variable(variable) = receiver.as_ref() else {
                        return Err(format!("Runtime-native array '{name}' requires a mutable local array receiver"));
                    };
                    let Some(local) = locals.get(variable).filter(|local| local.starts_with("@array") || local.starts_with("@globalarray")) else {
                        return Err(format!("Runtime-native array '{name}' requires a mutable array receiver"));
                    };
                    if local.starts_with("@globalarray") {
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
                    let receiver_type = if receiver_owned { "char *" } else { "const char *" };
                    let needle_type = if needle_owned { "char *" } else { "const char *" };
                    Ok(format!(
                        "({{ {receiver_type} csc_method_receiver = {receiver_value}; {needle_type} csc_method_needle = {needle}; (double){helper}(csc_method_receiver, csc_method_needle); }})"
                    ))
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
                    let receiver_type = if receiver_owned { "char *" } else { "const char *" };
                    let needle_type = if needle_owned { "char *" } else { "const char *" };
                    Ok(format!(
                        "({{ {receiver_type} csc_method_receiver = {receiver_value}; {needle_type} csc_method_needle = {needle}; {helper}(csc_method_receiver, csc_method_needle); }})"
                    ))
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
                    let receiver_type = if receiver_owned { "char *" } else { "const char *" };
                    let needle_type = if needle_owned { "char *" } else { "const char *" };
                    Ok(format!(
                        "({{ {receiver_type} csc_method_receiver = {receiver_value}; {needle_type} csc_method_needle = {needle}; (double){helper}(csc_method_receiver, csc_method_needle); }})"
                    ))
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
                if !c_runtime_expression_is_boolean(left, locals, functions)
                    || !c_runtime_expression_is_boolean(right, locals, functions)
                {
                    return Err("Boolean operators require true or false values".into());
                }
                let left_value = c_runtime_expression(left, parameters, locals, string_parameters, functions)?;
                let right_value = c_runtime_expression(right, parameters, locals, string_parameters, functions)?;
                let operator = if *op == parser::BinaryOp::And { "&&" } else { "||" };
                return Ok(format!("({{ __auto_type csc_left = {left_value}; (csc_left {operator} ({right_value})); }})"));
            }

            if *op == parser::BinaryOp::Add
                && (c_runtime_expression_is_string(left, parameters, locals, string_parameters, functions)
                    || c_runtime_expression_is_string(right, parameters, locals, string_parameters, functions))
                && !(c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                    && c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions))
            {
                let (left_value, left_owned) = c_runtime_string_coercion(left, parameters, locals, string_parameters, functions)?;
                let (right_value, right_owned) = c_runtime_string_coercion(right, parameters, locals, string_parameters, functions)?;
                let helper = match (left_owned, right_owned) {
                    (true, true) => "cs_string_concat_owned",
                    (true, false) => "cs_string_concat_left_owned",
                    (false, true) => "cs_string_concat_right_owned",
                    (false, false) => "cs_string_concat",
                };
                return Ok(format!(
                    "({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; {helper}(csc_left, csc_right); }})"
                ));
            }

            if matches!(op, parser::BinaryOp::Add | parser::BinaryOp::Subtract | parser::BinaryOp::Multiply | parser::BinaryOp::Divide | parser::BinaryOp::Remainder) {
                if !c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions)
                    || !c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions)
                {
                    return Err("Arithmetic operators require numeric operands".into());
                }
                return c_runtime_numeric_expression(expression, parameters, locals, string_parameters, functions);
            }

            let left_is_plain_string = c_runtime_expression_is_plain_string(left, parameters, locals, string_parameters, functions);
            let right_is_plain_string = c_runtime_expression_is_plain_string(right, parameters, locals, string_parameters, functions);
            let left_is_array = c_runtime_expression_is_array(left, locals, functions);
            let right_is_array = c_runtime_expression_is_array(right, locals, functions);
            let left_is_boolean = c_runtime_expression_is_boolean(left, locals, functions);
            let right_is_boolean = c_runtime_expression_is_boolean(right, locals, functions);
            let left_is_numeric = c_runtime_expression_is_numeric(left, parameters, locals, string_parameters, functions);
            let right_is_numeric = c_runtime_expression_is_numeric(right, parameters, locals, string_parameters, functions);
            let left_is_resource = c_runtime_expression_is_resource(left);
            let right_is_resource = c_runtime_expression_is_resource(right);
            let left_is_null = matches!(left.as_ref(), parser::Expression::Null);
            let right_is_null = matches!(right.as_ref(), parser::Expression::Null);

            if matches!(op, parser::BinaryOp::Equal | parser::BinaryOp::NotEqual) {
                if left_is_null && right_is_null {
                    return Ok(if *op == parser::BinaryOp::Equal { "1" } else { "0" }.into());
                }
                if left_is_null || right_is_null {
                    let other = if left_is_null { right } else { left };
                    let equal = if c_runtime_expression_is_string(other, parameters, locals, string_parameters, functions)
                        || c_runtime_expression_is_array(other, locals, functions) {
                        let value = c_runtime_expression(other, parameters, locals, string_parameters, functions)?;
                        let cleanup = if c_runtime_expression_is_owned_string(other, parameters, locals, string_parameters, functions) { "free(csc_null_value);" } else { "" };
                        format!("({{ char *csc_null_value = {value}; int csc_null_equal = csc_null_value == NULL; {cleanup} csc_null_equal; }})")
                    } else { "0".to_owned() };
                    return Ok(if *op == parser::BinaryOp::Equal { equal } else { format!("(!{equal})") });
                }
                if (left_is_plain_string && right_is_plain_string) || (left_is_array && right_is_array) {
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
                    let operator = if *op == parser::BinaryOp::Equal { "== 0" } else { "!= 0" };
                    return Ok(format!("({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; ({helper}(csc_left, csc_right) {operator}); }})"));
                }
                if left_is_boolean && right_is_boolean {
                    let left_value = c_runtime_expression(left, parameters, locals, string_parameters, functions)?;
                    let right_value = c_runtime_expression(right, parameters, locals, string_parameters, functions)?;
                    let operator = if *op == parser::BinaryOp::Equal { "==" } else { "!=" };
                    return Ok(format!("({{ int32_t csc_left = {left_value}; int32_t csc_right = {right_value}; (csc_left {operator} csc_right); }})"));
                }
                if left_is_numeric && right_is_numeric && !left_is_resource && !right_is_resource {
                    let left_value = c_runtime_numeric_expression(left, parameters, locals, string_parameters, functions)?;
                    let right_value = c_runtime_numeric_expression(right, parameters, locals, string_parameters, functions)?;
                    let operator = if *op == parser::BinaryOp::Equal { "==" } else { "!=" };
                    return Ok(format!("({{ double csc_left = {left_value}; double csc_right = {right_value}; (csc_left {operator} csc_right); }})"));
                }
                let left_value = c_runtime_expression(left, parameters, locals, string_parameters, functions)?;
                let right_value = c_runtime_expression(right, parameters, locals, string_parameters, functions)?;
                let left_cleanup = if c_runtime_expression_is_owned_string(left, parameters, locals, string_parameters, functions) {
                    "free(csc_left);"
                } else {
                    ""
                };
                let right_cleanup = if c_runtime_expression_is_owned_string(right, parameters, locals, string_parameters, functions) {
                    "free(csc_right);"
                } else {
                    ""
                };
                let result = if *op == parser::BinaryOp::Equal { "0" } else { "1" };
                return Ok(format!(
                    "({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; {left_cleanup} {right_cleanup} {result}; }})"
                ));
            }

            if left_is_resource || right_is_resource {
                return Err("Resource handles cannot be ordered".into());
            }
            if left_is_plain_string && right_is_plain_string {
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
                    parser::BinaryOp::Greater => "> 0",
                    parser::BinaryOp::Less => "< 0",
                    parser::BinaryOp::GreaterEqual => ">= 0",
                    parser::BinaryOp::LessEqual => "<= 0",
                    _ => unreachable!(),
                };
                return Ok(format!("({{ __auto_type csc_left = {left_value}; __auto_type csc_right = {right_value}; ({helper}(csc_left, csc_right) {operator}); }})"));
            }

            if !left_is_numeric || !right_is_numeric {
                return Err("Comparison requires values of the same comparable type".into());
            }
            let left_value = c_runtime_numeric_expression(left, parameters, locals, string_parameters, functions)?;
            let right_value = c_runtime_numeric_expression(right, parameters, locals, string_parameters, functions)?;
            let operator = match op {
                parser::BinaryOp::Greater => ">",
                parser::BinaryOp::Less => "<",
                parser::BinaryOp::GreaterEqual => ">=",
                parser::BinaryOp::LessEqual => "<=",
                _ => unreachable!(),
            };
            Ok(format!("({{ double csc_left = {left_value}; double csc_right = {right_value}; (csc_left {operator} csc_right); }})"))
        }
        parser::Expression::Call { name, arguments } if name == "env.set" => {
            if arguments.len() != 2 { return Err("env.set expects exactly two string arguments".into()); }
            if arguments.iter().any(|argument| !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions)) {
                return Err("env.set expects exactly two string arguments".into());
            }
            let mut declarations = Vec::new();
            let mut values = Vec::new();
            for (index, argument) in arguments.iter().enumerate() {
                let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                let owned = !matches!(argument, parser::Expression::String(_))
                    && c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions);
                let temporary = format!("csc_env_arg_{index}");
                declarations.push(format!(
                    "char *{temporary} = {};",
                    if owned { value } else { format!("cs_duplicate_text({value})") }
                ));
                values.push(temporary);
            }
            Ok(format!(
                "({{ {} cs_native_env_set_owned({}, {}); }})",
                declarations.join(" "),
                values[0],
                values[1]
            ))
        }
        parser::Expression::Call { name, arguments } if name == "env.remove" => {
            if arguments.len() != 1 { return Err("env.remove expects exactly one string argument".into()); }
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("env.remove expects exactly one string argument".into());
            }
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
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err(format!("{name} expects exactly one string argument"));
            }
            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            if !matches!(argument, parser::Expression::String(_)) && c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                Ok(format!("cs_native_call_owned1({operation}, {value})"))
            } else {
                Ok(format!("cs_native_call_owned1({operation}, cs_duplicate_text({value}))"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "bluetooth.scan" => {
            if !arguments.is_empty() { return Err("bluetooth.scan expects no arguments".into()); }
            Ok("cs_native_call_checked0(6)".into())
        }
        parser::Expression::Call { name, arguments } if name == "serial.read" || name == "serial.write" => {
            if arguments.len() != 3 { return Err(format!("{name} expects exactly three arguments")); }
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("serial port must be a string".into());
            }
            if !c_runtime_expression_is_numeric(&arguments[1], parameters, locals, string_parameters, functions) {
                return Err("serial baud rate must be a number".into());
            }
            if name == "serial.read" {
                if !c_runtime_expression_is_numeric(&arguments[2], parameters, locals, string_parameters, functions) {
                    return Err("serial.read byte count must be a number".into());
                }
            } else if !c_runtime_expression_is_plain_string(&arguments[2], parameters, locals, string_parameters, functions) {
                return Err("serial.write data must be a string".into());
            }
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
            Ok(format!(
                "({{ char *csc_serial_path = {path}; char *csc_serial_baud = {baud}; char *csc_serial_data = {third}; cs_native_call_owned3({operation}, csc_serial_path, csc_serial_baud, csc_serial_data); }})"
            ))
        }
        parser::Expression::Call { name, arguments } if name == "process.start" => {
            if arguments.is_empty() { return Err("process.start expects an executable path".into()); }
            let (path, path_owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("process.start executable path must be a string".into());
            }
            let mut declarations = vec![format!(
                "char *csc_process_path = {};",
                if path_owned { path } else { format!("cs_duplicate_text({path})") }
            )];
            let mut argument_values = Vec::new();
            for (index, argument) in arguments.iter().skip(1).enumerate() {
                if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                    return Err("process.start arguments must be strings".into());
                }
                let (value, owned) = c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions)?;
                let temporary = format!("csc_process_arg_{index}");
                declarations.push(format!(
                    "char *{temporary} = {};",
                    if owned { value } else { format!("cs_duplicate_text({value})") }
                ));
                argument_values.push(temporary);
            }
            let count = argument_values.len();
            let array = if count == 0 { "(char *[]) { NULL }".to_owned() }
                else { format!("(char *[]) {{ {} }}", argument_values.join(", ")) };
            Ok(format!(
                "({{ {} (double)cs_process_start_with_args_owned(csc_process_path, {array}, {count}u); }})",
                declarations.join(" ")
            ))
        }
        parser::Expression::Call { name, arguments } if name == "process.wait" || name == "process.kill" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one process handle")); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err(format!("{name} expects a numeric process handle"));
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let helper = if name == "process.wait" { "cs_process_wait_dynamic" } else { "cs_process_kill_dynamic" };
            Ok(format!("((double){helper}({handle}))"))
        }
        parser::Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err(format!("{name} argument must be a string"));
            }
            let contents = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            let contents = if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                contents
            } else {
                format!("cs_duplicate_text({contents})")
            };
            Ok(format!("cs_native_call_owned1(10, {contents})"))
        }
        parser::Expression::Call { name, arguments } if name == "getconsolesize" => {
            if arguments.len() > 1 { return Err("getConsoleSize expects zero or one argument".into()); }
            if arguments.is_empty() {
                return Ok("cs_native_call_checked0(14)".into());
            }
            if let parser::Expression::Variable(axis) = &arguments[0] {
                if axis == "x" || axis == "y" {
                    return Ok(format!("cs_native_call_owned1(14, cs_duplicate_text({axis:?}))"));
                }
            }
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("getConsoleSize axis must be a string".into());
            }
            let (axis, owned) = c_runtime_string_coercion(&arguments[0], parameters, locals, string_parameters, functions)?;
            let axis = if owned { axis } else { format!("cs_duplicate_text({axis})") };
            Ok(format!("cs_native_call_owned1(14, {axis})"))
        }
        parser::Expression::Call { name, arguments } if name == "args.get" => {
            if arguments.len() != 1 { return Err("args.get expects exactly one numeric index".into()); }
            let index = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("cs_duplicate_text(cs_argument_at_dynamic(0, NULL, {index}))"))
        }
        parser::Expression::Call { name, arguments } if name == "getkey" => {
            if !arguments.is_empty() { return Err("getKey expects no arguments".into()); }
            Ok("cs_native_call_checked0(18)".into())
        }
        parser::Expression::Call { name, arguments } if name == "file.list" => {
            if arguments.len() != 1 { return Err("file.list expects exactly one path".into()); }
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("file.list path must be a string".into());
            }
            let path = &arguments[0];
            let value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
            let value = if c_runtime_expression_is_owned_string(path, parameters, locals, string_parameters, functions) {
                value
            } else {
                format!("cs_duplicate_text({value})")
            };
            Ok(format!("cs_native_file_list_owned({value})"))
        }
        parser::Expression::Call { name, arguments } if name == "listinput" => {
            if arguments.len() == 1 {
                let argument = &arguments[0];
                match argument {
                    parser::Expression::String(value) => Ok(format!("cs_list_input_checked({value:?})")),
                    parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) =>
                        Ok(format!("cs_list_input_checked(arg{})", parameters[variable])),
                    expression => Ok(format!("cs_list_input_owned({})", c_runtime_expression(expression, parameters, locals, string_parameters, functions)?)),
                }
            } else if !arguments.is_empty() {
                let mut declarations = Vec::new();
                let mut value_names = Vec::new();
                let mut ownership_values = Vec::new();
                for (index, argument) in arguments.iter().enumerate() {
                    let (value, owned) = c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions)?;
                    let temporary = format!("csc_list_choice_{index}");
                    if owned {
                        declarations.push(format!("char *{temporary} = {value};"));
                        ownership_values.push("1");
                    } else {
                        declarations.push(format!("const char *{temporary} = {value};"));
                        ownership_values.push("0");
                    }
                    value_names.push(temporary);
                }
                let value_list = value_names.join(", ");
                let ownership_list = ownership_values.join(", ");
                Ok(format!(
                    "({{ {} cs_list_input_values_owned({}, (const char *const[]){{ {} }}, (const uint8_t[]){{ {} }}); }})",
                    declarations.join(" "),
                    value_names.len(),
                    value_list,
                    ownership_list
                ))
            } else {
                Err("listInput expects at least one choice".into())
            }
        }
        parser::Expression::Call { name, arguments } if name == "stringtonumber" || name == "hexstringtonumber" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err(format!("{name} expects a string argument"));
            }
            let function = if name == "stringtonumber" { "cs_string_to_number" } else { "cs_hex_to_number" };
            let owned_function = if name == "stringtonumber" { "cs_string_to_number_owned" } else { "cs_hex_to_number_owned" };
            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                Ok(format!("{owned_function}({value})"))
            } else {
                Ok(format!("{function}({value})"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "numbertostring" || name == "numbertohexstring" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one number argument")); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err(format!("{name} expects a number argument"));
            }
            let value = c_runtime_numeric_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let function = if name == "numbertostring" { "cs_number_to_string" } else { "cs_number_to_hex" };
            Ok(format!("{function}({value})"))
        }
        parser::Expression::Call { name, arguments } if name == "error" => {
            if arguments.len() != 1 { return Err("error expects exactly one message".into()); }
            let argument = &arguments[0];
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err("error expects a string message".into());
            }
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
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err(format!("{name} expects exactly one string argument"));
            }
            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            let value = if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                value
            } else {
                format!("cs_duplicate_text({value})")
            };
            Ok(format!("cs_native_call_owned1({operation}, {value})"))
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
            Ok(format!("cs_native_call_checked0({operation})"))
        }
        parser::Expression::Call { name, arguments } if name == "random.secure" => {
            if arguments.len() != 1 { return Err("random.secure expects exactly one byte count".into()); }
            let argument = &arguments[0];
            if c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions) {
                let (count, owned) = c_runtime_string_coercion(argument, parameters, locals, string_parameters, functions)?;
                if owned { Ok(format!("cs_random_secure_from_text_owned({count})")) }
                else { Ok(format!("cs_random_secure_from_text_checked({count})")) }
            } else {
                let count = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                Ok(format!("cs_random_secure_checked({count})"))
            }
        }
        parser::Expression::Call { name, arguments } if name == "stdout.write" || name == "stderr.write" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            if matches!(argument, parser::Expression::Null)
                || c_runtime_expression_is_array(argument, locals, functions)
                || !c_runtime_expression_is_string(argument, parameters, locals, string_parameters, functions)
            {
                return Err(format!("{name} argument must be a string"));
            }
            let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
            let value = if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                value
            } else {
                format!("cs_duplicate_text({value})")
            };
            let stream = if name == "stderr.write" { 1 } else { 0 };
            Ok(format!("cs_native_stream_write_owned({stream}, {value})"))
        }
        parser::Expression::Call { name, arguments } if name == "stdin.read" => {
            if !arguments.is_empty() { return Err("stdin.read expects no arguments".into()); }
            Ok("cs_stdin_read()".into())
        }
        parser::Expression::Call { name, arguments } if name == "input" || name == "env.get" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one string argument")); }
            let argument = &arguments[0];
            if name == "env.get" {
                if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                    return Err("env.get expects exactly one string argument".into());
                }
                let value = c_runtime_expression(argument, parameters, locals, string_parameters, functions)?;
                let value = if c_runtime_expression_is_owned_string(argument, parameters, locals, string_parameters, functions) {
                    value
                } else {
                    format!("cs_duplicate_text({value})")
                };
                return Ok(format!("cs_native_env_get_owned({value})"));
            }
            if !c_runtime_expression_is_plain_string(argument, parameters, locals, string_parameters, functions) {
                return Err("input expects exactly one string prompt".into());
            }
            let (value, owned) = match argument {
                parser::Expression::String(value) => (format!("{value:?}"), false),
                parser::Expression::Variable(variable) if runtime_c_parameter_is_string(parameters, string_parameters, variable) => (format!("arg{}", parameters[variable]), false),
                expression => (c_runtime_expression(expression, parameters, locals, string_parameters, functions)?, true),
            };
            if owned { Ok(format!("cs_input_prompt_owned({value})")) }
            else { Ok(format!("cs_input_prompt({value})")) }
        }
        parser::Expression::Call { name, arguments } if name == "file.isdir" => {
            if arguments.len() != 1 { return Err("file.isDir expects exactly one path".into()); }
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("file.isDir path must be a string".into());
            }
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
            if !c_runtime_expression_is_plain_string(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("net.tcp.connect host must be a string".into());
            }
            if !c_runtime_expression_is_numeric(&arguments[1], parameters, locals, string_parameters, functions) {
                return Err("net.tcp.connect port must be a number".into());
            }
            let port = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            let host_value = if owned { host } else { format!("cs_duplicate_text({host})") };
            Ok(format!(
                "({{ char *csc_net_host = {host_value}; double csc_net_port = {port}; (double)cs_tcp_connect_owned_host(csc_net_host, csc_net_port); }})"
            ))
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.open" => {
            if arguments.len() != 1 { return Err("net.udp.open expects one local port".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("net.udp.open port must be a number".into());
            }
            let port = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("((double)cs_udp_open_dynamic({port}))"))
        }
        parser::Expression::Call { name, arguments } if name == "net.send" => {
            if arguments.len() != 2 { return Err("net.send expects a handle and text".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("net.send handle must be a number".into());
            }
            if !c_runtime_expression_is_plain_string(&arguments[1], parameters, locals, string_parameters, functions) {
                return Err("net.send text must be a string".into());
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let (text_value, owned) = c_runtime_string_coercion(&arguments[1], parameters, locals, string_parameters, functions)?;
            let text_value = if owned { text_value } else { format!("cs_duplicate_text({text_value})") };
            Ok(format!(
                "({{ double csc_net_handle = {handle}; char *csc_net_text = {text_value}; (double)cs_tcp_send_owned_text(csc_net_handle, csc_net_text); }})"
            ))
        }
        parser::Expression::Call { name, arguments } if name == "net.receive" => {
            if arguments.len() != 2 { return Err("net.receive expects a handle and maximum byte count".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions)
                || !c_runtime_expression_is_numeric(&arguments[1], parameters, locals, string_parameters, functions)
            {
                return Err("net.receive expects numeric handle and byte count arguments".into());
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let maximum = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            Ok(format!(
                "({{ double csc_net_handle = {handle}; double csc_net_maximum = {maximum}; cs_tcp_receive_dynamic(csc_net_handle, csc_net_maximum); }})"
            ))
        }
        parser::Expression::Call { name, arguments } if name == "net.close" => {
            if arguments.len() != 1 { return Err("net.close expects exactly one handle".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions) {
                return Err("net.close handle must be a number".into());
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            Ok(format!("((double)cs_tcp_close_dynamic({handle}))"))
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.send" => {
            if arguments.len() != 4 { return Err("net.udp.send expects a handle, text, host and port".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions)
                || !c_runtime_expression_is_plain_string(&arguments[1], parameters, locals, string_parameters, functions)
                || !c_runtime_expression_is_plain_string(&arguments[2], parameters, locals, string_parameters, functions)
                || !c_runtime_expression_is_numeric(&arguments[3], parameters, locals, string_parameters, functions)
            {
                return Err("net.udp.send expects a numeric handle, string text and host, and numeric port".into());
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let (text_value, text_owned) = c_runtime_string_coercion(&arguments[1], parameters, locals, string_parameters, functions)?;
            let (host_value, host_owned) = c_runtime_string_coercion(&arguments[2], parameters, locals, string_parameters, functions)?;
            let port = c_runtime_expression(&arguments[3], parameters, locals, string_parameters, functions)?;
            let text_value = if text_owned { text_value } else { format!("cs_duplicate_text({text_value})") };
            let host_value = if host_owned { host_value } else { format!("cs_duplicate_text({host_value})") };
            Ok(format!(
                "({{ double csc_udp_handle = {handle}; char *csc_udp_text = {text_value}; char *csc_udp_host = {host_value}; double csc_udp_port = {port}; (double)cs_udp_send_owned_text_host(csc_udp_handle, csc_udp_text, csc_udp_host, csc_udp_port); }})"
            ))
        }
        parser::Expression::Call { name, arguments } if name == "net.udp.receive" => {
            if arguments.len() != 2 { return Err("net.udp.receive expects a handle and maximum byte count".into()); }
            if !c_runtime_expression_is_numeric(&arguments[0], parameters, locals, string_parameters, functions)
                || !c_runtime_expression_is_numeric(&arguments[1], parameters, locals, string_parameters, functions)
            {
                return Err("net.udp.receive expects numeric handle and byte count arguments".into());
            }
            let handle = c_runtime_expression(&arguments[0], parameters, locals, string_parameters, functions)?;
            let maximum = c_runtime_expression(&arguments[1], parameters, locals, string_parameters, functions)?;
            Ok(format!(
                "({{ double csc_udp_handle = {handle}; double csc_udp_maximum = {maximum}; cs_udp_receive_dynamic(csc_udp_handle, csc_udp_maximum); }})"
            ))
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
                                && !local.starts_with("@globalstring:") && !local.starts_with("@globalarray") && !local.starts_with("@globalboolean:"))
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
                    if takes_array {
                        prelude.push(format!("char *{temporary} = {value};"));
                        /* Array arguments transfer ownership to the callee. */
                    } else if takes_string && owned {
                        prelude.push(format!("char *{temporary} = {value};"));
                        cleanup.push(format!("free({temporary});"));
                    } else if takes_string {
                        prelude.push(format!("const char *{temporary} = {value};"));
                    } else {
                        prelude.push(format!("double {temporary} = {value};"));
                    }
                    call_arguments.push(temporary);
                }
                let call = format!("{}({})", runtime_function_symbol(name), call_arguments.join(", "));
                let return_type = match function.runtime_kind.unwrap() {
                    FunctionReturnKind::Number => "double",
                    FunctionReturnKind::Boolean => "int32_t",
                    FunctionReturnKind::String => "char *",
                };
                Ok(format!(
                    "({{ int csc_call_line = 0; int csc_call_column = 0; cs_runtime_get_location(&csc_call_line, &csc_call_column); {} {return_type} csc_call_result = {call}; cs_runtime_set_location(csc_call_line, csc_call_column); {} csc_call_result; }})",
                    prelude.join(" "),
                    cleanup.join(" "),
                ))
            } else {
                let builtin = match name.as_str() {
                    "abs" => "fabs", "round" => "round", "floor" => "floor", "ceil" => "ceil",
                    "sin" => "sin", "cos" => "cos", "tan" => "tan", "asin" => "asin",
                    "acos" => "acos", "atan" => "atan", "sqrt" => "sqrt", "pow" => "pow",
                    "numbertostring" => "cs_number_to_string", "numbertohexstring" => "cs_number_to_hex",
                    "stringtonumber" => "cs_string_to_number", "hexstringtonumber" => "cs_hex_to_number",
                    "time.sleep" => "cs_sleep_milliseconds",
                    _ => return Err(format!("Unsupported runtime-native call '{name}'")),
                };
                if matches!(name.as_str(), "abs" | "round" | "floor" | "ceil" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sqrt" | "pow" | "time.sleep") {
                    let mut declarations = Vec::new();
                    let mut arguments_in_order = Vec::new();
                    for (index, argument) in arguments.iter().enumerate() {
                        let value = c_runtime_numeric_expression(argument, parameters, locals, string_parameters, functions)?;
                        let temporary = format!("csc_builtin_arg_{index}");
                        declarations.push(format!("double {temporary} = {value};"));
                        arguments_in_order.push(temporary);
                    }
                    return Ok(format!("({{ {} {builtin}({}); }})", declarations.join(" "), arguments_in_order.join(", ")));
                }
                let args = arguments.iter()
                    .map(|argument| match argument {
                        parser::Expression::String(value) => Ok(format!("{value:?}")),
                        _ => c_runtime_expression(argument, parameters, locals, string_parameters, functions),
                    })
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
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
            let expression = if *op == parser::BinaryOp::Remainder {
                "fmod(csc_numeric_left, csc_numeric_right)".to_owned()
            } else {
                let operator = match op { parser::BinaryOp::Add => "+", parser::BinaryOp::Subtract => "-", parser::BinaryOp::Multiply => "*", parser::BinaryOp::Divide => "/", _ => unreachable!() };
                format!("(csc_numeric_left {operator} csc_numeric_right)")
            };
            Ok(format!(
                "({{ double csc_numeric_left = {left}; double csc_numeric_right = {right}; {expression}; }})"
            ))
        }
        _ => c_runtime_expression(expression, parameters, locals, string_parameters, functions),
    }
}
fn c_runtime_statements(
    statements: &[parser::Statement],
    parameters: &HashMap<String, usize>,
    locals: &HashMap<String, String>,
    constant_names: &HashSet<String>,
    string_parameters: &[bool],
    functions: &HashMap<String, UserFunction>,
    string_return: bool,
    program_entry: bool,
    indent: usize,
) -> Result<String, String> {
    let pad = "    ".repeat(indent);
    let mut output = String::new();
    for statement in statements {
        if let parser::Statement::Located { line, column, statement: inner } = statement {
            if let parser::Statement::While { condition, body } = inner.as_ref() {
                if !c_runtime_expression_supports_truthiness(condition, parameters, locals, string_parameters, functions) {
                    return Err("while condition must be a supported value".into());
                }
                let condition = c_runtime_truthy_expression(condition, parameters, locals, string_parameters, functions)?;
                output.push_str(&format!(
                    "{pad}while ((cs_runtime_set_location({line}, {column}), ({condition}))) {{\n"
                ));
                output.push_str(&c_runtime_statements(
                    body,
                    parameters,
                    locals,
                    constant_names,
                    string_parameters,
                    functions,
                    string_return,
                    program_entry,
                    indent + 1,
                )?);
                output.push_str(&format!("{pad}}}\n"));
            } else {
                output.push_str(&format!("{pad}cs_runtime_set_location({line}, {column});\n"));
                output.push_str(&c_runtime_statements(
                    std::slice::from_ref(inner.as_ref()),
                    parameters,
                    locals,
                    constant_names,
                    string_parameters,
                    functions,
                    string_return,
                    program_entry,
                    indent,
                )?);
            }
            continue;
        }
        match parser::unwrap_statement(statement) {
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
                    output.push_str(&format!("{pad}(void)cs_print({value} == NULL ? \"null\" : {value});\n"));
                } else if is_string && matches!(expression, parser::Expression::String(_)) {
                    output.push_str(&format!("{pad}(void)cs_print({value});\n"));
                } else if is_string {
                    output.push_str(&format!("{pad}{{ char *printed = {value}; (void)cs_print(printed == NULL ? \"null\" : printed); free(printed); }}\n"));
                } else if is_boolean {
                    output.push_str(&format!("{pad}(void)cs_print(({value}) ? \"true\" : \"false\");\n"));
                } else {
                    output.push_str(&format!("{pad}{{ char *printed = cs_number_to_string({value}); if (printed != NULL) {{ (void)cs_print(printed); free(printed); }} }}\n"));
                }
            }
            parser::Statement::FileWrite { path, contents, mode } => {
                if matches!(path, parser::Expression::Null)
                    || c_runtime_expression_is_array(path, locals, functions)
                    || !c_runtime_expression_is_string(path, parameters, locals, string_parameters, functions)
                {
                    return Err("file.write path must be a string".into());
                }
                let path_value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let path_value = if c_runtime_expression_is_owned_string(path, parameters, locals, string_parameters, functions) {
                    path_value
                } else {
                    format!("cs_duplicate_text({path_value})")
                };
                let (contents_value, contents_owned) = c_runtime_string_coercion(contents, parameters, locals, string_parameters, functions)?;
                let contents_value = if contents_owned { contents_value } else { format!("cs_duplicate_text({contents_value})") };
                let append = if *mode == parser::WriteMode::Append { 1 } else { 0 };
                output.push_str(&format!("{pad}{{ char *runtime_path = {path_value}; char *runtime_contents = {contents_value}; cs_file_write_owned(runtime_path, runtime_contents, {append}); }}\n"));
            }
            parser::Statement::FileCreate(path) => {
                if matches!(path, parser::Expression::Null)
                    || c_runtime_expression_is_array(path, locals, functions)
                    || !c_runtime_expression_is_string(path, parameters, locals, string_parameters, functions)
                {
                    return Err("file.create path must be a string".into());
                }
                let value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let value = if c_runtime_expression_is_owned_string(path, parameters, locals, string_parameters, functions) {
                    value
                } else {
                    format!("cs_duplicate_text({value})")
                };
                output.push_str(&format!("{pad}cs_file_create_owned({value});\n"));
            }
            parser::Statement::FileDelete(path) => {
                if matches!(path, parser::Expression::Null)
                    || c_runtime_expression_is_array(path, locals, functions)
                    || !c_runtime_expression_is_string(path, parameters, locals, string_parameters, functions)
                {
                    return Err("file.delete path must be a string".into());
                }
                let value = c_runtime_expression(path, parameters, locals, string_parameters, functions)?;
                let value = if c_runtime_expression_is_owned_string(path, parameters, locals, string_parameters, functions) {
                    value
                } else {
                    format!("cs_duplicate_text({value})")
                };
                output.push_str(&format!("{pad}cs_file_delete_owned({value});\n"));
            }
            parser::Statement::FileRename { source, destination } => {
                if matches!(source, parser::Expression::Null)
                    || matches!(destination, parser::Expression::Null)
                    || c_runtime_expression_is_array(source, locals, functions)
                    || c_runtime_expression_is_array(destination, locals, functions)
                    || !c_runtime_expression_is_string(source, parameters, locals, string_parameters, functions)
                    || !c_runtime_expression_is_string(destination, parameters, locals, string_parameters, functions)
                {
                    return Err("file.rename paths must be strings".into());
                }
                let source_value = c_runtime_expression(source, parameters, locals, string_parameters, functions)?;
                let source_value = if c_runtime_expression_is_owned_string(source, parameters, locals, string_parameters, functions) {
                    source_value
                } else {
                    format!("cs_duplicate_text({source_value})")
                };
                let destination_value = c_runtime_expression(destination, parameters, locals, string_parameters, functions)?;
                let destination_value = if c_runtime_expression_is_owned_string(destination, parameters, locals, string_parameters, functions) {
                    destination_value
                } else {
                    format!("cs_duplicate_text({destination_value})")
                };
                output.push_str(&format!(
                    "{pad}{{ char *runtime_source = {source_value}; char *runtime_destination = {destination_value}; cs_file_rename_owned(runtime_source, runtime_destination); }}\n"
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
                if constant_names.contains(name) {
                    if parameters.contains_key(name) {
                        return Err(format!("Runtime-native constant '{name}' cannot replace a function parameter"));
                    }
                    if let Some(local) = locals.get(name).filter(|local| !local.starts_with("@global")) {
                        let local_name = local.strip_prefix("@string:").or_else(|| strip_runtime_array_marker(local)).or_else(|| local.strip_prefix("@boolean:")).unwrap_or(local);
                        let escaped_name = name.replace('\\', "\\\\").replace('"', "\\\"");
                        let initialize = matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. });
                        output.push_str(&format!("{pad}if ({local_name}_initialized) cs_runtime_fail(\"Cannot reassign constant '{escaped_name}'\");{}\n",
                            if initialize { format!(" {local_name}_initialized = 1;") } else { String::new() }));
                    }
                }
                if let Some(global_type) = locals.get(name).filter(|local| local.starts_with("@globalstring:") || local.starts_with("@globalarray") || local.starts_with("@globalnumber:") || local.starts_with("@globalboolean:")) {
                    if global_type.starts_with("@globalstring:") || global_type.starts_with("@globalarray") {
                        if global_type.starts_with("@globalstring:") && matches!(value, parser::Expression::Null) {
                            let mark_constant = if matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() };
                            output.push_str(&format!("{pad}cs_global_set_null({name:?});{mark_constant}\n"));
                        } else {
                            let (value_code, owned) = c_runtime_string_coercion(value, parameters, locals, string_parameters, functions)?;
                            let setter = if global_type.starts_with("@globalarray") { "cs_global_set_array" } else { "cs_global_set_string" };
                            let mark_constant = if matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() };
                            output.push_str(&format!("{pad}{{ char *next_global = {value_code}; {setter}({name:?}, next_global);{mark_constant} {} }}\n",
                                if owned { "free(next_global);" } else { "" }));
                        }
                    } else {
                        let value_code = if global_type.starts_with("@globalboolean:") { c_runtime_expression(value, parameters, locals, string_parameters, functions)? } else { c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)? };
                        if global_type.starts_with("@globalboolean:") {
                            output.push_str(&format!("{pad}cs_global_set_boolean({name:?}, (int32_t)({value_code}));{}\n",
                                if matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() }));
                        } else if c_runtime_expression_is_resource(value) {
                            output.push_str(&format!("{pad}cs_global_set_resource({name:?}, (intptr_t)({value_code}));{}\n",
                                if matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() }));
                        } else {
                            output.push_str(&format!("{pad}cs_global_set_number({name:?}, (double)({value_code}));{}\n",
                                if matches!(parser::unwrap_statement(statement), parser::Statement::Assign { constant: true, .. }) { format!(" cs_global_mark_constant({name:?});") } else { String::new() }));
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
                    if runtime_c_parameter_is_string(parameters, string_parameters, name) {
                        let index = parameters[name];
                        output.push_str(&format!(
                            "{pad}{{ char *next_value = {value_code}; if (arg{index}_owned) free((void *){target}); {target} = next_value; arg{index}_owned = 1; }}\n"
                        ));
                    } else {
                        output.push_str(&format!("{pad}{{ char *next_value = {value_code}; free({target}); {target} = next_value; }}\n"));
                    }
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
                if locals.get(name).is_some_and(|local| local.starts_with("@array") || local.starts_with("@globalarray")) {
                    return Err("Array compound assignment is not supported by the runtime-native backend".into());
                }
                if locals.get(name).is_some_and(|local| local.starts_with("@globalstring:")) {
                    if *op != parser::BinaryOp::Add { return Err("String globals only support += in runtime-native functions".into()); }
                    let (right_value, right_owned) = c_runtime_string_coercion(value, parameters, locals, string_parameters, functions)?;
                    let concat = if right_owned { "cs_string_concat_owned" } else { "cs_string_concat_left_owned" };
                    output.push_str(&format!(
                        "{pad}{{ char *csc_compound_left = cs_global_get_string_owned({name:?}); char *csc_compound_right = {right_value}; char *next_global = {concat}(csc_compound_left, csc_compound_right); cs_global_set_string({name:?}, next_global); free(next_global); }}\n"
                    ));
                    continue;
                }
                if locals.get(name).is_some_and(|local| local.starts_with("@globalnumber:")) {
                    let value_code = c_runtime_numeric_expression(value, parameters, locals, string_parameters, functions)?;
                    let expression = match op {
                        parser::BinaryOp::Add => "csc_compound_left + csc_compound_right",
                        parser::BinaryOp::Subtract => "csc_compound_left - csc_compound_right",
                        parser::BinaryOp::Multiply => "csc_compound_left * csc_compound_right",
                        parser::BinaryOp::Divide => "csc_compound_left / csc_compound_right",
                        parser::BinaryOp::Remainder => "fmod(csc_compound_left, csc_compound_right)",
                        _ => return Err("Unsupported runtime-native compound assignment operator".into()),
                    };
                    output.push_str(&format!(
                        "{pad}{{ double csc_compound_left = cs_global_get_number({name:?}); double csc_compound_right = {value_code}; cs_global_set_number({name:?}, {expression}); }}\n"
                    ));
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
                    let helper = if value_owned { "cs_string_concat_owned" } else { "cs_string_concat_left_owned" };
                    let parameter_string = runtime_c_parameter_is_string(parameters, string_parameters, name);
                    let before_assign = if target_owned {
                        format!("free({target});")
                    } else if parameter_string {
                        let index = parameters[name];
                        format!("if (arg{index}_owned) free((void *){target});")
                    } else {
                        String::new()
                    };
                    let after_assign = if parameter_string {
                        let index = parameters[name];
                        format!("arg{index}_owned = 1;")
                    } else {
                        String::new()
                    };
                    output.push_str(&format!(
                        "{pad}{{ char *csc_compound_left = cs_duplicate_text({target}); char *csc_compound_right = {value}; char *csc_compound_result = {helper}(csc_compound_left, csc_compound_right); {before_assign} {target} = csc_compound_result; {after_assign} }}\n"
                    ));
                    continue;
                }
                let expression = match op {
                    parser::BinaryOp::Add => "csc_compound_left + csc_compound_right",
                    parser::BinaryOp::Subtract => "csc_compound_left - csc_compound_right",
                    parser::BinaryOp::Multiply => "csc_compound_left * csc_compound_right",
                    parser::BinaryOp::Divide => "csc_compound_left / csc_compound_right",
                    parser::BinaryOp::Remainder => "fmod(csc_compound_left, csc_compound_right)",
                    _ => return Err("Unsupported runtime-native compound assignment operator".into()),
                };
                output.push_str(&format!(
                    "{pad}{{ double csc_compound_left = {target}; double csc_compound_right = {value}; {target} = {expression}; }}\n"
                ));
            }
            parser::Statement::If { condition, then_branch, else_branch } => {
                if !c_runtime_expression_supports_truthiness(condition, parameters, locals, string_parameters, functions) {
                    return Err("if condition must be a supported value".into());
                }
                output.push_str(&format!("{pad}if ({}) {{\n", c_runtime_truthy_expression(condition, parameters, locals, string_parameters, functions)?));
                output.push_str(&c_runtime_statements(then_branch, parameters, locals, constant_names, string_parameters, functions, string_return, program_entry, indent + 1)?);
                if else_branch.is_empty() {
                    output.push_str(&format!("{pad}}}\n"));
                } else {
                    output.push_str(&format!("{pad}}} else {{\n"));
                    output.push_str(&c_runtime_statements(else_branch, parameters, locals, constant_names, string_parameters, functions, string_return, program_entry, indent + 1)?);
                    output.push_str(&format!("{pad}}}\n"));
                }
            }
            parser::Statement::While { condition, body } => {
                if !c_runtime_expression_supports_truthiness(condition, parameters, locals, string_parameters, functions) {
                    return Err("while condition must be a supported value".into());
                }
                output.push_str(&format!("{pad}while ({}) {{\n", c_runtime_truthy_expression(condition, parameters, locals, string_parameters, functions)?));
                output.push_str(&c_runtime_statements(body, parameters, locals, constant_names, string_parameters, functions, string_return, program_entry, indent + 1)?);
                output.push_str(&format!("{pad}}}\n"));
            }
            parser::Statement::Break => output.push_str(&format!("{pad}break;\n")),
            parser::Statement::Continue => output.push_str(&format!("{pad}continue;\n")),
            parser::Statement::Expression(expression @ parser::Expression::Call { name, .. })
                if name == "stdout.write" || name == "stderr.write" => {
                let value = c_runtime_expression(expression, parameters, locals, string_parameters, functions)?;
                output.push_str(&format!("{pad}(void){value};\n"));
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
    let functions = collect_functions(&program.statements)?;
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
        for global in &function.runtime_global_arrays {
            let depth = function.runtime_global_array_depths.get(global).copied().unwrap_or(1);
            array_return_depths.entry(global.clone()).and_modify(|known| *known = (*known).max(depth)).or_insert(depth);
        }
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
                FunctionReturnKind::String if function.runtime_global_arrays.contains(global) => { let depth = function.runtime_global_array_depths.get(global).copied().unwrap_or(1); if depth > 1 { format!("@globalarray{depth}:{global}") } else { format!("@globalarray:{global}") } },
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
        for (index, is_string) in function.runtime_string_parameters.iter().enumerate() {
            if *is_string && !function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                source.push_str(&format!("    int arg{index}_owned = 0;\n"));
            }
        }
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
        let constant_names = collect_runtime_constant_names(&function.body);
        source.push_str(&c_runtime_statements(
            &function.body,
            &parameters,
            &locals,
            &constant_names,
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
        for (index, is_string) in function.runtime_string_parameters.iter().enumerate() {
            if *is_string && !function.runtime_array_parameters.get(index).copied().unwrap_or(false) {
                source.push_str(&format!("    if (arg{index}_owned) free((void *)arg{index});\n"));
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
    add_runtime_global_locals(&mut locals, &function.runtime_global_types, &function.runtime_global_arrays, &function.runtime_global_array_depths, &function.parameters);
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
            match parser::unwrap_statement(statement) {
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
                    ));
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
        parser::unwrap_statement(statement),
        parser::Statement::Function { name, .. } if name == ENTRY_NAME
    )) {
        return Err(format!("Function name '{ENTRY_NAME}' is reserved for the native program entry"));
    }
    let body = program.statements.iter()
        .filter(|statement| !matches!(
            parser::unwrap_statement(statement),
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

fn compile_runtime_support(object: &Path, program: &parser::Program, opt_level: &str, target: &CompilationTarget) -> Result<(PathBuf, PathBuf), String> {
    let source_path = object.with_extension("csc-runtime.c");
    let runtime_object = object.with_extension("csc-runtime.o");
    let mut runtime_source = include_str!("runtime.c").to_owned();
    let runtime_program = runtime_program_with_entry(program)?;
    let mut runtime_functions = collect_functions(&runtime_program.statements)?;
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
    let compiler = "zig cc";
    let mut command = target.compiler_command();
    target.apply_to(&mut command);
    let result = command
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
    target: &CompilationTarget,
) -> Result<(), String> {
    let linker = "zig cc";
    let mut command = target.compiler_command();
    target.apply_to(&mut command);
    if target.is_linux() {
        command.arg("-static");
    }
    command.arg(object);
    if let Some(resource) = resource {
        command.arg(resource);
    }
    if let Some(runtime) = runtime {
        command.arg(runtime);
    }
    if target.is_windows() {
        // Zig emits a PDB by default on Windows. CSC does not currently expose
        // debug-symbol output, so strip it to keep the output directory clean.
        command.arg("-s");
    }
    match target.os() {
        "windows" => command.args(["-lws2_32", "-lbcrypt", "-lbthprops", "-luser32", "-lshell32"]),
        "linux" | "macos" => command.arg("-lm"),
        _ => unreachable!("target OS was validated before compilation"),
    };
    let result = command
        .arg("-o")
        .arg(output)
        .output()
        .map_err(|e| format!("Could not start linker '{linker}': {e}. Install Zig and ensure zig is on PATH."))?;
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

fn latest_release_tag() -> Result<String, String> {
    let output = Command::new("curl")
        .args(["--connect-timeout", "5", "--max-time", "15", "-fsSL", "https://api.github.com/repos/Ceebug/Ceescript/releases/latest"])
        .output()
        .map_err(|error| format!("Could not start curl to check GitHub releases: {error}"))?;
    if !output.status.success() {
        return Err(format!("GitHub release lookup failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let body = String::from_utf8(output.stdout).map_err(|error| format!("GitHub returned invalid UTF-8: {error}"))?;
    extract_json_string_field(&body, "tag_name").ok_or_else(|| "The latest GitHub release did not contain a tag_name.".into())
}

fn extract_json_string_field(body: &str, field: &str) -> Option<String> {
    let key = format!("\"{field}\"");
    let start = body.find(&key)? + key.len();
    let colon = body[start..].find(':')? + start;
    let value_start = body[colon + 1..].find('"')? + colon + 1;
    let mut value = String::new();
    let mut escaped = false;
    for ch in body[value_start + 1..].chars() {
        if escaped {
            value.push(match ch { 'n' => '\n', 'r' => '\r', 't' => '\t', other => other });
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(value);
        } else {
            value.push(ch);
        }
    }
    None
}

fn installer_asset_name(os: &str) -> Option<&'static str> {
    match os {
        "windows" => Some("CSC-Installer-Windows.exe"),
        "macos" => Some("CSC-Installer-macOS.pkg"),
        "linux" => Some("CSC-Installer-Linux.sh"),
        _ => None,
    }
}

fn update_csc() -> Result<(), String> {
    if another_csc_instance_running()? {
        return Err("Another CSC instance is already open, please close all open CSC instances before updating".into());
    }

    let current = env!("CARGO_PKG_VERSION");
    let latest = latest_release_tag()?;
    if !release_version_is_newer(&latest, current) {
        println!("CSC is already up to date ({}).", current);
        return Ok(());
    }

    let asset = installer_asset_name(env::consts::OS)
        .ok_or_else(|| format!("Automatic updates are not supported on {}.", env::consts::OS))?;
    let temporary_directory = env::temp_dir().join(format!("csc-update-{}", std::process::id()));
    fs::create_dir(&temporary_directory)
        .map_err(|error| format!("Could not create update directory '{}': {error}", temporary_directory.display()))?;
    let installer_path = temporary_directory.join(asset);
    let download_url = format!("https://github.com/Ceebug/Ceescript/releases/latest/download/{asset}");
    let download = Command::new("curl")
        .args(["--connect-timeout", "10", "--fail", "--location", "--retry", "3", "--proto", "=https", "--tlsv1.2", "-o"])
        .arg(&installer_path)
        .arg(&download_url)
        .output()
        .map_err(|error| format!("Could not start curl to download the CSC installer: {error}"))?;
    if !download.status.success() || !installer_path.is_file() || fs::metadata(&installer_path).map(|m| m.len()).unwrap_or(0) == 0 {
        let _ = fs::remove_dir_all(&temporary_directory);
        return Err(format!("Could not download {asset}: {}", String::from_utf8_lossy(&download.stderr).trim()));
    }

    println!("[Insert spinner here (It is too hard to draw one during an update)] Updating CSC...");
    #[cfg(not(windows))]
    let executable = env::current_exe().map_err(|error| format!("Could not locate the running CSC executable: {error}"))?;
    #[cfg(windows)]
    {
        let helper_path = temporary_directory.join("update-csc.ps1");
        let helper_source = r#"
param(
    [int]$ParentPid,
    [string]$InstallerPath,
    [string]$OldVersion,
    [string]$NewVersion,
    [string]$TemporaryDirectory
)
$parent = Get-Process -Id $ParentPid -ErrorAction SilentlyContinue
if ($parent) { $parent.WaitForExit() }
$process = Start-Process -FilePath $InstallerPath -ArgumentList @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-') -Wait -PassThru -WindowStyle Hidden
if ($process.ExitCode -ne 0) {
    Write-Error "The CSC installer exited with code $($process.ExitCode)."
    exit $process.ExitCode
}
Remove-Item -LiteralPath $TemporaryDirectory -Recurse -Force
Write-Output "CSC Updated from $OldVersion to $NewVersion"
Write-Output "Type CSC to relaunch"
"#;
        fs::write(&helper_path, helper_source)
            .map_err(|error| format!("Could not write the Windows update helper: {error}"))?;
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&helper_path)
            .arg("-ParentPid")
            .arg(std::process::id().to_string())
            .arg("-InstallerPath")
            .arg(&installer_path)
            .arg("-OldVersion")
            .arg(current)
            .arg("-NewVersion")
            .arg(latest.trim_start_matches('v'))
            .arg("-TemporaryDirectory")
            .arg(&temporary_directory)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| {
                let _ = fs::remove_dir_all(&temporary_directory);
                format!("Could not start the Windows CSC update helper: {error}")
            })?;
    }
    #[cfg(not(windows))]
    {
        let mut helper = Command::new(executable);
        helper
            .arg("--__csc-update-helper")
            .arg(std::process::id().to_string())
            .arg(&installer_path)
            .arg(current)
            .arg(latest.trim_start_matches('v'));
        helper.stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
        helper.spawn().map_err(|error| {
            let _ = fs::remove_dir_all(&temporary_directory);
            format!("Could not start the CSC update helper: {error}")
        })?;
    }
    Ok(())
}

fn run_update_helper(args: Vec<String>) -> Result<(), String> {
    if args.len() != 4 {
        return Err("Invalid internal update-helper arguments.".into());
    }
    let parent_pid = args[0].parse::<u32>().map_err(|_| "Invalid update parent process ID.")?;
    let installer_path = PathBuf::from(&args[1]);
    let old_version = &args[2];
    let new_version = &args[3];
    let temporary_directory = installer_path.parent().map(Path::to_path_buf)
        .ok_or("Invalid temporary installer path.")?;

    while process_exists(parent_pid) {
        thread::sleep(Duration::from_millis(200));
    }

    let status = run_platform_installer(&installer_path)?;
    let _ = fs::remove_dir_all(&temporary_directory);
    if !status {
        return Err("The CSC installer failed. CSC may need to be updated manually.".into());
    }
    println!("CSC Updated from {old_version} to {new_version}");
    println!("Type CSC to relaunch");
    Ok(())
}

#[cfg(target_os = "windows")]
fn run_platform_installer(installer: &Path) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let status = Command::new(installer)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|error| format!("Could not launch the CSC installer: {error}"))?;
    Ok(status.success())
}

#[cfg(target_os = "macos")]
fn run_platform_installer(installer: &Path) -> Result<bool, String> {
    let status = Command::new("sudo")
        .arg("/usr/sbin/installer")
        .arg("-pkg")
        .arg(installer)
        .args(["-target", "/"])
        .status()
        .map_err(|error| format!("Could not launch the macOS CSC installer through sudo: {error}"))?;
    Ok(status.success())
}

#[cfg(target_os = "linux")]
fn run_platform_installer(installer: &Path) -> Result<bool, String> {
    let status = Command::new("sh")
        .arg(installer)
        .status()
        .map_err(|error| format!("Could not launch the Linux CSC installer: {error}"))?;
    Ok(status.success())
}

#[cfg(target_os = "windows")]
fn process_exists(pid: u32) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .is_some_and(|output| output.lines().any(|line| line.contains(&format!("\"{pid}\""))))
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .is_some_and(|output| !String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

#[cfg(target_os = "windows")]
fn another_csc_instance_running() -> Result<bool, String> {
    let output = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq csc.exe", "/FO", "CSV", "/NH"])
        .output()
        .map_err(|error| format!("Could not check for other CSC instances: {error}"))?;
    if !output.status.success() {
        return Err("Could not check for other CSC instances using tasklist.".into());
    }
    let current_pid = std::process::id();
    let listing = String::from_utf8_lossy(&output.stdout);
    Ok(listing.lines().any(|line| {
        let columns = line.split(',').collect::<Vec<_>>();
        columns.len() > 1
            && columns[0].trim_matches('"').eq_ignore_ascii_case("csc.exe")
            && columns[1].trim_matches('"').parse::<u32>().ok().is_some_and(|pid| pid != current_pid)
    }))
}

#[cfg(unix)]
fn another_csc_instance_running() -> Result<bool, String> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "comm="])
        .output()
        .map_err(|error| format!("Could not check for other CSC instances: {error}"))?;
    if !output.status.success() {
        return Err("Could not check for other CSC instances using ps.".into());
    }
    let current_pid = std::process::id();
    Ok(String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        let mut columns = line.split_whitespace();
        let pid = columns.next().and_then(|value| value.parse::<u32>().ok());
        let name = columns.next().unwrap_or_default();
        pid.is_some_and(|pid| pid != current_pid)
            && Path::new(name).file_name().and_then(|value| value.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("csc"))
    }))
}

fn print_update_banner() {
    let current = env!("CARGO_PKG_VERSION");
    let latest = latest_release_tag().ok();
    let Some(latest) = latest.filter(|version| release_version_is_newer(version, current)) else { return; };
    let download_url = "https://github.com/Ceebug/Ceescript/releases/latest".to_owned();
    let clickable_link = format!(
        "\x1b]8;;{download_url}\x1b\\{download_url}\x1b]8;;\x1b\\"
    );
    let lines = [
        "Update available!".to_owned(), 
        format!("Current version: {current}"),
        format!("New version: {latest}"),
        "Run csc --u or csc --update to update.".to_owned(),
        format!("Download: {clickable_link}"),
    ];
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
        "  --o, --output <path>          Set executable output path\n",
        "  --ol, --opt-level <0|1|2|3>  Set optimization level (default: 2)\n",
        "  --reload                    Re-download remote imports instead of using the cache\n",
        "  --target, --t <triple>      Compile for a target triple using Clang\n",
        "  --sysroot <path>            Use the target system root for cross-compilation\n",
        "  --an, --app-name <name>     Set application name\n",
        "  --av, --app-version <version> Set application version metadata\n",
        "  --ad, --app-description <text> Set application description metadata\n",
        "  --aa, --app-author <name>    Set application author metadata\n",
        "  --i, --icon <path>           Set application icon\n",
        "  --v, --version                Show the compiler version\n",
        "  --h, --help                   Show this help\n",
        "  --u, --update                 Update CSC to the latest release\n"
    ))
}

#[cfg(test)]
mod compilation_target_tests {
    use super::CompilationTarget;
    use std::path::PathBuf;

    #[test]
    fn recognizes_supported_target_operating_systems() {
        let windows = CompilationTarget { triple: Some("x86_64-pc-windows-gnu".into()), sysroot: None };
        let linux = CompilationTarget { triple: Some("aarch64-unknown-linux-musl".into()), sysroot: None };
        let macos = CompilationTarget { triple: Some("aarch64-apple-darwin".into()), sysroot: None };
        assert!(windows.validate().is_ok() && windows.is_windows());
        assert!(linux.validate().is_ok() && linux.is_linux());
        assert!(macos.validate().is_ok() && macos.is_macos());
    }

    #[test]
    fn converts_clang_target_triples_to_zig_target_syntax() {
        let linux = CompilationTarget { triple: Some("aarch64-unknown-linux-musl".into()), sysroot: None };
        let windows = CompilationTarget { triple: Some("x86_64-w64-windows-gnu".into()), sysroot: None };
        let windows_arm64 = CompilationTarget { triple: Some("aarch64-w64-windows-gnu".into()), sysroot: None };
        let macos = CompilationTarget { triple: Some("aarch64-apple-darwin".into()), sysroot: None };
        assert_eq!(linux.zig_target_triple().as_deref(), Some("aarch64-linux-musl"));
        assert_eq!(windows.zig_target_triple().as_deref(), Some("x86_64-windows-gnu"));
        assert_eq!(windows_arm64.zig_target_triple().as_deref(), Some("aarch64-windows-gnu"));
        assert_eq!(macos.zig_target_triple().as_deref(), Some("aarch64-macos"));
    }

    #[test]
    fn rejects_glibc_linux_targets() {
        let target = CompilationTarget { triple: Some("x86_64-unknown-linux-gnu".into()), sysroot: None };
        assert!(target.validate().unwrap_err().contains("must use the musl ABI"));
    }

    #[test]
    fn rejects_target_triples_for_unsupported_operating_systems() {
        let target = CompilationTarget { triple: Some("x86_64-unknown-freebsd".into()), sysroot: None };
        assert!(target.validate().unwrap_err().contains("supported target OS"));
    }

    #[test]
    fn rejects_malformed_target_triples() {
        let target = CompilationTarget { triple: Some("x86_64;--help".into()), sysroot: None };
        assert!(target.validate().unwrap_err().contains("Invalid target triple"));
    }

    #[test]
    fn accepts_a_sysroot_without_a_target_override() {
        let target = CompilationTarget { triple: None, sysroot: Some(PathBuf::from("/toolchain/sysroot")) };
        assert!(target.validate().is_ok());
    }
}

#[cfg(test)]
mod update_tests {
    use super::{extract_json_string_field, installer_asset_name, release_version_is_newer};

    #[test]
    fn selects_the_published_installer_for_each_supported_os() {
        assert_eq!(installer_asset_name("windows"), Some("CSC-Installer-Windows.exe"));
        assert_eq!(installer_asset_name("macos"), Some("CSC-Installer-macOS.pkg"));
        assert_eq!(installer_asset_name("linux"), Some("CSC-Installer-Linux.sh"));
        assert_eq!(installer_asset_name("freebsd"), None);
    }

    #[test]
    fn extracts_the_release_tag_from_github_json() {
        assert_eq!(
            extract_json_string_field(r#"{"tag_name":"v1.2.3","name":"Release"}"#, "tag_name").as_deref(),
            Some("v1.2.3")
        );
    }

    #[test]
    fn release_tag_extraction_handles_escaped_json_strings() {
        assert_eq!(
            extract_json_string_field(r#"{"name":"CSC \"release\"","tag_name":"v1.2.3"}"#, "name").as_deref(),
            Some("CSC \"release\"")
        );
    }

    #[test]
    fn compares_release_versions_for_update_checks() {
        assert!(release_version_is_newer("v1.2.0", "1.1.9"));
        assert!(!release_version_is_newer("v1.1.0", "1.1.0"));
    }
}
