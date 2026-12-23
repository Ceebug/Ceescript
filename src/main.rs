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
    let mut args = env::args().skip(1);
    let input = args.next().ok_or_else(usage)?;
    let mut output = None::<PathBuf>;
    let mut opt_level = "2".to_owned();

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
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            other => return Err(format!("Unknown option: {other}\n{}", usage())),
        }
    }

    let source_path = Path::new(&input);
    let source = fs::read_to_string(source_path)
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

    println!(
        "Compiled {} -> {}",
        source_path.display(),
        output_path.display()
    );
    Ok(())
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
                        execute_statements(then_branch, variables, constants, output)?
                    {
                        return Ok(Some(code));
                    }
                }
                Value::Boolean(false) => {
                    if let Some(code) =
                        execute_statements(else_branch, variables, constants, output)?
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
        let exit_code = execute_statements(
            &program.statements,
            &mut variables,
            &mut constants,
            &mut output,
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

fn link_object(object: &Path, output: &Path) -> Result<(), String> {
    let linker = if cfg!(windows) { "clang" } else { "cc" };
    let result = Command::new(linker)
        .arg(object)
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
    "CeeScript compiler (csc)\n\
     Usage: csc <source.cs> [-o <output>] [--opt-level 0|1|2|3]\n\
     Options:\n\
       -o, --output <path>  Set executable output path\n\
       --opt-level <level> Set optimization level (default: 2)\n\
       --target <triple>   Select a target (host-only in this version)\n\
       -h, --help          Show this help"
        .into()
}
