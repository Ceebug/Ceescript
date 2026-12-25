//! Runtime-first lowering.
//!
//! This module converts the parser AST into an explicit control-flow program.
//! Lowering is structural only: it never evaluates an expression, calls a
//! user function, reads a program variable, or performs program I/O.

use crate::parser::{self, BinaryOp, Expression, Statement, WriteMode};

#[derive(Debug, Clone)]
pub struct RuntimeProgram {
    pub code: Vec<Instruction>,
    pub functions: Vec<RuntimeFunction>,
    pub aliases: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct RuntimeFunction {
    pub name: String,
    pub parameters: Vec<String>,
    pub private: bool,
    pub code: Vec<Instruction>,
}

#[derive(Debug, Clone)]
pub enum Instruction {
    PushNumber(f64),
    PushBoolean(bool),
    PushNull,
    PushString(String),
    Load(String),
    MakeArray(usize),
    Index,
    FileRead,
    Call { name: String, arguments: usize },
    MethodCall { name: String, arguments: usize },
    Property(String),
    Negate,
    Binary(BinaryOp),
    Print,
    Pop,
    FileWrite(WriteMode),
    FileCreate,
    FileDelete,
    FileRename,
    Store { name: String, constant: bool },
    StorePrivate(String),
    Exit,
    ExitApp,
    Return,
    Increment { name: String, amount: f64 },
    CompoundAssign { name: String, op: BinaryOp },
    Jump(usize),
    JumpIfFalse(usize),
}

#[derive(Default)]
struct LoopPatches {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    continue_target: usize,
}


/// Serialize the lowered program as static C data for the standalone native VM.
/// No source expression is evaluated while producing this representation.
pub fn emit_c_tables(program: &RuntimeProgram) -> Result<String, String> {
    fn c_string(value: &str) -> String {
        let mut output = String::from("\"");
        for byte in value.as_bytes() {
            match *byte {
                b'\\' => output.push_str("\\\\"),
                b'"' => output.push_str("\\\""),
                b'\n' => output.push_str("\\n"),
                b'\r' => output.push_str("\\r"),
                b'\t' => output.push_str("\\t"),
                0x20..=0x7e => output.push(*byte as char),
                byte => output.push_str(&format!("\\{byte:03o}")),
            }
        }
        output.push('"');
        output
    }

    fn opcode(instruction: &Instruction) -> (&'static str, String, String, String) {
        use Instruction::*;
        match instruction {
            PushNumber(value) => ("CS_VM_PUSH_NUMBER", format!("{value:.17e}"), "NULL".into(), "0".into()),
            PushBoolean(value) => ("CS_VM_PUSH_BOOLEAN", "0.0".into(), "NULL".into(), if *value { "1" } else { "0" }.into()),
            PushNull => ("CS_VM_PUSH_NULL", "0.0".into(), "NULL".into(), "0".into()),
            PushString(value) => ("CS_VM_PUSH_STRING", "0.0".into(), c_string(value), "0".into()),
            Load(name) => ("CS_VM_LOAD", "0.0".into(), c_string(name), "0".into()),
            MakeArray(count) => ("CS_VM_MAKE_ARRAY", "0.0".into(), "NULL".into(), count.to_string()),
            Index => ("CS_VM_INDEX", "0.0".into(), "NULL".into(), "0".into()),
            FileRead => ("CS_VM_FILE_READ", "0.0".into(), "NULL".into(), "0".into()),
            Call { name, arguments } => ("CS_VM_CALL", "0.0".into(), c_string(name), arguments.to_string()),
            MethodCall { name, arguments } => ("CS_VM_METHOD_CALL", "0.0".into(), c_string(name), arguments.to_string()),
            Property(name) => ("CS_VM_PROPERTY", "0.0".into(), c_string(name), "0".into()),
            Negate => ("CS_VM_NEGATE", "0.0".into(), "NULL".into(), "0".into()),
            Binary(operator) => ("CS_VM_BINARY", "0.0".into(), "NULL".into(), format!("{}", *operator as u8)),
            Print => ("CS_VM_PRINT", "0.0".into(), "NULL".into(), "0".into()),
            Pop => ("CS_VM_POP", "0.0".into(), "NULL".into(), "0".into()),
            FileWrite(mode) => ("CS_VM_FILE_WRITE", "0.0".into(), "NULL".into(), if *mode == WriteMode::Append { "1" } else { "0" }.into()),
            FileCreate => ("CS_VM_FILE_CREATE", "0.0".into(), "NULL".into(), "0".into()),
            FileDelete => ("CS_VM_FILE_DELETE", "0.0".into(), "NULL".into(), "0".into()),
            FileRename => ("CS_VM_FILE_RENAME", "0.0".into(), "NULL".into(), "0".into()),
            Store { name, constant } => ("CS_VM_STORE", "0.0".into(), c_string(name), if *constant { "1" } else { "0" }.into()),
            StorePrivate(name) => ("CS_VM_STORE_PRIVATE", "0.0".into(), c_string(name), "0".into()),
            Exit => ("CS_VM_EXIT", "0.0".into(), "NULL".into(), "0".into()),
            ExitApp => ("CS_VM_EXIT_APP", "0.0".into(), "NULL".into(), "0".into()),
            Return => ("CS_VM_RETURN", "0.0".into(), "NULL".into(), "0".into()),
            Increment { name, amount } => ("CS_VM_INCREMENT", format!("{amount:.17e}"), c_string(name), "0".into()),
            CompoundAssign { name, op } => ("CS_VM_COMPOUND_ASSIGN", "0.0".into(), c_string(name), format!("{}", *op as u8)),
            Jump(target) => ("CS_VM_JUMP", "0.0".into(), "NULL".into(), target.to_string()),
            JumpIfFalse(target) => ("CS_VM_JUMP_IF_FALSE", "0.0".into(), "NULL".into(), target.to_string()),
        }
    }

    fn emit_code(name: &str, code: &[Instruction], output: &mut String) {
        output.push_str(&format!("static const CsVmInstruction {name}[] = {{\n"));
        if code.is_empty() {
            output.push_str("    {CS_VM_PUSH_NULL, 0.0, NULL, 0},\n");
        } else {
            for instruction in code {
                let (op, number, text, argument) = opcode(instruction);
                output.push_str(&format!("    {{{op}, {number}, {text}, {argument}}},\n"));
            }
        }
        output.push_str("};\n");
    }

    let mut output = String::from("#include \"runtime_vm.h\"\n");
    emit_code("cs_vm_main_code", &program.code, &mut output);
    for (index, function) in program.functions.iter().enumerate() {
        emit_code(&format!("cs_vm_function_code_{index}"), &function.code, &mut output);
        if function.parameters.is_empty() {
            output.push_str(&format!("static const char *const cs_vm_parameters_{index}[] = {{NULL}};\n"));
        } else {
            output.push_str(&format!("static const char *const cs_vm_parameters_{index}[] = {{{}}};\n",
                function.parameters.iter().map(|parameter| c_string(parameter)).collect::<Vec<_>>().join(", ")));
        }
    }
    output.push_str("static const CsVmFunction cs_vm_functions[] = {\n");
    if program.functions.is_empty() {
        output.push_str("    {NULL, NULL, 0, NULL, 0},\n");
    } else {
        for (index, function) in program.functions.iter().enumerate() {
            output.push_str(&format!(
                "    {{{}, cs_vm_parameters_{index}, {}, cs_vm_function_code_{index}, {}}},\n",
                c_string(&function.name), function.parameters.len(), function.code.len()
            ));
        }
    }
    output.push_str("};\n");
    output.push_str("static const CsVmAlias cs_vm_aliases[] = {\n");
    if program.aliases.is_empty() {
        output.push_str("    {NULL, NULL},\n");
    } else {
        for (alias, target) in &program.aliases {
            output.push_str(&format!("    {{{}, {}}},\n", c_string(alias), c_string(target)));
        }
    }
    output.push_str("};\n");
    output.push_str(&format!(
        "int main(int argc, char **argv) {{ return cs_vm_run(cs_vm_main_code, {}, cs_vm_functions, {}, cs_vm_aliases, {}, argc, argv); }}\n",
        program.code.len(), program.functions.len(), program.aliases.len()
    ));
    Ok(output)
}

pub fn lower(program: &parser::Program) -> Result<RuntimeProgram, String> {
    let mut result = RuntimeProgram {
        code: Vec::new(),
        functions: Vec::new(),
        aliases: Vec::new(),
    };
    let mut loops = Vec::new();
    lower_statements(&program.statements, &mut result.code, &mut result.functions, &mut result.aliases, &mut loops, false)?;
    if !loops.is_empty() {
        return Err("Internal runtime lowering error: unclosed loop".into());
    }
    verify_program(&result)?;
    Ok(result)
}

fn verify_program(program: &RuntimeProgram) -> Result<(), String> {
    fn verify_code(label: &str, code: &[Instruction]) -> Result<(), String> {
        let mut depths = vec![None::<usize>; code.len() + 1];
        let mut pending = vec![(0usize, 0usize)];
        while let Some((index, depth)) = pending.pop() {
            if index > code.len() {
                return Err(format!("Invalid runtime bytecode in {label}: control flow leaves the instruction stream"));
            }
            if let Some(previous) = depths[index] {
                if previous != depth {
                    return Err(format!(
                        "Invalid runtime bytecode in {label}: inconsistent stack depth at instruction {index} ({previous} versus {depth})"
                    ));
                }
                continue;
            }
            depths[index] = Some(depth);
            if index == code.len() {
                if depth != 0 {
                    return Err(format!(
                        "Invalid runtime bytecode in {label}: {depth} value(s) remain on the stack at program end"
                    ));
                }
                continue;
            }

            let instruction = &code[index];
            let (pops, pushes) = match instruction {
                Instruction::PushNumber(_) | Instruction::PushBoolean(_) | Instruction::PushNull
                | Instruction::PushString(_) | Instruction::Load(_) => (0, 1),
                Instruction::MakeArray(count) => (*count, 1),
                Instruction::Index | Instruction::Binary(_) => (2, 1),
                Instruction::FileRead | Instruction::Negate | Instruction::Property(_) => (1, 1),
                Instruction::Call { arguments, .. } => (*arguments, 1),
                Instruction::MethodCall { arguments, .. } => (arguments + 1, 1),
                Instruction::Print | Instruction::Pop | Instruction::Store { .. }
                | Instruction::StorePrivate(_) | Instruction::Exit | Instruction::ExitApp
                | Instruction::Return | Instruction::FileCreate | Instruction::FileDelete
                | Instruction::JumpIfFalse(_) => (1, 0),
                Instruction::FileWrite(_) | Instruction::FileRename => (2, 0),
                Instruction::CompoundAssign { .. } => (1, 0),
                Instruction::Increment { .. } | Instruction::Jump(_) => (0, 0),
            };
            if depth < pops {
                return Err(format!(
                    "Invalid runtime bytecode in {label}: stack underflow at instruction {index}"
                ));
            }
            let next_depth = depth - pops + pushes;
            match instruction {
                Instruction::Jump(target) => pending.push((*target, next_depth)),
                Instruction::JumpIfFalse(target) => {
                    pending.push((*target, next_depth));
                    pending.push((index + 1, next_depth));
                }
                Instruction::Exit | Instruction::ExitApp => {}
                _ => pending.push((index + 1, next_depth)),
            }
        }
        Ok(())
    }

    verify_code("main program", &program.code)?;
    let mut names = std::collections::HashSet::new();
    for function in &program.functions {
        if !names.insert(function.name.as_str()) {
            return Err(format!("Duplicate runtime function '{}'", function.name));
        }
        verify_code(&format!("function '{}'", function.name), &function.code)?;
    }
    let mut aliases = std::collections::HashMap::new();
    for (alias, target) in &program.aliases {
        if names.contains(alias.as_str()) || aliases.insert(alias.as_str(), target.as_str()).is_some() {
            return Err(format!("Duplicate runtime function alias '{alias}'"));
        }
    }
    for (alias, target) in &program.aliases {
        let mut current = target.as_str();
        let mut visited = std::collections::HashSet::from([alias.as_str()]);
        loop {
            if names.contains(current) {
                break;
            }
            if !visited.insert(current) {
                return Err(format!("Function alias cycle detected at '{current}'"));
            }
            let Some(next) = aliases.get(current) else {
                return Err(format!(
                    "Function alias '{alias}' refers to unknown function '{current}'"
                ));
            };
            current = next;
        }
    }
    Ok(())
}

fn lower_statements(
    statements: &[Statement],
    code: &mut Vec<Instruction>,
    functions: &mut Vec<RuntimeFunction>,
    aliases: &mut Vec<(String, String)>,
    loops: &mut Vec<LoopPatches>,
    in_function: bool,
) -> Result<(), String> {
    for statement in statements {
        match statement {
            Statement::Function { name, parameters, body, private } => {
                let mut function_code = Vec::new();
                let mut function_loops = Vec::new();
                lower_statements(body, &mut function_code, functions, aliases, &mut function_loops, true)?;
                if !function_loops.is_empty() {
                    return Err(format!("Internal runtime lowering error in function '{name}'"));
                }
                functions.push(RuntimeFunction {
                    name: name.clone(),
                    parameters: parameters.clone(),
                    private: *private,
                    code: function_code,
                });
            }
            Statement::FunctionAlias { alias, target } => aliases.push((alias.clone(), target.clone())),
            Statement::Print(value) => {
                lower_expression(value, code)?;
                code.push(Instruction::Print);
            }
            Statement::Expression(value) => {
                lower_expression(value, code)?;
                code.push(Instruction::Pop);
            }
            Statement::FileWrite { path, contents, mode } => {
                lower_expression(path, code)?;
                lower_expression(contents, code)?;
                code.push(Instruction::FileWrite(*mode));
            }
            Statement::FileCreate(path) => {
                lower_expression(path, code)?;
                code.push(Instruction::FileCreate);
            }
            Statement::FileDelete(path) => {
                lower_expression(path, code)?;
                code.push(Instruction::FileDelete);
            }
            Statement::FileRename { source, destination } => {
                lower_expression(source, code)?;
                lower_expression(destination, code)?;
                code.push(Instruction::FileRename);
            }
            Statement::Assign { name, value, constant } => {
                lower_expression(value, code)?;
                code.push(Instruction::Store { name: name.clone(), constant: *constant });
            }
            Statement::PrivateAssign { name, value } => {
                lower_expression(value, code)?;
                code.push(Instruction::StorePrivate(name.clone()));
            }
            Statement::Exit(value) => {
                lower_expression(value, code)?;
                code.push(Instruction::Exit);
            }
            Statement::ExitApp(value) => {
                lower_expression(value, code)?;
                code.push(Instruction::ExitApp);
            }
            Statement::Return(value) => {
                if !in_function {
                    return Err("return can only be used inside a function".into());
                }
                lower_expression(value, code)?;
                code.push(Instruction::Return);
            }
            Statement::Break => {
                if loops.is_empty() {
                    return Err("break can only be used inside a loop".into());
                }
                let index = code.len();
                code.push(Instruction::Jump(usize::MAX));
                loops.last_mut().unwrap().breaks.push(index);
            }
            Statement::Continue => {
                if loops.is_empty() {
                    return Err("continue can only be used inside a loop".into());
                }
                let index = code.len();
                code.push(Instruction::Jump(usize::MAX));
                loops.last_mut().unwrap().continues.push(index);
            }
            Statement::Increment { name, amount } => code.push(Instruction::Increment { name: name.clone(), amount: *amount }),
            Statement::CompoundAssign { name, op, value } => {
                lower_expression(value, code)?;
                code.push(Instruction::CompoundAssign { name: name.clone(), op: *op });
            }
            Statement::If { condition, then_branch, else_branch } => {
                lower_expression(condition, code)?;
                let branch = code.len();
                code.push(Instruction::JumpIfFalse(usize::MAX));
                lower_statements(then_branch, code, functions, aliases, loops, in_function)?;
                if else_branch.is_empty() {
                    let end = code.len();
                    code[branch] = Instruction::JumpIfFalse(end);
                } else {
                    let skip_else = code.len();
                    code.push(Instruction::Jump(usize::MAX));
                    let else_start = code.len();
                    code[branch] = Instruction::JumpIfFalse(else_start);
                    lower_statements(else_branch, code, functions, aliases, loops, in_function)?;
                    let end = code.len();
                    code[skip_else] = Instruction::Jump(end);
                }
            }
            Statement::While { condition, body } => {
                let start = code.len();
                lower_expression(condition, code)?;
                let exit = code.len();
                code.push(Instruction::JumpIfFalse(usize::MAX));
                loops.push(LoopPatches { continue_target: start, ..LoopPatches::default() });
                lower_statements(body, code, functions, aliases, loops, in_function)?;
                code.push(Instruction::Jump(start));
                let end = code.len();
                code[exit] = Instruction::JumpIfFalse(end);
                let patches = loops.pop().unwrap();
                for patch in patches.breaks {
                    code[patch] = Instruction::Jump(end);
                }
                for patch in patches.continues {
                    code[patch] = Instruction::Jump(patches.continue_target);
                }
            }
        }
    }
    Ok(())
}

fn lower_expression(expression: &Expression, code: &mut Vec<Instruction>) -> Result<(), String> {
    match expression {
        Expression::Number(value) => code.push(Instruction::PushNumber(*value)),
        Expression::Boolean(value) => code.push(Instruction::PushBoolean(*value)),
        Expression::Null => code.push(Instruction::PushNull),
        Expression::String(value) => code.push(Instruction::PushString(value.clone())),
        Expression::Variable(name) => code.push(Instruction::Load(name.clone())),
        Expression::Array(values) => {
            for value in values {
                lower_expression(value, code)?;
            }
            code.push(Instruction::MakeArray(values.len()));
        }
        Expression::Index(array, index) => {
            lower_expression(array, code)?;
            lower_expression(index, code)?;
            code.push(Instruction::Index);
        }
        Expression::FileRead(path) => {
            lower_expression(path, code)?;
            code.push(Instruction::FileRead);
        }
        Expression::Call { name, arguments } => {
            for argument in arguments {
                lower_expression(argument, code)?;
            }
            code.push(Instruction::Call { name: name.clone(), arguments: arguments.len() });
        }
        Expression::MethodCall { receiver, name, arguments } => {
            lower_expression(receiver, code)?;
            for argument in arguments {
                lower_expression(argument, code)?;
            }
            code.push(Instruction::MethodCall { name: name.clone(), arguments: arguments.len() });
        }
        Expression::Property { receiver, name } => {
            lower_expression(receiver, code)?;
            code.push(Instruction::Property(name.clone()));
        }
        Expression::UnaryMinus(value) => {
            lower_expression(value, code)?;
            code.push(Instruction::Negate);
        }
        Expression::Binary { left, op, right } => {
            lower_expression(left, code)?;
            lower_expression(right, code)?;
            code.push(Instruction::Binary(*op));
        }
    }
    Ok(())
}
