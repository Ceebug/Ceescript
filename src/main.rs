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
    let spinner = CompilationSpinner::start();
    emit_object(&program, &object_path, &opt_level)?;
    let (runtime_source_path, runtime_object_path) = compile_runtime_support(&object_path)?;

    #[cfg(target_os = "windows")]
    let resource_path = if metadata.has_values() {
        Some(compile_windows_resources(&executable_path, &metadata)?)
    } else {
        None
    };
    #[cfg(not(target_os = "windows"))]
    let resource_path: Option<PathBuf> = None;

    link_object(
        &object_path,
        &executable_path,
        resource_path.as_deref(),
        Some(&runtime_object_path),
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
           