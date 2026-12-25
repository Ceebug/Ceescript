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
    for (alias, target) in &program.aliases {
        if !names.contains(target.as_str())
            && !program.aliases.iter().any(|(candidate, _)| candidate == target)
        {
            return Err(format!(
                "Function alias '{alias}' refers to unknown function '{target}'"
            ));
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
