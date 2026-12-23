mod parser;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use cranelift_codegen::{
    ir::{condcodes::IntCC, types, AbiParam, InstBuilder, UserFuncName},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{default_libcall_names, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

fn main() {
    if let Err(error) = run() {
        eprintln!("CeeScript compiler error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1).peekable();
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
            "--target" => {
                let target = args
                    .next()
                    .ok_or("Expected a target triple after --target")?;
                return Err(format!(
                    "Cross-target compilation for '{target}' is not implemented yet; this build targets the host platform."
                ));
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
    let source = fs::read_to_string(&source_path)
        .map_err(|e| format!("Could not read '{}': {e}", source_path.display()))?;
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
            .unwrap_or("CeeScriptApp");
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
    emit_object(&program, &object_path, &opt_level)?;

    #[cfg(target_os = "windows")]
    let resource_path = if metadata.has_values() {
        Some(compile_windows_resources(&executable_path, &metadata)?)
    } else {
        None
    };
    #[cfg(not(target_os = "windows"))]
    let resource_path: Option<PathBuf> = None;

    link_object(&object_path, &executable_path, resource_path.as_deref())?;
    let _ = fs::remove_file(&object_path);
    if let Some(resource) = resource_path {
        let _ = fs::remove_file(resource);
    }

    if metadata.has_values() {
        write_application_metadata(&output_path, &metadata)?;
    }

    println!(
        "Compiled {} -> {}",
        source_path.display(),
        output_path.display()
    );
    Ok(())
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
            .unwrap_or("CeeScript application")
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
    let resource_object = output.with_extension("ceescript-resource.o");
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
        let app_name = metadata.name.as_deref().unwrap_or("CeeScript application");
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

    let (tool, args, output_file) = if command_exists("windres") {
        (
            "windres",
            vec![
                rc_path.as_os_str().to_owned(),
                "-O".into(),
                "coff".into(),
                "-o".into(),
                resource_object.as_os_str().to_owned(),
            ],
            resource_object.clone(),
        )
    } else if command_exists("llvm-rc") {
        (
            "llvm-rc",
            vec![
                "/fo".into(),
                resource_path.as_os_str().to_owned(),
                rc_path.as_os_str().to_owned(),
            ],
            resource_path.clone(),
        )
    } else if command_exists("rc.exe") {
        (
            "rc.exe",
            vec![
                format!("/fo{}", resource_path.display()).into(),
                rc_path.as_os_str().to_owned(),
            ],
            resource_path.clone(),
        )
    } else {
        return Err(
            "Windows metadata needs a resource compiler (windres, llvm-rc, or rc.exe) on PATH"
                .into(),
        );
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
        .unwrap_or("CeeScriptApp");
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
        plist.push_str(&format!(" <key>CFBundleShortVersionString</key><string>{numeric_version}</string>\n <key>CFBundleVersion</key><string>{numeric_version}</string>\n <key>CeeScriptApplicationVersion</key><string>{}</string>\n", plist_escape(version)));
    }
    if let Some(description) = &metadata.description {
        plist.push_str(&format!(
            " <key>CFBundleGetInfoString</key><string>{}</string>\n",
            plist_escape(description)
        ));
    }
    if let Some(author) = &metadata.author {
        plist.push_str(&format!(
            " <key>CeeScriptApplicationAuthor</key><string>{}</string>\n",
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
        "com.ceescript.application".to_owned()
    } else if slug.as_bytes()[0].is_ascii_alphabetic() {
        format!("com.ceescript.{slug}")
    } else {
        format!("com.ceescript.app-{slug}")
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
enum Value {
    Number(f64),
    Boolean(bool),
    String(String),
}

enum CompiledFileAction {
    Write { path: String, contents: String, mode: parser::WriteMode },
    Create { path: String },
    Delete { path: String },
    Rename { source: String, destination: String },
}

fn evaluate(
    expression: &parser::Expression,
    variables: &HashMap<String, Value>,
) -> Result<Value, String> {
    use parser::{BinaryOp, Expression};
    match expression {
        Expression::Number(value) => Ok(Value::Number(*value)),
        Expression::Boolean(value) => Ok(Value::Boolean(*value)),
        Expression::String(value) => Ok(Value::String(interpolate(value, variables)?)),
        Expression::Variable(name) => variables
            .get(name)
            .cloned()
            .ok_or_else(|| format!("Undefined variable '{name}'")),
        Expression::FileRead(path) => {
            let path = match evaluate(path, variables)? {
                Value::String(path) => path,
                _ => return Err("file.read path must be a string".into()),
            };
            let bytes = fs::read(&path).map_err(|error| format!("file.read could not read '{path}': {error}"))?;
            match String::from_utf8(bytes.clone()) {
                Ok(contents) => Ok(Value::String(contents)),
                Err(_) => Ok(Value::String(bytes.iter().map(u8::to_string).collect::<Vec<_>>().join(", "))),
            }
        }
        Expression::UnaryMinus(value) => match evaluate(value, variables)? {
            Value::Number(value) => Ok(Value::Number(-value)),
            _ => Err("Unary minus requires a number".into()),
        },
        Expression::Binary { left, op, right } => {
            let left = evaluate(left, variables)?;
            let right = evaluate(right, variables)?;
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

fn execute_statements(
    statements: &[parser::Statement],
    variables: &mut HashMap<String, Value>,
    constants: &mut HashSet<String>,
    output: &mut Vec<String>,
    file_actions: &mut Vec<CompiledFileAction>,
) -> Result<Option<i32>, String> {
    for statement in statements {
        match statement {
            parser::Statement::Assign {
                name,
                value,
                constant,
            } => {
                if constants.contains(name) {
                    return Err(format!("Cannot reassign constant '{name}'"));
                }
                let value = evaluate(value, variables)?;
                variables.insert(name.clone(), value);
                if *constant {
                    constants.insert(name.clone());
                }
            }
            parser::Statement::Print(expression) => {
                let value = evaluate(expression, variables)?;
                output.push(match value {
                    Value::String(value) => value,
                    Value::Number(value) => value.to_string(),
                    Value::Boolean(value) => value.to_string(),
                });
            }
            parser::Statement::FileWrite { path, contents, mode } => {
                let path = match evaluate(path, variables)? { Value::String(v) => v, _ => return Err("file.write path must be a string".into()) };
                let contents = match evaluate(contents, variables)? { Value::String(v) => v, _ => return Err("file.write contents must be a string".into()) };
                file_actions.push(CompiledFileAction::Write { path, contents, mode: *mode });
            }
            parser::Statement::FileCreate(path) => {
                let path = match evaluate(path, variables)? { Value::String(v) => v, _ => return Err("file.create path must be a string".into()) };
                file_actions.push(CompiledFileAction::Create { path });
            }
            parser::Statement::FileDelete(path) => {
                let path = match evaluate(path, variables)? { Value::String(v) => v, _ => return Err("file.delete path must be a string".into()) };
                file_actions.push(CompiledFileAction::Delete { path });
            }
            parser::Statement::FileRename { source, destination } => {
                let source = match evaluate(source, variables)? { Value::String(v) => v, _ => return Err("file.rename source path must be a string".into()) };
                let destination = match evaluate(destination, variables)? { Value::String(v) => v, _ => return Err("file.rename destination path must be a string".into()) };
                file_actions.push(CompiledFileAction::Rename { source, destination });
            }
            parser::Statement::Exit(expression) => match evaluate(expression, variables)? {
                Value::Number(code)
                    if code.fract() == 0.0
                        && code >= i32::MIN as f64
                        && code <= i32::MAX as f64 =>
                {
                    return Ok(Some(code as i32));
                }
                Value::Number(_) => {
                    return Err("Exit code must be a whole number within the 32-bit range".into());
                }
                _ => return Err("Exit code must be a number".into()),
            },
            parser::Statement::If {
                condition,
                then_branch,
                else_branch,
            } => match evaluate(condition, variables)? {
                Value::Boolean(true) => {
                    if let Some(code) =
                        execute_statements(then_branch, variables, constants, output, file_actions)?
                    {
                        return Ok(Some(code));
                    }
                }
                Value::Boolean(false) => {
                    if let Some(code) =
                        execute_statements(else_branch, variables, constants, output, file_actions)?
                    {
                        return Ok(Some(code));
                    }
                }
                _ => return Err("An if condition must evaluate to true or false".into()),
            },
        }
    }
    Ok(None)
}

fn interpolate(text: &str, variables: &HashMap<String, Value>) -> Result<String, String> {
    let mut output = String::new();
    let mut remaining = text;
    while let Some(open) = remaining.find('(') {
        output.push_str(&remaining[..open]);
        let after_open = &remaining[open + 1..];
        let close = after_open
            .find(')')
            .ok_or("Unclosed string interpolation")?;
        let expression = after_open[..close].trim().to_ascii_lowercase();
        let value = if let Some(value) = variables.get(&expression) {
            value.clone()
        } else if let Ok(number) = expression.parse::<f64>() {
            Value::Number(number)
        } else {
            return Err(format!(
                "Unknown string interpolation expression '{expression}'"
            ));
        };
        match value {
            Value::Number(value) => output.push_str(&value.to_string()),
            Value::Boolean(value) => output.push_str(&value.to_string()),
            Value::String(value) => output.push_str(&value),
        }
        remaining = &after_open[close + 1..];
    }
    output.push_str(remaining);
    Ok(output)
}

fn emit_object(program: &parser::Program, path: &Path, opt_level: &str) -> Result<(), String> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("is_pic", "false")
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

    let mut puts_signature = module.make_signature();
    puts_signature.params.push(AbiParam::new(pointer_type));
    puts_signature.returns.push(AbiParam::new(types::I32));
    let puts_id = module
        .declare_function("puts", Linkage::Import, &puts_signature)
        .map_err(|e| e.to_string())?;

    let mut fopen_signature = module.make_signature();
    fopen_signature.params.push(AbiParam::new(pointer_type));
    fopen_signature.params.push(AbiParam::new(pointer_type));
    fopen_signature.returns.push(AbiParam::new(pointer_type));
    let fopen_id = module.declare_function("fopen", Linkage::Import, &fopen_signature).map_err(|e| e.to_string())?;

    let mut fputs_signature = module.make_signature();
    fputs_signature.params.push(AbiParam::new(pointer_type));
    fputs_signature.params.push(AbiParam::new(pointer_type));
    fputs_signature.returns.push(AbiParam::new(types::I32));
    let fputs_id = module.declare_function("fputs", Linkage::Import, &fputs_signature).map_err(|e| e.to_string())?;

    let mut remove_signature = module.make_signature();
    remove_signature.params.push(AbiParam::new(pointer_type));
    remove_signature.returns.push(AbiParam::new(types::I32));
    let remove_id = module.declare_function("remove", Linkage::Import, &remove_signature).map_err(|e| e.to_string())?;

    let mut rename_signature = module.make_signature();
    rename_signature.params.push(AbiParam::new(pointer_type));
    rename_signature.params.push(AbiParam::new(pointer_type));
    rename_signature.returns.push(AbiParam::new(types::I32));
    let rename_id = module.declare_function("rename", Linkage::Import, &rename_signature).map_err(|e| e.to_string())?;

    let mut fclose_signature = module.make_signature();
    fclose_signature.params.push(AbiParam::new(pointer_type));
    fclose_signature.returns.push(AbiParam::new(types::I32));
    let fclose_id = module.declare_function("fclose", Linkage::Import, &fclose_signature).map_err(|e| e.to_string())?;

    let mut main_signature = module.make_signature();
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
        builder.switch_to_block(entry);
        builder.seal_block(entry);

        let mut variables = HashMap::<String, Value>::new();
        let mut constants = HashSet::<String>::new();
        let mut output = Vec::new();
        let mut file_actions = Vec::new();
        let exit_code = execute_statements(
            &program.statements,
            &mut variables,
            &mut constants,
            &mut output,
            &mut file_actions,
        )?
        .unwrap_or(0);
        for (print_index, text) in output.iter().enumerate() {
            let data_id = module
                .declare_data(
                    &format!("ceescript_string_{print_index}"),
                    Linkage::Local,
                    false,
                    false,
                )
                .map_err(|e| e.to_string())?;
            let mut data = cranelift_module::DataDescription::new();
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            data.define(bytes.into_boxed_slice());
            module
                .define_data(data_id, &data)
                .map_err(|e| e.to_string())?;
            let global = module.declare_data_in_func(data_id, builder.func);
            let address = builder.ins().symbol_value(pointer_type, global);
            let function_ref = module.declare_func_in_func(puts_id, builder.func);
            builder.ins().call(function_ref, &[address]);
        }

        for (index, action) in file_actions.iter().enumerate() {
            let declare_string = |label: &str, value: &str, module: &mut ObjectModule, builder: &mut FunctionBuilder| -> Result<cranelift_codegen::ir::Value, String> {
                let data_id = module.declare_data(&format!("ceescript_file_{label}_{index}"), Linkage::Local, false, false).map_err(|e| e.to_string())?;
                let mut data = cranelift_module::DataDescription::new();
                let mut bytes = value.as_bytes().to_vec();
                bytes.push(0);
                data.define(bytes.into_boxed_slice());
                module.define_data(data_id, &data).map_err(|e| e.to_string())?;
                let global = module.declare_data_in_func(data_id, builder.func);
                Ok(builder.ins().symbol_value(pointer_type, global))
            };
            let call_result = match action {
                CompiledFileAction::Write { path, contents, mode } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
                    let mode_text = match mode { parser::WriteMode::Overwrite => "w", parser::WriteMode::Append => "a" };
                    let mode_address = declare_string("mode", mode_text, &mut module, &mut builder)?;
                    let fopen_ref = module.declare_func_in_func(fopen_id, builder.func);
                    let handle_call = builder.ins().call(fopen_ref, &[path_address, mode_address]);
                    let handle = builder.inst_results(handle_call)[0];
                    let null_pointer = builder.ins().iconst(pointer_type, 0);
                    let failed = builder.ins().icmp(IntCC::Equal, handle, null_pointer);
                    let failed_block = builder.create_block();
                    let write_block = builder.create_block();
                    builder.ins().brif(failed, failed_block, &[], write_block, &[]);
                    builder.switch_to_block(failed_block);
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().return_(&[code]);
                    builder.seal_block(failed_block);
                    builder.switch_to_block(write_block);
                    builder.seal_block(write_block);
                    let content_address = declare_string("contents", contents, &mut module, &mut builder)?;
                    let fputs_ref = module.declare_func_in_func(fputs_id, builder.func);
                    builder.ins().call(fputs_ref, &[content_address, handle]);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    builder.ins().call(fclose_ref, &[handle]);
                    None
                }
                CompiledFileAction::Create { path } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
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
                    let code = builder.ins().iconst(types::I32, 1);
                    builder.ins().return_(&[code]);
                    builder.seal_block(failed_block);
                    builder.switch_to_block(success_block);
                    builder.seal_block(success_block);
                    let fclose_ref = module.declare_func_in_func(fclose_id, builder.func);
                    builder.ins().call(fclose_ref, &[handle]);
                    None
                }
                CompiledFileAction::Delete { path } => {
                    let path_address = declare_string("path", path, &mut module, &mut builder)?;
                    let remove_ref = module.declare_func_in_func(remove_id, builder.func);
                    Some(builder.ins().call(remove_ref, &[path_address]))
                }
                CompiledFileAction::Rename { source, destination } => {
                    let source_address = declare_string("source", source, &mut module, &mut builder)?;
                    let destination_address = declare_string("destination", destination, &mut module, &mut builder)?;
                    let rename_ref = module.declare_func_in_func(rename_id, builder.func);
                    Some(builder.ins().call(rename_ref, &[source_address, destination_address]))
                }
            };
            if let Some(call) = call_result {
                let result = builder.inst_results(call)[0];
                let failed = builder.ins().icmp_imm_s(IntCC::NotEqual, result, 0);
                let failed_block = builder.create_block();
                let success_block = builder.create_block();
                builder.ins().brif(failed, failed_block, &[], success_block, &[]);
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

fn link_object(object: &Path, output: &Path, resource: Option<&Path>) -> Result<(), String> {
    let linker = if cfg!(windows) { "clang" } else { "cc" };
    let mut command = Command::new(linker);
    command.arg(object);
    if let Some(resource) = resource {
        command.arg(resource);
    }
    let result = command
        .arg("-o")
        .arg(output)
        .output()
        .map_err(|e| format!("Could not start linker '{linker}': {e}. Install a native C toolchain and ensure it is on PATH."))?;
    if !result.status.success() {
        return Err(format!(
            "Native linker failed:\n{}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    Ok(())
}

fn usage() -> String {
    concat!(
        "CeeScript compiler (csc)\n",
        "Usage: csc <source.cs> [options]\n",
        "Options:\n",
        "  -o, --output <path>          Set executable output path\n",
        "  --opt-level <0|1|2|3>        Set optimization level (default: 2)\n",
        "  --target <triple>            Select a target (host-only in this version)\n",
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
