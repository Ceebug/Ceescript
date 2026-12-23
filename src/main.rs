mod parser;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use cranelift_codegen::{
    ir::{AbiParam, InstBuilder, UserFuncName, types},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{Linkage, Module, default_libcall_names};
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

    let output_path = output.unwrap_or_else(|| {
        let mut path = source_path.with_extension("");
        path.set_extension(if cfg!(windows) { "exe" } else { "out" });
        path
    });

    let object_path = output_path.with_extension(if cfg!(windows) { "obj" } else { "o" });
    emit_object(&program, &object_path, &opt_level)?;
    link_object(&object_path, &output_path)?;
    let _ = fs::remove_file(&object_path);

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

#[cfg(not(target_os = "linux"))]
fn write_application_metadata(_output: &Path, _metadata: &AppMetadata) -> Result<(), String> {
    Err("Application metadata and icon output are currently supported on Linux only; native Windows and macOS resource support is coming later.".into())
}

#[cfg(target_os = "linux")]
fn desktop_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "")
        .replace('`', "\\`")
        .replace('$', "\\$")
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
            
[... 10496 bytes omitted ...]
he compiler for this host OS with: cargo build --release\n"
    )
    .to_owned()
}
