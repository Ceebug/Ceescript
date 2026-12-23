mod parser;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
    str::FromStr,
};

use cranelift_codegen::{
    ir::{
        AbiParam, InstBuilder, MemFlagsData, Type, UserFuncName, Value as IrValue,
        condcodes::IntCC, types,
    },
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};

fn main() {
    if let Err(error) = run() {
        eprintln!("Ceescript compiler error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--version") {
        println!("csc {}", env!("CARGO_PKG_VERSION"));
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
    let mut target_triple = None::<String>;
    let mut clang = env::var("CC").unwrap_or_else(|_| "clang".to_owned());
    let mut sysroot = None::<PathBuf>;
    let mut metadata = AppMetadata::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-o" | "--output" => {
                output = Some(PathBuf::from(
                    args.next().ok_or("Expected a path after --output")?,
                ));
            }
            "--opt-level" => {
                opt_level = args
                    .next()
                    .ok_or("Expected 0, 1, 2, or 3 after --opt-level")?;
                if !matches!(opt_level.as_str(), "0" | "1" | "2" | "3") {
                    return Err("Optimization level must be 0, 1, 2, or 3".into());
                }
            }
            "--clang" => {
                clang = args.next().ok_or("Expected a compiler path after --clang")?;
            }
            "--sysroot" => {
                sysroot = Some(PathBuf::from(args.next().ok_or("Expected a path after --sysroot")?));
            }
            "--target" => {
                if target_triple.is_some() {
                    return Err("--target may only be specified once".into());
                }
                target_triple = Some(
                    args.next().ok_or("Expected a target triple after --target")?,
                );
            }
            "--app-name" => {
                metadata.name = Some(args.next().ok_or("Expected a value after --app-name")?)
            }
            "--app-version" => {
                metadata.version = Some(args.next().ok_or("Expected a value after --app-version")?)
            }
            "--app-description" => {
                metadata.description = Some(
                    args.next()
                        .ok_or("Expected a value after --app-description")?,
                )
            }
            "--app-author" => {
                metadata.author = Some(args.next().ok_or("Expected a value after --app-author")?)
            }
            "--icon" => {
                metadata.icon = Some(PathBuf::from(
                    args.next().ok_or("Expected a path after --icon")?,
                ))
            }
            "--version" => {
                println!("csc {}", env!("CARGO_PKG_VERSION"));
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

    let source_path = input.ok_or_else(usage)?;
    let target = CompilationTarget::new(target_triple)?;
    if metadata.has_values() && !(target.is_windows || target.is_macos || target.is_linux) {
        return Err("Application metadata is supported only for Linux, Windows, and macOS targets".into());
    }
    let source = fs::read_to_string(&source_path)
        .map_err(|e| format!("Could not read '{}': {e}", source_path.display()))?;
    let program = parser::parse(&source)?;

    let requested_output = output.unwrap_or_else(|| {
        let mut path = source_path.with_extension("");
        path.set_extension(if target.is_windows { "exe" } else { "out" });
        path
    });

    let (output_path, executable_path) = if target.is_macos && metadata.has_values() {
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

    let object_path = executable_path.with_extension(if target.is_windows { "obj" } else { "o" });
    let spinner = CompilationSpinner::start();
    emit_object(&program, &object_path, &opt_level, &target)?;
    let (runtime_source_path, runtime_object_path) = compile_runtime_support(&object_path, &target, &clang, sysroot.as_deref())?;

    let resource_path = if target.is_windows && metadata.has_values() {
        Some(compile_windows_resources(&executable_path, &metadata)?)
    } else {
        None
    };

    link_object(
        &object_path,
        &executable_path,
        resource_path.as_deref(),
        Some(&runtime_object_path),
        &target,
        &clang,
        sysroot.as_deref(),
    )?;
    let _ = fs::remove_file(&object_path);
    let _ = fs::remove_file(&runtime_source_path);
    let _ = fs::remove_file(&runtime_object_path);
    if let Some(resource) = resource_path {
        let _ = fs::remove_file(resource);
    }

    if metadata.has_values() {
        write_application_metadata(&output_path, &metadata, &target)?;
    }

    spinner.finish();
    println!(
        "Compiled {} -> {}",
        source_path.display(),
        output_path.display()
    );
    Ok(())
}

struct CompilationSpinner {
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CompilationSpinner {
    fn start() -> Self {
        let running = Arc::new(AtomicBool::new(io::stderr().is_terminal()));
        let worker = if running.load(Ordering::Relaxed) {
            let running = Arc::clone(&running);
            Some(thread::spawn(move || {
                let spinner = rattles::presets::braille::dots();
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

fn write_application_metadata(output: &Path, metadata: &AppMetadata, target: &CompilationTarget) -> Result<(), String> {
    if target.is_windows {
        Ok(())
    } else if target.is_macos {
        write_macos_application_metadata(output, metadata)
    } else if target.is_linux {
        write_linux_application_metadata(output, metadata, target.is_cross_target)
    } else {
        Err("Application metadata is supported only for Linux, Windows, and macOS targets".into())
    }
}

fn write_linux_application_metadata(output: &Path, metadata: &AppMetadata, is_cross_target: bool) -> Result<(), String> {
    let output = if is_cross_target {
        output.to_path_buf()
    } else {
        output.canonicalize()
            .map_err(|e| format!("Could not resolve output path: {e}"))?
    };
    let name = metadata.name.as_deref().unwrap_or_else(|| {
        output
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Ceescript application")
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
        if is_cross_target {
            output.file_name().unwrap_or(output.as_os_str()).to_string_lossy().into_owned()
        } else {
            desktop_exec_escape(&output)
        },
        if is_cross_target {
            output.file_name().unwrap_or(output.as_os_str()).to_string_lossy().into_owned()
        } else {
            desktop_exec_escape(&output)
        }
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

fn compile_windows_resources(output: &Path, metadata: &AppMetadata) -> Result<PathBuf, String> {
    let rc_path = output.with_extension("ceescript.rc");
    let resource_path = output.with_extension("ceescript.res");
    let mut rc = String::from("#pragma code_page(65001)\n");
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
        let app_name = metadata.name.as_deref().unwrap_or("Ceescript application");
        let description = metadata.description.as_deref().unwrap_or(app_name);
        let author = metadata.author.as_deref().unwrap_or("");
        rc.push_str(&format!(
            "1 VERSIONINFO\n FILEVERSION {numeric_version}\n PRODUCTVERSION {numeric_version}\n FILEFLAGSMASK 0x3fL\n FILEFLAGS 0x0L\n FILEOS 0x40004L\n FILETYPE 0x1L\n FILESUBTYPE 0x0L\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"FileDescription\", \"{}\\0\"\n   VALUE \"ProductName\", \"{}\\0\"\n   VALUE \"CompanyName\", \"{}\\0\"\n   VALUE \"FileVersion\", \"{}\\0\"\n   VALUE \"ProductVersion\", \"{}\\0\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
            rc_string_escape(description), rc_string_escape(app_name), rc_string_escape(author),
            rc_string_escape(version), rc_string_escape(version)
        ));
    }
    if rc.is_empty() {
        return Err("No Windows application resources were specified".into());
    }
    fs::write(&rc_path, rc).map_err(|e| format!("Could not write Windows resource script: {e}"))?;

    let tool = "llvm-rc";
    let result = Command::new(tool)
        .args(["/fo"])
        .arg(&resource_path)
        .arg(&rc_path)
        .output()
        .map_err(|e| format!("Could not start Windows resource compiler '{tool}': {e}. Install LLVM's resource compiler and add it to PATH."))?;
    if !result.status.success() {
        return Err(format!(
            "Windows resource compiler failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let _ = fs::remove_file(&rc_path);
    Ok(resource_path)
}

fn rc_path_escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn rc_string_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "")
}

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

fn write_macos_application_metadata(bundle: &Path, metadata: &AppMetadata) -> Result<(), String> {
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
        plist.push_str(&format!(" <key>CFBundleShortVersionString</key><string>{numeric_version}</string>\n <key>CFBundleVersion</key><string>{numeric_version}</string>\n <key>CeescriptApplicationVersion</key><string>{}</string>\n", plist_escape(version)));
    }
    if let Some(description) = &metadata.description {
        plist.push_str(&format!(
            " <key>CFBundleGetInfoString</key><string>{}</string>\n",
            plist_escape(description)
        ));
    }
    if let Some(author) = &metadata.author {
        plist.push_str(&format!(
            " <key>CeescriptApplicationAuthor</key><string>{}</string>\n",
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

fn plist_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
        .replace('\'', "&apos;")
}

fn bundle_identifier(name: &str) -> String {
    let slug = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "com.ceescript.application".to_owned()
    } else if slug.as_bytes()[0].is_ascii_alphabetic() {
        format!("com.ceescript.{slug}")
    } else {
        format!("com.ceescript.app-{slug}")
    }
}

fn desktop_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn desktop_exec_escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
        .replace('\t', "\\t")
}

#[derive(Clone)]
enum RuntimeStringSource {
    FileRead(String),
    EnvironmentGet(String),
    Argument(u32),
    StdinRead,
    Variable(String),
    TcpReceive {
        variable: String,
        maximum: u32,
    },
    UdpReceive {
        variable: String,
        maximum: u32,
    },
    SecureRandom(u32),
    SecureRandomFrom(Box<RuntimeStringSource>),
    NativeCall {
        operation: u32,
        arguments: Vec<String>,
    },
}

#[derive(Clone)]
struct UserFunction {
    parameters: Vec<String>,
    body: Vec<parser::Statement>,
}

#[derive(Clone)]
enum Value {
    Number(f64),
    Boolean(bool),
    Null,
    String(String),
    Array(Vec<Value>),
    RuntimeString(RuntimeStringSource),
    ProcessHandle(String),
    NetworkHandle(String),
}

#[derive(Clone)]
enum StreamKind {
    Stdout,
    Stderr,
}

enum StringOperand {
    Static(String),
    Runtime(RuntimeStringSource),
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
    },
    StreamWrite {
        stream: StreamKind,
        contents: StringOperand,
    },
    Write {
        path: String,
        contents: String,
        mode: parser::WriteMode,
    },
    WriteRuntimeString {
        path: String,
        source: RuntimeStringSource,
        mode: parser::WriteMode,
    },
    Create {
        path: String,
    },
    Delete {
        path: String,
    },
    Rename {
        source: String,
        destination: String,
    },
    Sleep {
        milliseconds: u32,
    },
    EnvironmentSet {
        name: String,
        value: String,
    },
    EnvironmentRemove {
        name: String,
    },
    ProcessStart {
        variable: String,
        path: String,
    },
    ProcessStartRuntime {
        variable: String,
        source: RuntimeStringSource,
    },
    ProcessWait {
        variable: String,
    },
    ProcessKill {
        variable: String,
    },
    TcpConnect {
        variable: String,
        host: String,
        port: u32,
    },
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
    UdpSend {
        variable: String,
        contents: StringOperand,
        host: String,
        port: u32,
    },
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
            } => {
                if variables.contains_key(name) {
                    return Err(format!("Function '{name}' conflicts with a variable"));
                }
                if functions
                    .insert(
                        name.clone(),
                        UserFunction {
                            parameters: parameters.clone(),
                            body: body.clone(),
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
            if let Some(function) = functions.get(&target).cloned() {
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
    Ok(functions)
}

thread_local! {
    static USER_FUNCTION_CALL_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct FunctionCallGuard;

impl FunctionCallGuard {
    fn enter(name: &str) -> Result<Self, String> {
        USER_FUNCTION_CALL_DEPTH.with(|depth| {
            let current = depth.get();
            if current >= 256 {
                return Err(format!(
                    "Function call depth exceeded 256 while calling '{name}'"
                ));
            }
            depth.set(current + 1);
            Ok(Self)
        })
    }
}

impl Drop for FunctionCallGuard {
    fn drop(&mut self) {
        USER_FUNCTION_CALL_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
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
        Expression::String(value) => Ok(Value::String(interpolate(
            value,
            variables,
            constants,
            functions,
            file_actions,
            in_function,
            return_value,
        )?)),
        Expression::Variable(name) => variables
            .get(&format!("\0private:{name}"))
            .or_else(|| variables.get(name))
            .cloned()
            .ok_or_else(|| format!("Undefined variable '{name}'")),
        Expression::Array(elements) => {
            let mut values = Vec::with_capacity(elements.len());
            for element in elements {
                values.push(evaluate(element, variables, constants, functions, file_actions, in_function, return_value)?);
            }
            Ok(Value::Array(values))
        }
        Expression::Index(array, index) => {
            let array = evaluate(array, variables, constants, functions, file_actions, in_function, return_value)?;
            let index = evaluate(index, variables, constants, functions, file_actions, in_function, return_value)?;
            let index = match index {
                Value::Number(value) if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= usize::MAX as f64 => value as usize,
                Value::Number(_) => return Err("Array index must be a non-negative whole number".into()),
                _ => return Err("Array index must be a number".into()),
            };
            match array {
                Value::Array(values) => values.get(index).cloned().ok_or_else(|| format!("Array index {index} is out of bounds for length {}", values.len())),
                _ => Err("Array indexing requires an array".into()),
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
                Value::String(path) => path,
                _ => return Err("file.read path must be a string".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::FileRead(path)))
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
                    _ => Err("numberToString expects a number".into()),
                },
                "stringtonumber" => match values.remove(0) {
                    Value::String(value) => value.parse::<f64>().map(Value::Number).map_err(|_| "stringToNumber argument must contain a valid number".into()),
                    _ => Err("stringToNumber expects a string".into()),
                },
                "pow" => match (&values[0], &values[1]) {
                    (Value::Number(base), Value::Number(exponent)) => Ok(Value::Number(base.powf(*exponent))),
                    _ => Err("pow expects two numbers".into()),
                },
                operation => match values.remove(0) {
                    Value::Number(value) => Ok(Value::Number(match operation {
                        "abs" => value.abs(), "round" => value.round(), "floor" => value.floor(),
                        "ceil" => value.ceil(), "sin" => value.sin(), "cos" => value.cos(),
                        "tan" => value.tan(), "asin" => value.asin(), "acos" => value.acos(),
                        "atan" => value.atan(), "sqrt" => value.sqrt(), _ => unreachable!(),
                    })),
                    _ => Err(format!("{name} expects a number")),
                },
            }
        }
        Expression::Call { name, arguments } if name == "warn" || name == "info" => {
            if arguments.len() != 1 { return Err(format!("{name} expects exactly one message")); }
            let message = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(message) => message,
                _ => return Err(format!("{name} message must be a string")),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall {
                operation: if name == "warn" { 15 } else { 16 }, arguments: vec![message],
            }))
        }
        Expression::Call { name, arguments } if name == "getconsolesize" => {
            if arguments.len() > 1 { return Err("getConsoleSize expects zero or one argument".into()); }
            let axis = if let Some(argument) = arguments.first() {
                match argument {
                    Expression::Variable(axis) if axis == "x" || axis == "y" => axis.clone(),
                    _ => return Err("getConsoleSize argument must be x or y".into()),
                }
            } else { String::new() };
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 14, arguments: vec![axis] }))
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
                Value::String(value) => value,
                _ => return Err("input prompt must be a string".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 12, arguments: vec![prompt] }))
        }
        Expression::Call { name, arguments } if name == "listinput" => {
            if arguments.is_empty() {
                return Err("listInput expects at least one choice".into());
            }
            let mut choices = Vec::new();
            for argument in arguments {
                match evaluate(argument, variables, constants, functions, file_actions, in_function, return_value)? {
                    Value::String(value) if !value.is_empty() => choices.push(value),
                    Value::String(_) => return Err("listInput choices cannot be empty".into()),
                    _ => return Err("listInput choices must be strings".into()),
                }
            }
            if choices.iter().any(|choice| choice.contains('\u{1f}')) {
                return Err("listInput choices cannot contain the reserved unit-separator character".into());
            }
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 9, arguments: vec![choices.join("\u{1f}")] }))
        }
        Expression::Call { name, arguments } if matches!(name.as_str(), "rpls" | "replacescreen" | "rplacescreen") => {
            if arguments.len() != 1 {
                return Err(format!("{name} expects exactly one string argument"));
            }
            let contents = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                Value::String(value) => value,
                _ => return Err(format!("{name} argument must be a string")),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall { operation: 10, arguments: vec![contents] }))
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
            let mut values = Vec::with_capacity(arguments.len());
            for (index, argument) in arguments.iter().enumerate() {
                let value = evaluate(
                    argument,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?;
                if matches!(name.as_str(), "serial.read" | "serial.write") && index == 1 {
                    match &value {
                        Value::Number(number)
                            if number.is_finite()
                                && number.fract() == 0.0
                                && *number >= 1.0
                                && *number <= 4_000_000.0 => {}
                        Value::Number(_) => {
                            return Err(format!(
                                "{name} baud rate must be a whole number from 1 to 4000000"
                            ));
                        }
                        _ => return Err(format!("{name} baud rate must be a number")),
                    }
                }
                if name == "serial.read" && index == 2 {
                    match &value {
                        Value::Number(number) if number.is_finite() && number.fract() == 0.0 && *number >= 1.0 && *number <= 1_048_576.0 => {},
                        Value::Number(_) => return Err("serial.read maximum byte count must be a whole number from 1 to 1048576".into()),
                        _ => return Err("serial.read maximum byte count must be a number".into()),
                    }
                }
                if name == "serial.write" && index == 2 && !matches!(value, Value::String(_)) {
                    return Err("serial.write contents must be a string".into());
                }
                let text = match value {
                    Value::String(value) => value,
                    Value::Number(value)
                        if value.is_finite()
                            && value.fract() == 0.0
                            && value >= 0.0
                            && value <= u32::MAX as f64 =>
                    {
                        (value as u32).to_string()
                    }
                    Value::Number(_) => {
                        return Err(format!(
                            "{name} argument {} must be a non-negative whole number or string",
                            index + 1
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "{name} argument {} must be a string or number",
                            index + 1
                        ));
                    }
                };
                if index == 0
                    && matches!(
                        name.as_str(),
                        "file.watch"
                            | "serial.read"
                            | "serial.write"
                            | "signal.wait"
                            | "bluetooth.pair"
                    )
                    && text.is_empty()
                {
                    return Err(format!("{name} first argument cannot be empty"));
                }
                values.push(text);
            }
            Ok(Value::RuntimeString(RuntimeStringSource::NativeCall {
                operation,
                arguments: values,
            }))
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
                _ => return Err("random.secure byte count must be a number or a numeric runtime string".into()),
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
            let maximum = match evaluate(
                &arguments[1],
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
                        && value <= 65507.0 =>
                {
                    value as u32
                }
                Value::Number(_) => {
                    return Err(
                        "net.udp.receive maximum must be a whole number from 1 to 65507".into(),
                    );
                }
                _ => return Err("net.udp.receive maximum must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::UdpReceive {
                variable,
                maximum,
            }))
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
            let maximum = match evaluate(
                &arguments[1],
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
                        && value <= 16_777_216.0 =>
                {
                    value as u32
                }
                Value::Number(_) => {
                    return Err(
                        "net.receive maximum must be a whole number from 1 to 16777216".into(),
                    );
                }
                _ => return Err("net.receive maximum must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::TcpReceive {
                variable,
                maximum,
            }))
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
            let index = match evaluate(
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
                        && value >= 0.0
                        && value < u32::MAX as f64 =>
                {
                    value as u32
                }
                Value::Number(_) => return Err(
                    "args.get index must be a non-negative whole number within the 32-bit range"
                        .into(),
                ),
                _ => return Err("args.get index must be a number".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::Argument(index)))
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
                Value::String(name) if !name.is_empty() => name,
                Value::String(_) => return Err("env.get variable name cannot be empty".into()),
                _ => return Err("env.get variable name must be a string".into()),
            };
            Ok(Value::RuntimeString(RuntimeStringSource::EnvironmentGet(
                name,
            )))
        }
        Expression::Call { name, arguments } if name.contains('.') && variables.get(name.split('.').next().unwrap_or("")).is_some_and(|value| matches!(value, Value::Array(_))) => {
            let (receiver, method) = name.split_once('.').unwrap();
            let mut values = match variables.get(receiver).cloned() {
                Some(Value::Array(values)) => values,
                _ => unreachable!(),
            };
            if constants.contains(receiver) && matches!(method, "push" | "pop" | "shift" | "unshift" | "splice") {
                return Err(format!("Cannot modify constant array '{receiver}'"));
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
            variables.insert(receiver.to_owned(), Value::Array(values));
            Ok(result)
        }
        Expression::Call { name, arguments } if functions.contains_key(name) => {
            let _call_guard = FunctionCallGuard::enter(name)?;
            let function = functions.get(name).expect("function checked above").clone();
            let mut values = Vec::new();
            for argument in arguments.iter().take(function.parameters.len()) {
                values.push(evaluate(
                    argument,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?);
            }
            let previous_private_variables = variables.iter()
                .filter(|(key, _)| key.starts_with("\0private:"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Vec<_>>();
            let previous_private_constants = constants.iter()
                .filter(|key| key.starts_with("\0private:"))
                .cloned()
                .collect::<Vec<_>>();
            variables.retain(|key, _| !key.starts_with("\0private:"));
            constants.retain(|key| !key.starts_with("\0private:"));
            let mut previous_parameters = Vec::new();
            for (index, parameter) in function.parameters.iter().enumerate() {
                previous_parameters.push((
                    parameter.clone(),
                    variables.remove(parameter),
                    constants.remove(parameter),
                ));
                variables.insert(
                    parameter.clone(),
                    values.get(index).cloned().unwrap_or(Value::Null),
                );
            }
            let mut function_return = None;
            let flow_result = execute_statements(
                &function.body,
                variables,
                constants,
                functions,
                file_actions,
                true,
                &mut function_return,
            );
            variables.retain(|key, _| !key.starts_with("\0private:"));
            for (key, value) in previous_private_variables { variables.insert(key, value); }
            constants.retain(|key| !key.starts_with("\0private:"));
            for key in previous_private_constants { constants.insert(key); }
            let flow = flow_result?;
            for (parameter, previous, was_constant) in previous_parameters {
                variables.remove(&parameter);
                constants.remove(&parameter);
                if let Some(value) = previous {
                    variables.insert(parameter.clone(), value);
                }
                if was_constant {
                    constants.insert(parameter);
                }
            }
            match flow {
                ExecutionFlow::Continue | ExecutionFlow::FunctionExit => {}
                ExecutionFlow::Exit(code) => {
                    return Err(format!(
                        "Function '{name}' attempted to exit the application with code {code}"
                    ));
                }
                ExecutionFlow::Break => return Err("break cannot cross a function boundary".into()),
                ExecutionFlow::ContinueLoop => {
                    return Err("continue cannot cross a function boundary".into());
                }
            }
            Ok(function_return.unwrap_or(Value::Number(0.0)))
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
                BinaryOp::And | BinaryOp::Or => match (left, right) {
                    (Value::Boolean(a), Value::Boolean(b)) => {
                        Ok(Value::Boolean(if matches!(op, BinaryOp::And) {
                            a && b
                        } else {
                            a || b
                        }))
                    }
                    _ => Err("Boolean operators require true or false values".into()),
                },
                BinaryOp::Equal | BinaryOp::NotEqual => {
                    let equal = match (&left, &right) {
                        (Value::Number(a), Value::Number(b)) => a == b,
                        (Value::Boolean(a), Value::Boolean(b)) => a == b,
                        (Value::String(a), Value::String(b)) => a == b,
                        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(left, right)| values_equal(left, right)),
                        (Value::Null, Value::Null) => true,
                        (Value::Null, _) | (_, Value::Null) => false,
                        (Value::RuntimeString(_), _) | (_, Value::RuntimeString(_)) => {
                            return Err("Runtime string comparisons are not supported yet".into());
                        }
                        (Value::ProcessHandle(_), _) | (_, Value::ProcessHandle(_)) => {
                            return Err("Process handles cannot be compared".into());
                        }
_ => false,
                    };
                    Ok(Value::Boolean(if matches!(op, BinaryOp::Equal) {
                        equal
                    } else {
                        !equal
                    }))
                }
                BinaryOp::Greater
                | BinaryOp::Less
                | BinaryOp::GreaterEqual
                | BinaryOp::LessEqual => {
                    let ordering = match (&left, &right) {
                        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b),
                        (Value::String(a), Value::String(b)) => Some(a.cmp(b)),
                        _ => {
                            return Err(
                                "Comparison requires values of the same comparable type".into()
                            );
                        }
                    }
                    .ok_or("Cannot compare NaN values")?;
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
        Value::ProcessHandle(_) => "<process handle>".into(),
        Value::NetworkHandle(_) => "<network handle>".into(),
    }
}

enum ExecutionFlow {
    Continue,
    Exit(i32),
    FunctionExit,
    Break,
    ContinueLoop,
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
                let key = format!("\0private:{name}");
                if constants.contains(&key) {
                    return Err(format!("Cannot reassign private constant '{name}'"));
                }
                let value = evaluate(value, variables, constants, functions, file_actions, in_function, return_value)?;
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
                let target = if variables.contains_key(&private_key) { &private_key } else { name };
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
                    _ => {
                        return Err(format!(
                            "Increment/decrement requires numeric variable '{name}'"
                        ));
                    }
                }
            }
            parser::Statement::CompoundAssign { name, op, value } => {
                let private_key = format!("\0private:{name}");
                let target = if variables.contains_key(&private_key) { &private_key } else { name };
                if constants.contains(target) {
                    return Err(format!("Cannot modify constant '{name}'"));
                }
                let left = variables
                    .get(target)
                    .cloned()
                    .ok_or_else(|| format!("Undefined variable '{name}'"))?;
                let right = evaluate(
                    value,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?;
                let expression = parser::Expression::Binary {
                    left: Box::new(match left {
                        Value::Number(value) => parser::Expression::Number(value),
                        _ => {
                            return Err(format!(
                                "Compound arithmetic requires numeric variable '{name}'"
                            ));
                        }
                    }),
                    op: *op,
                    right: Box::new(match right {
                        Value::Number(value) => parser::Expression::Number(value),
                        _ => return Err("Compound arithmetic requires a numeric value".into()),
                    }),
                };
                let updated = evaluate(
                    &expression,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )?;
                variables.insert(target.clone(), updated);
            }
            parser::Statement::Assign {
                name,
                value,
                constant,
            } => {
                let private_key = format!("\0private:{name}");
                let target = if variables.contains_key(&private_key) { &private_key } else { name };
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
                        let port = match evaluate(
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
                                    && value >= 0.0
                                    && value <= 65535.0 =>
                            {
                                value as u32
                            }
                            Value::Number(_) => {
                                return Err(
                                    "net.udp.open port must be a whole number from 0 to 65535"
                                        .into(),
                                );
                            }
                            _ => return Err("net.udp.open port must be a number".into()),
                        };
                        file_actions.push(CompiledAction::UdpOpen {
                            variable: name.clone(),
                            port,
                        });
                        Value::NetworkHandle(name.clone())
                    } else if function == "net.tcp.connect" {
                        if arguments.len() != 2 {
                            return Err("net.tcp.connect expects a host and port".into());
                        }
                        let host = match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(host) if !host.is_empty() => host,
                            Value::String(_) => {
                                return Err("net.tcp.connect host cannot be empty".into());
                            }
                            _ => return Err("net.tcp.connect host must be a string".into()),
                        };
                        let port =
                            match evaluate(
                                &arguments[1],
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
                                        && value <= 65535.0 =>
                                {
                                    value as u32
                                }
                                Value::Number(_) => return Err(
                                    "net.tcp.connect port must be a whole number from 1 to 65535"
                                        .into(),
                                ),
                                _ => return Err("net.tcp.connect port must be a number".into()),
                            };
                        file_actions.push(CompiledAction::TcpConnect {
                            variable: name.clone(),
                            host,
                            port,
                        });
                        Value::NetworkHandle(name.clone())
                    } else if function == "process.start" {
                        if arguments.len() != 1 {
                            return Err("process.start expects exactly one executable path".into());
                        }
                        match evaluate(
                            &arguments[0],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(path) if !path.is_empty() => {
                                file_actions.push(CompiledAction::ProcessStart {
                                    variable: name.clone(),
                                    path,
                                });
                            }
                            Value::String(_) => return Err("process.start executable path cannot be empty".into()),
                            Value::RuntimeString(source) => {
                                file_actions.push(CompiledAction::ProcessStartRuntime {
                                    variable: name.clone(),
                                    source,
                                });
                            }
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
                if let Value::RuntimeString(source) = value {
                    file_actions.push(CompiledAction::LoadRuntimeString {
                        name: name.clone(),
                        source,
                    });
                    value = Value::RuntimeString(RuntimeStringSource::Variable(name.clone()));
                }
                variables.insert(target.clone(), value);
                if *constant {
                    constants.insert(target.clone());
                }
            }
            parser::Statement::Expression(expression) => {
                match expression {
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
                        let host = match evaluate(
                            &arguments[2],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(host) if !host.is_empty() => host,
                            Value::String(_) => {
                                return Err("net.udp.send host cannot be empty".into());
                            }
                            _ => return Err("net.udp.send host must be a string".into()),
                        };
                        let port = match evaluate(&arguments[3], variables, constants, functions, file_actions, in_function, return_value)? {
                        Value::Number(value)
                            if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= 65535.0 => value as u32,
                        Value::Number(_) => return Err("net.udp.send destination port must be a whole number from 1 to 65535".into()),
                        _ => return Err("net.udp.send destination port must be a number".into()),
                    };
                        file_actions.push(CompiledAction::UdpSend {
                            variable,
                            contents,
                            host,
                            port,
                        });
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
                            file_actions.push(CompiledAction::ProcessWait { variable });
                        } else {
                            file_actions.push(CompiledAction::ProcessKill { variable });
                        }
                    }
                    parser::Expression::Call { name, arguments } if name == "env.set" => {
                        if arguments.len() != 2 {
                            return Err("env.set expects exactly two arguments".into());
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
                            Value::String(value) if !value.is_empty() => value,
                            Value::String(_) => {
                                return Err("env.set variable name cannot be empty".into());
                            }
                            _ => return Err("env.set variable name must be a string".into()),
                        };
                        let value = match evaluate(
                            &arguments[1],
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )? {
                            Value::String(value) => value,
                            _ => return Err("env.set value must be a string".into()),
                        };
                        file_actions.push(CompiledAction::EnvironmentSet { name, value });
                    }
                    parser::Expression::Call { name, arguments } if name == "env.remove" => {
                        if arguments.len() != 1 {
                            return Err("env.remove expects exactly one argument".into());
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
                            Value::String(value) if !value.is_empty() => value,
                            Value::String(_) => {
                                return Err("env.remove variable name cannot be empty".into());
                            }
                            _ => return Err("env.remove variable name must be a string".into()),
                        };
                        file_actions.push(CompiledAction::EnvironmentRemove { name });
                    }
                    parser::Expression::Call { name, arguments } if name == "time.sleep" => {
                        if arguments.len() != 1 {
                            return Err("time.sleep expects exactly one argument".into());
                        }
                        let milliseconds = match evaluate(&arguments[0], variables, constants, functions, file_actions, in_function, return_value)? {
                        Value::Number(value)
                            if value.is_finite()
                                && value.fract() == 0.0
                                && value >= 0.0
                                && value <= u32::MAX as f64 => value as u32,
                        Value::Number(_) => return Err("time.sleep duration must be a non-negative whole number within the 32-bit range".into()),
                        _ => return Err("time.sleep duration must be a number".into()),
                    };
                        file_actions.push(CompiledAction::Sleep { milliseconds });
                    }
                    parser::Expression::Call { name, .. } if functions.contains_key(name) => {
                        let _ = evaluate(
                            expression,
                            variables,
                            constants,
                            functions,
                            file_actions,
                            in_function,
                            return_value,
                        )?;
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
                    Value::RuntimeString(source) => {
                        file_actions.push(CompiledAction::PrintRuntimeString { source })
                    }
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
                    Value::String(v) => v,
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
                    Value::String(contents) => file_actions.push(CompiledAction::Write {
                        path,
                        contents,
                        mode: *mode,
                    }),
                    Value::RuntimeString(source) => {
                        file_actions.push(CompiledAction::WriteRuntimeString {
                            path,
                            source,
                            mode: *mode,
                        })
                    }
                    _ => return Err("file.write contents must be a string".into()),
                }
            }
            parser::Statement::FileCreate(path) => {
                let path = match evaluate(
                    path,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(v) => v,
                    _ => return Err("file.create path must be a string".into()),
                };
                file_actions.push(CompiledAction::Create { path });
            }
            parser::Statement::FileDelete(path) => {
                let path = match evaluate(
                    path,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::String(v) => v,
                    _ => return Err("file.delete path must be a string".into()),
                };
                file_actions.push(CompiledAction::Delete { path });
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
                    Value::String(v) => v,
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
                    Value::String(v) => v,
                    _ => return Err("file.rename destination path must be a string".into()),
                };
                file_actions.push(CompiledAction::Rename {
                    source,
                    destination,
                });
            }
            parser::Statement::Break => return Ok(ExecutionFlow::Break),
            parser::Statement::Continue => return Ok(ExecutionFlow::ContinueLoop),
            parser::Statement::While { condition, body } => {
                let mut iterations = 0usize;
                loop {
                    match evaluate(
                        condition,
                        variables,
                        constants,
                        functions,
                        file_actions,
                        in_function,
                        return_value,
                    )? {
                        Value::Boolean(false) => break,
                        Value::Boolean(true) => {}
                        _ => return Err("A while condition must evaluate to true or false".into()),
                    }
                    iterations += 1;
                    if iterations > 1_000_000 {
                        return Err("Compile-time while loop exceeded 1,000,000 iterations".into());
                    }
                    match execute_statements(
                        body,
                        variables,
                        constants,
                        functions,
                        file_actions,
                        in_function,
                        return_value,
                    )? {
                        ExecutionFlow::Continue => {}
                        ExecutionFlow::ContinueLoop => continue,
                        ExecutionFlow::Break => break,
                        flow @ (ExecutionFlow::Exit(_) | ExecutionFlow::FunctionExit) => {
                            return Ok(flow);
                        }
                    }
                }
            }
            parser::Statement::Exit(expression) => {
                if in_function {
                    return Ok(ExecutionFlow::FunctionExit);
                }
                match evaluate(
                    expression,
                    variables,
                    constants,
                    functions,
                    file_actions,
                    in_function,
                    return_value,
                )? {
                    Value::Number(code)
                        if code.fract() == 0.0
                            && code >= i32::MIN as f64
                            && code <= i32::MAX as f64 =>
                    {
                        return Ok(ExecutionFlow::Exit(code as i32));
                    }
                    Value::Number(_) => {
                        return Err(
                            "Exit code must be a whole number within the 32-bit range".into()
                        );
                    }
                    _ => return Err("Exit code must be a number".into()),
                }
            }
            parser::Statement::If {
                condition,
                then_branch,
                else_branch,
            } => match evaluate(
                condition,
                variables,
                constants,
                functions,
                file_actions,
                in_function,
                return_value,
            )? {
                Value::Boolean(true) => {
                    match execute_statements(
                        then_branch,
                        variables,
                        constants,
                        functions,
                        file_actions,
                        in_function,
                        return_value,
                    )? {
                        ExecutionFlow::Continue => {}
                        flow => return Ok(flow),
                    }
                }
                Value::Boolean(false) => {
                    match execute_statements(
                        else_branch,
                        variables,
                        constants,
                        functions,
                        file_actions,
                        in_function,
                        return_value,
                    )? {
                        ExecutionFlow::Continue => {}
                        flow => return Ok(flow),
                    }
                }
                _ => return Err("An if condition must evaluate to true or false".into()),
            },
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
) -> Result<String, String> {
    let mut output = String::new();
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
            Value::RuntimeString(_) => {
                return Err("Runtime strings cannot be interpolated yet".into());
            }
            Value::ProcessHandle(_) => return Err("Process handles cannot be interpolated".into()),
            Value::NetworkHandle(_) => return Err("Network handles cannot be interpolated".into()),
        }
        remaining = &after_open[close + 1..];
    }
    output.push_str(remaining);
    Ok(output)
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
            &format!("ceescript_runtime_{label}_{index}"),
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
    runtime_strings: &HashMap<String, IrValue>,
    network_handles: &HashMap<String, IrValue>,
) -> Result<(IrValue, bool), String> {
    match source {
        RuntimeStringSource::Variable(name) => runtime_strings
            .get(name)
            .copied()
            .map(|address| (address, false))
            .ok_or_else(|| format!("Runtime string '{name}' was used before it was initialized")),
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
                    *runtime_strings.get(name).ok_or_else(|| format!("Runtime string '{name}' was used before it was initialized"))?,
                    false,
                ),
                other => emit_runtime_string_source(
                    other, index + 100000, module, builder, pointer_type, long_type,
                    imports, argc, argv, runtime_strings, network_handles,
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
            let pointer_bytes = if pointer_type == types::I64 { 8 } else { 4 };
            let offset = builder
                .ins()
                .iconst(pointer_type, (*index as i64 + 1) * pointer_bytes);
            let argument_address = builder.ins().iadd(argv, offset);
            let argument =
                builder
                    .ins()
                    .load(pointer_type, MemFlagsData::new(), argument_address, 0);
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
            let path_address =
                declare_runtime_string(module, builder, pointer_type, "read_path", index, path)?;
            let mode_address =
                declare_runtime_string(module, builder, pointer_type, "read_mode", index, "rb")?;
            let fopen_ref = module.declare_func_in_func(imports.fopen, builder.func);
            let open_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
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

fn emit_object(
    program: &parser::Program,
    path: &Path,
    opt_level: &str,
    target: &CompilationTarget,
) -> Result<(), String> {
    let mut flag_builder = settings::builder();
    let position_independent = if target.is_macos { "true" } else { "false" };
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

    let isa_builder = if let Some(triple) = &target.triple {
        let parsed = target_lexicon::Triple::from_str(triple)
            .map_err(|e| format!("Invalid target triple '{triple}': {e}"))?;
        cranelift_codegen::isa::lookup(parsed).map_err(|e| {
            format!("Cranelift cannot generate code for target '{triple}': {e}")
        })?
    } else {
        cranelift_native::builder().map_err(|e| e.to_string())?
    };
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

    let long_type = if target.is_windows {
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

    let mut free_signature = module.make_signature();
    free_signature.params.push(AbiParam::new(pointer_type));
    let free_id = module
        .declare_function("free", Linkage::Import, &free_signature)
        .map_err(|e| e.to_string())?;

    let mut sleep_signature = module.make_signature();
    sleep_signature.params.push(AbiParam::new(types::I32));
    let sleep_id = if target.is_windows {
        Some(module.declare_function("Sleep", Linkage::Import, &sleep_signature).map_err(|e| e.to_string())?)
    } else { None };
    let sleep_seconds_id = if target.is_windows { None } else {
        Some(module.declare_function("sleep", Linkage::Import, &sleep_signature).map_err(|e| e.to_string())?)
    };
    let sleep_microseconds_id = if target.is_windows { None } else {
        Some(module.declare_function("usleep", Linkage::Import, &sleep_signature).map_err(|e| e.to_string())?)
    };

    let mut env_set_signature = module.make_signature();
    env_set_signature.params.push(AbiParam::new(pointer_type));
    env_set_signature.params.push(AbiParam::new(pointer_type));
    if !target.is_windows { env_set_signature.params.push(AbiParam::new(types::I32)); }
    env_set_signature.returns.push(AbiParam::new(types::I32));
    let env_set_id = module.declare_function(
        if target.is_windows { "_putenv_s" } else { "setenv" },
        Linkage::Import, &env_set_signature
    ).map_err(|e| e.to_string())?;

    let mut env_remove_signature = module.make_signature();
    env_remove_signature
        .params
        .push(AbiParam::new(pointer_type));
    if target.is_windows { env_remove_signature.params.push(AbiParam::new(pointer_type)); }
    env_remove_signature.returns.push(AbiParam::new(types::I32));
    let env_remove_id = module.declare_function(
        if target.is_windows { "_putenv_s" } else { "unsetenv" },
        Linkage::Import, &env_remove_signature
    ).map_err(|e| e.to_string())?;

    let mut process_start_signature = module.make_signature();
    process_start_signature
        .params
        .push(AbiParam::new(pointer_type));
    process_start_signature
        .returns
        .push(AbiParam::new(pointer_type));
    let process_start_id = module
        .declare_function(
            "cs_process_start",
            Linkage::Import,
            &process_start_signature,
        )
        .map_err(|e| e.to_string())?;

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

        let mut variables = HashMap::<String, Value>::new();
        let mut constants = HashSet::<String>::new();
        let mut file_actions = Vec::new();
        let functions = collect_functions(&program.statements, &variables)?;
        let mut top_level_return = None;
        let exit_code = match execute_statements(
            &program.statements,
            &mut variables,
            &mut constants,
            &functions,
            &mut file_actions,
            false,
            &mut top_level_return,
        )? {
            ExecutionFlow::Continue => 0,
            ExecutionFlow::Exit(code) => code,
            ExecutionFlow::FunctionExit => {
                return Err("Function control flow escaped its function".into());
            }
            ExecutionFlow::Break => return Err("break can only be used inside a loop".into()),
            ExecutionFlow::ContinueLoop => {
                return Err("continue can only be used inside a loop".into());
            }
        };
        let mut runtime_strings = HashMap::<String, IrValue>::new();
        let mut process_handles = HashMap::<String, IrValue>::new();
        let mut network_handles = HashMap::<String, IrValue>::new();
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
                            *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?,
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
                CompiledAction::LoadRuntimeString { name, source } => {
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
                        &network_handles,
                    )?;
                    runtime_strings.insert(name.clone(), address);
                    None
                }
                CompiledAction::StreamWrite { stream, contents } => {
                    let (address, should_free) = match contents {
                        StringOperand::Static(value) => (
                            declare_string("stream_contents", value, &mut module, &mut builder)?,
                            false,
                        ),
                        StringOperand::Runtime(RuntimeStringSource::Variable(name)) => (
                            *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?,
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
                    let path_address =
                        declare_string("runtime_write_path", path, &mut module, &mut builder)?;
                    let mode_text = match mode {
                        parser::WriteMode::Overwrite => "w",
                        parser::WriteMode::Append => "a",
                    };
                    let mode_address =
                        declare_string("runtime_write_mode", mode_text, &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let open_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    let handle = builder.inst_results(open_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let open_failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    emit_return_if(&mut builder, open_failed);
                    let (contents_address, should_free) =
                        if let RuntimeStringSource::Variable(name) = source {
                            (
                                *runtime_strings.get(name).ok_or_else(|| {
                                    format!(
                                        "Runtime string '{name}' was used before it was initialized"
                                    )
                                })?,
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
                    if target.is_windows {
                        let duration = builder.ins().iconst(types::I32, *milliseconds as i64);
                        let sleep_ref = module.declare_func_in_func(sleep_id.unwrap(), builder.func);
                        builder.ins().call(sleep_ref, &[duration]);
                    } else {
                        let seconds = *milliseconds / 1000;
                        let microseconds = (*milliseconds % 1000) * 1000;
                        if seconds > 0 {
                            let duration = builder.ins().iconst(types::I32, seconds as i64);
                            let sleep_ref = module.declare_func_in_func(sleep_seconds_id.unwrap(), builder.func);
                            builder.ins().call(sleep_ref, &[duration]);
                        }
                        if microseconds > 0 {
                            let duration = builder.ins().iconst(types::I32, microseconds as i64);
                            let sleep_ref = module.declare_func_in_func(sleep_microseconds_id.unwrap(), builder.func);
                            builder.ins().call(sleep_ref, &[duration]);
                        }
                    }
                    None
                }
                CompiledAction::EnvironmentSet { name, value } => {
                    let name_address =
                        declare_string("environment_name", name, &mut module, &mut builder)?;
                    let value_address =
                        declare_string("environment_value", value, &mut module, &mut builder)?;
                    let env_ref = module.declare_func_in_func(env_set_id, builder.func);
                    if target.is_windows {
                        Some(builder.ins().call(env_ref, &[name_address, value_address]))
                    } else {
                        let overwrite = builder.ins().iconst(types::I32, 1);
                        Some(builder.ins().call(env_ref, &[name_address, value_address, overwrite]))
                    }
                }
                CompiledAction::EnvironmentRemove { name } => {
                    let name_address =
                        declare_string("environment_name", name, &mut module, &mut builder)?;
                    let env_ref = module.declare_func_in_func(env_remove_id, builder.func);
                    if target.is_windows {
                        let empty = declare_string("environment_empty", "", &mut module, &mut builder)?;
                        Some(builder.ins().call(env_ref, &[name_address, empty]))
                    } else {
                        Some(builder.ins().call(env_ref, &[name_address]))
                    }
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
                            *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?,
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
                            *runtime_strings.get(name).ok_or_else(|| {
                                format!(
                                    "Runtime string '{name}' was used before it was initialized"
                                )
                            })?,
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
                CompiledAction::ProcessStart { variable, path } => {
                    let path_address =
                        declare_string("process_path", path, &mut module, &mut builder)?;
                    let start_ref = module.declare_func_in_func(process_start_id, builder.func);
                    let start_call = builder.ins().call(start_ref, &[path_address]);
                    let handle = builder.inst_results(start_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    process_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::ProcessStartRuntime { variable, source } => {
                    let imports = RuntimeImports {
                        fopen: fopen_id, fclose: fclose_id, getenv: getenv_id, fseek: fseek_id,
                        ftell: ftell_id, calloc: calloc_id, fread: fread_id, strlen: strlen_id,
                        memcpy: memcpy_id, stdin_read: stdin_read_id, tcp_receive: tcp_receive_id,
                        udp_receive: udp_receive_id, secure_random: secure_random_id,
                    };
                    let (path_address, should_free) = emit_runtime_string_source(
                        source, index, &mut module, &mut builder, pointer_type, long_type,
                        &imports, argc, argv, &runtime_strings, &network_handles,
                    )?;
                    let start_ref = module.declare_func_in_func(process_start_id, builder.func);
                    let start_call = builder.ins().call(start_ref, &[path_address]);
                    if should_free {
                        let free_ref = module.declare_func_in_func(free_id, builder.func);
                        builder.ins().call(free_ref, &[path_address]);
                    }
                    let handle = builder.inst_results(start_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, handle, -1);
                    emit_return_if(&mut builder, failed);
                    process_handles.insert(variable.clone(), handle);
                    None
                }
                CompiledAction::ProcessWait { variable } => {
                    let handle = *process_handles.get(variable).ok_or_else(|| {
                        format!("Process handle '{variable}' was used before it was started")
                    })?;
                    let wait_ref = module.declare_func_in_func(process_wait_id, builder.func);
                    let wait_call = builder.ins().call(wait_ref, &[handle]);
                    let wait_result = builder.inst_results(wait_call)[0];
                    let failed = builder.ins().icmp_imm_s(IntCC::Equal, wait_result, -1);
                    emit_return_if(&mut builder, failed);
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

        let result = builder.ins().iconst(types::I32, exit_code as i64);
        builder.ins().return_(&[result]);
        builder.finalize(frontend_config);
    }

    let mut context = module.make_context();
    context.func = function;
    module
        .define_function(main_id, &mut context)
        .map_err(|e| e.to_string())?;
    module.clear_context(&mut context);
    let product = module.finish();
    fs::write(path, product.emit().map_err(|e| e.to_string())?)
        .map_err(|e| format!("Could not write object file: {e}"))?;
    Ok(())
}

fn compile_runtime_support(
    object: &Path,
    target: &CompilationTarget,
    compiler: &str,
    sysroot: Option<&Path>,
) -> Result<(PathBuf, PathBuf), String> {
    let source_path = object.with_extension("ceescript-runtime.c");
    let runtime_object = object.with_extension("ceescript-runtime.o");
    fs::write(&source_path, include_str!("runtime.c"))
        .map_err(|e| format!("Could not write native runtime support source: {e}"))?;
    let mut command = Command::new(compiler);
    if let Some(triple) = &target.triple {
        command.arg(format!("--target={triple}"));
    }
    if let Some(sysroot) = sysroot {
        command.arg(format!("--sysroot={}", sysroot.display()));
    }
    let result = command
        .arg("-c")
        .arg(&source_path)
        .arg("-o")
        .arg(&runtime_object)
        .output()
        .map_err(|e| format!("Could not start runtime support compiler '{compiler}': {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "Could not compile Ceescript runtime support:\n{}",
            String::from_utf8_lossy(&result.stderr)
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
    linker: &str,
    sysroot: Option<&Path>,
) -> Result<(), String> {
    let mut command = Command::new(linker);
    if let Some(triple) = &target.triple {
        command.arg(format!("--target={triple}"));
    }
    if let Some(sysroot) = sysroot {
        command.arg(format!("--sysroot={}", sysroot.display()));
    }
    command.arg(object);
    if let Some(resource) = resource {
        command.arg(resource);
    }
    if let Some(runtime) = runtime {
        command.arg(runtime);
    }
    if target.is_windows {
        command.args(["-lws2_32", "-lbcrypt", "-lbthprops"]);
    }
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

struct CompilationTarget {
    triple: Option<String>,
    is_windows: bool,
    is_macos: bool,
    is_linux: bool,
    is_cross_target: bool,
}

impl CompilationTarget {
    fn new(requested: Option<String>) -> Result<Self, String> {
        let host_os = std::env::consts::OS;
        let Some(triple) = requested else {
            return Ok(Self {
                triple: None,
                is_windows: host_os == "windows",
                is_macos: host_os == "macos",
                is_linux: host_os == "linux",
                is_cross_target: false,
            });
        };

        let parsed = target_lexicon::Triple::from_str(&triple)
            .map_err(|e| format!("Invalid target triple '{triple}': {e}"))?;
        let target_os = parsed.operating_system.to_string();
        let normalized_target_os = if target_os == "darwin" { "macos" } else { &target_os };
        let is_cross_target = normalized_target_os != host_os
            || parsed.architecture.to_string() != std::env::consts::ARCH;
        Ok(Self {
            triple: Some(triple),
            is_windows: target_os == "windows",
            is_macos: target_os == "darwin" || target_os == "macos",
            is_linux: target_os == "linux",
            is_cross_target,
        })
    }
}

fn usage() -> String {
    concat!(
        "Ceescript compiler (csc)\n",
        "Usage: csc <source.ces> [options]\n",
        "Options:\n",
        "  -o, --output <path>          Set executable output path\n",
        "  --opt-level <0|1|2|3>        Set optimization level (default: 2)\n",
        "  --target <triple>            Compile for a target triple\n",
        "  --clang <path>               Select Clang executable (default: CC or clang)\n",
        "  --sysroot <path>             Set target system root\n",
        "  --app-name <name>            Set application name\n",
        "  --app-version <version>      Set application version metadata\n",
        "  --app-description <text>     Set application description metadata\n",
        "  --app-author <name>          Set application author metadata\n",
        "  --icon <path>                Set application icon\n",
        "  -h, --help                   Show this help\n",
        "Linux creates a .desktop entry; Windows embeds .ico and version resources; macOS creates a .app bundle with an .icns icon.\n",
        "Build the compiler for this host OS with: cargo build --release\n"
    )
    .to_owned()
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn cranelift_has_common_native_target_backends_enabled() {
        for triple in [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "riscv64gc-unknown-linux-gnu",
            "s390x-unknown-linux-gnu",
        ] {
            let parsed = target_lexicon::Triple::from_str(triple)
                .unwrap_or_else(|error| panic!("invalid test target '{triple}': {error}"));
            assert!(
                cranelift_codegen::isa::lookup(parsed).is_ok(),
                "Cranelift target backend is unavailable for {triple}"
            );
        }
    }

    #[test]
    fn writes_linux_and_macos_metadata_for_non_host_targets() {
        let directory = std::env::temp_dir().join(format!(
            "ceescript-metadata-targets-{}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("temporary metadata directory should be created");

        let linux_output = directory.join("linux-app");
        fs::write(&linux_output, b"").expect("temporary executable should be created");
        write_linux_application_metadata(&linux_output, &AppMetadata::default(), true)
            .expect("Linux metadata should be generated for a cross target");
        let desktop = fs::read_to_string(linux_output.with_extension("desktop"))
            .expect("Linux desktop entry should exist");
        assert!(desktop.contains("Exec=linux-app\\n"));

        let macos_bundle = directory.join("macos-app.app");
        fs::create_dir_all(&macos_bundle).expect("macOS bundle directory should be created");
        write_macos_application_metadata(&macos_bundle, &AppMetadata::default())
            .expect("macOS metadata should be generated for a cross target");
        assert!(macos_bundle.join("Contents/Info.plist").is_file());
        assert!(macos_bundle.join("Contents/PkgInfo").is_file());

        fs::remove_dir_all(directory).expect("temporary metadata files should be removable");
    }

    #[test]
    fn emits_objects_using_the_selected_target_abi() {
        let program = parser::parse("").expect("empty program should parse");
        for (index, triple) in [
            "x86_64-unknown-linux-gnu",
            "x86_64-pc-windows-gnu",
            "aarch64-apple-darwin",
        ].iter().enumerate() {
            let target = CompilationTarget::new(Some((*triple).to_owned())).unwrap();
            let path = std::env::temp_dir().join(format!(
                "ceescript-cross-target-{}-{index}.o",
                std::process::id()
            ));
            emit_object(&program, &path, "0", &target)
                .unwrap_or_else(|error| panic!("could not emit {triple} object: {error}"));
            assert!(path.is_file(), "object file for {triple} was not created");
            fs::remove_file(path).expect("temporary object should be removable");
        }
    }

    #[test]
    fn target_selection_recognizes_operating_systems() {
        let windows = CompilationTarget::new(Some("x86_64-pc-windows-gnu".into())).unwrap();
        assert!(windows.is_windows);
        assert!(!windows.is_macos);

        let macos = CompilationTarget::new(Some("aarch64-apple-darwin".into())).unwrap();
        assert!(macos.is_macos);
        assert!(!macos.is_windows);

        let linux = CompilationTarget::new(Some("x86_64-unknown-linux-gnu".into())).unwrap();
        assert!(!linux.is_windows);
        assert!(!linux.is_macos);
    }
}
