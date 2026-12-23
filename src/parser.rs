#[derive(Debug)]
pub struct Program { pub statements: Vec<Statement> }

#[derive(Debug)]
pub enum Statement {
    Print(Expression),
    Expression(Expression),
    FileWrite { path: Expression, contents: Expression, mode: WriteMode },
    FileCreate(Expression),
    FileDelete(Expression),
    FileRename { source: Expression, destination: Expression },
    Assign { name: String, value: Expression, constant: bool },
    Exit(Expression),
    If { condition: Expression, then_branch: Vec<Statement>, else_branch: Vec<Statement> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode { Overwrite, Append }

#[derive(Debug, Clone)]
pub enum Expression {
    Number(f64), Boolean(bool), String(String), Variable(String),
    FileRead(Box<Expression>),
    Call { name: String, arguments: Vec<Expression> },
    UnaryMinus(Box<Expression>),
    Binary { left: Box<Expression>, op: BinaryOp, right: Box<Expression> },
}

#[derive(Debug, Clone, Copy)]
pub enum BinaryOp {
    Add, Subtract, Multiply, Divide, Remainder,
    Equal, NotEqual, Greater, Less, GreaterEqual, LessEqual, And, Or,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String), Number(String), String(String),
    Semicolon, Equal, Constant, Plus, Minus, Star, Slash, Percent,
    LeftParen, RightParen, LeftBrace, RightBrace, Dot,
    NotEqual, Greater, Less, GreaterEqual, LessEqual, And, Or, End,
}

pub fn parse(source: &str) -> Result<Program, String> {
    let tokens = lex(source)?;
    let mut parser = Parser { tokens, cursor: 0 };
    let mut statements = Vec::new();
    while !matches!(parser.peek(), Token::End) {
        let statement = parser.statement()?;
        let ends_program = matches!(statement, Statement::Exit(_));
        statements.push(statement);
        if ends_program { break; }
    }
    Ok(Program { statements })
}

struct Parser { tokens: Vec<Token>, cursor: usize }
impl Parser {
    fn peek(&self) -> Token { self.tokens.get(self.cursor).cloned().unwrap_or(Token::End) }
    fn take(&mut self) -> Token { let token = self.peek(); self.cursor += 1; token }
    fn expect(&mut self, expected: Token, message: &str) -> Result<(), String> {
        if self.peek() == expected { self.take(); Ok(()) } else { Err(message.into()) }
    }
    fn statement(&mut self) -> Result<Statement, String> {
        let keyword = match self.take() {
            Token::Identifier(name) => name,
            other => return Err(format!("Expected a statement, found {other:?}")),
        };
        match keyword.as_str() {
            "if" | "elif" => self.if_statement(),
            "file" => self.file_statement(),
            "print" => {
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after print statement")?;
                Ok(Statement::Print(value))
            }
            "exit" | "exitapp" => {
                let code = if self.peek() == Token::Semicolon { Expression::Number(0.0) } else { self.expression(0)? };
                self.expect(Token::Semicolon, "Expected ';' after exit")?;
                Ok(Statement::Exit(code))
            }
            name if self.peek() == Token::Dot || self.peek() == Token::LeftParen => {
                let expression = self.named_call(name.to_owned())?;
                self.expect(Token::Semicolon, "Expected ';' after function call")?;
                Ok(Statement::Expression(expression))
            }
            name => {
                let constant = match self.peek() {
                    Token::Equal => { self.take(); false },
                    Token::Constant => { self.take(); true },
                    _ => return Err(format!("Expected '=' or '==' after variable name '{name}'")),
                };
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after variable assignment")?;
                Ok(Statement::Assign { name: name.to_owned(), value, constant })
            }
        }
    }
    fn file_statement(&mut self) -> Result<Statement, String> {
        self.expect(Token::Dot, "Expected '.' after file")?;
        let operation = match self.take() {
            Token::Identifier(operation) => operation,
            other => return Err(format!("Expected a file operation, found {other:?}")),
        };
        self.expect(Token::LeftParen, &format!("Expected '(' after file.{operation}"))?;
        let first = self.expression(0)?;
        let statement = match operation.as_str() {
            "write" => {
                let contents = self.expression(0)?;
                let mode = match self.take() {
                    Token::Identifier(mode) if mode == "overwrite" => WriteMode::Overwrite,
                    Token::Identifier(mode) if mode == "append" => WriteMode::Append,
                    other => return Err(format!("Expected overwrite or append as file.write mode, found {other:?}")),
                };
                Statement::FileWrite { path: first, contents, mode }
            }
            "create" => Statement::FileCreate(first),
            "delete" => Statement::FileDelete(first),
            "rename" => {
                let destination = self.expression(0)?;
                Statement::FileRename { source: first, destination }
            }
            "read" => return Err("file.read must be used as an expression, not as a statement".into()),
            _ => return Err(format!("Unknown file operation 'file.{operation}'")),
        };
        self.expect(Token::RightParen, &format!("Expected ')' after file.{operation} arguments"))?;
        self.expect(Token::Semicolon, &format!("Expected ';' after file.{operation}"))?;
        Ok(statement)
    }
    fn if_statement(&mut self) -> Result<Statement, String> {
        let condition = self.expression(0)?;
        let then_branch = self.block()?;
        let else_branch = if matches!(self.peek(), Token::Identifier(ref name) if name == "else" || name == "elif") {
            let branch = self.take();
            if matches!(branch, Token::Identifier(ref name) if name == "elif") {
                vec![self.if_statement()?]
            } else if matches!(self.peek(), Token::Identifier(ref name) if name == "if") {
                self.take();
                vec![self.if_statement()?]
            } else { self.block()? }
        } else { Vec::new() };
        Ok(Statement::If { condition, then_branch, else_branch })
    }
    fn block(&mut self) -> Result<Vec<Statement>, String> {
        self.expect(Token::LeftBrace, "Expected '{' to start block")?;
        let mut statements = Vec::new();
        while self.peek() != Token::RightBrace {
            if self.peek() == Token::End { return Err("Unterminated block".into()); }
            statements.push(self.statement()?);
        }
        self.take();
        Ok(statements)
    }
    fn named_call(&mut self, name: String) -> Result<Expression, String> {
        let mut qualified_name = name;
        while self.peek() == Token::Dot {
            self.take();
            match self.take() {
                Token::Identifier(part) => {
                    qualified_name.push('.');
                    qualified_name.push_str(&part);
                }
                other => return Err(format!("Expected a name after '.', found {other:?}")),
            }
        }
        self.expect(Token::LeftParen, &format!("Expected '(' after function name '{qualified_name}'"))?;
        let mut arguments = Vec::new();
        while self.peek() != Token::RightParen {
            if self.peek() == Token::End {
                return Err(format!("Unterminated argument list for {qualified_name}"));
            }
            arguments.push(self.expression(0)?);
        }
        self.take();
        if qualified_name == "file.read" {
            if arguments.len() != 1 {
                return Err("file.read expects exactly one argument".into());
            }
            Ok(Expression::FileRead(Box::new(arguments.remove(0))))
        } else {
            Ok(Expression::Call { name: qualified_name, arguments })
        }
    }
    fn expression(&mut self, min_precedence: u8) -> Result<Expression, String> {
        let mut left = match self.take() {
            Token::Number(value) => Expression::Number(value.parse().map_err(|_| format!("Invalid numeric literal: {value}"))?),
            Token::String(value) => Expression::String(value),
            Token::Identifier(name) => match name.as_str() {
                "true" => Expression::Boolean(true),
                "false" => Expression::Boolean(false),
                "null" => return Err("null is not supported by the current compiler backend".into()),
                _ if self.peek() == Token::Dot || self.peek() == Token::LeftParen => self.named_call(name.to_owned())?,
                _ => Expression::Variable(name),
            },
            Token::Minus => Expression::UnaryMinus(Box::new(self.expression(6)?)),
            Token::LeftParen => { let value = self.expression(0)?; self.expect(Token::RightParen, "Expected ')' after expression")?; value },
            other => return Err(format!("Expected an expression, found {other:?}")),
        };
        loop {
            let (op, precedence) = match self.peek() {
                Token::Or => (BinaryOp::Or, 1), Token::And => (BinaryOp::And, 2),
                Token::Equal => (BinaryOp::Equal, 3), Token::NotEqual => (BinaryOp::NotEqual, 3),
                Token::Greater => (BinaryOp::Greater, 3), Token::Less => (BinaryOp::Less, 3),
                Token::GreaterEqual => (BinaryOp::GreaterEqual, 3), Token::LessEqual => (BinaryOp::LessEqual, 3),
                Token::Plus => (BinaryOp::Add, 4), Token::Minus => (BinaryOp::Subtract, 4),
                Token::Star => (BinaryOp::Multiply, 5), Token::Slash => (BinaryOp::Divide, 5),
                Token::Percent => (BinaryOp::Remainder, 5),
                Token::Identifier(ref name) if name == "or" => (BinaryOp::Or, 1),
                Token::Identifier(ref name) if name == "and" => (BinaryOp::And, 2),
                _ => break,
            };
            if precedence < min_precedence { break; }
            self.take();
            let right = self.expression(precedence + 1)?;
            left = Expression::Binary { left: Box::new(left), op, right: Box::new(right) };
        }
        Ok(left)
    }
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            c if c.is_whitespace() => i += 1,
            '#' => { i += 1; while i < chars.len() && chars[i] != '#' { i += 1; } if i == chars.len() { return Err("Unterminated # comment".into()); } i += 1; }
            '"' => {
                i += 1; let mut value = String::new(); let mut closed = false;
                while i < chars.len() { match chars[i] {
                    '"' => { i += 1; closed = true; break; }
                    '/' => {
                        if value.ends_with('<') {
                            value.push('/');
                            i += 1;
                            continue;
                        }
                        i += 1;
                        if i >= chars.len() { value.push('/'); break; }
                        match chars[i] {
                            'n' => { value.push('\n'); i += 1; },
                            '/' => { value.push('/'); i += 1; },
                            other => { value.push(other); i += 1; }
                        }
                    }
                    other => { value.push(other); i += 1; }
                }}
                if !closed { return Err("Unterminated string literal".into()); }
                tokens.push(Token::String(value));
            }
            ';' => { tokens.push(Token::Semicolon); i += 1; }
            '(' => { tokens.push(Token::LeftParen); i += 1; }
            '.' => { tokens.push(Token::Dot); i += 1; }
            ')' => { tokens.push(Token::RightParen); i += 1; }
            '{' => { tokens.push(Token::LeftBrace); i += 1; }
            '}' => { tokens.push(Token::RightBrace); i += 1; }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => { tokens.push(Token::NotEqual); i += 2; }
            '>' => { if i + 1 < chars.len() && chars[i + 1] == '=' { tokens.push(Token::GreaterEqual); i += 2; } else { tokens.push(Token::Greater); i += 1; } }
            '<' => { if i + 1 < chars.len() && chars[i + 1] == '=' { tokens.push(Token::LessEqual); i += 2; } else { tokens.push(Token::Less); i += 1; } }
            '&' => { tokens.push(Token::And); i += 1; }
            '|' => { tokens.push(Token::Or); i += 1; }
            '+' => { tokens.push(Token::Plus); i += 1; }
            '-' => { tokens.push(Token::Minus); i += 1; }
            '*' => { tokens.push(Token::Star); i += 1; }
            '/' => { tokens.push(Token::Slash); i += 1; }
            '%' => { tokens.push(Token::Percent); i += 1; }
            '=' => { if i + 1 < chars.len() && chars[i + 1] == '=' { tokens.push(Token::Constant); i += 2; } else { tokens.push(Token::Equal); i += 1; } }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() { i += 1; }
                if i < chars.len() && chars[i] == '.' {
                    i += 1; let fraction_start = i;
                    while i < chars.len() && chars[i].is_ascii_digit() { i += 1; }
                    if i == fraction_start { return Err("Expected digits after decimal point".into()); }
                }
                tokens.push(Token::Number(chars[start..i].iter().collect()));
            }
            c if c.is_ascii_alphabetic() || c == '_' => { let start = i; while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') { i += 1; } tokens.push(Token::Identifier(chars[start..i].iter().collect::<String>().to_ascii_lowercase())); }
            other => return Err(format!("Unexpected character '{other}'")),
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn parses_case_insensitive_print_and_exit() {
        let program = parse("PRINT \"Hello\"; ExIt 3;").unwrap();
        assert_eq!(program.statements.len(), 2);
        assert!(matches!(&program.statements[0], Statement::Print(Expression::String(value)) if value == "Hello"));
        assert!(matches!(&program.statements[1], Statement::Exit(Expression::Number(3.0))));
    }
    #[test] fn parses_multiline_string_escape() {
        let program = parse("print \"one/n//ntwo\";").unwrap();
        assert!(matches!(&program.statements[0], Statement::Print(Expression::String(value)) if value == "one\n/ntwo"));
    }
    #[test] fn parses_multiline_comment() { assert_eq!(parse("# start\ncomment # print \"ok\";").unwrap().statements.len(), 1); }
    #[test] fn parses_assignments_and_precedence() {
        let program = parse("amount = 2 + 3 * 4; limit == 20;").unwrap();
        assert!(matches!(&program.statements[0], Statement::Assign { name, constant: false, value: Expression::Binary { op: BinaryOp::Add, .. } } if name == "amount"));
        assert!(matches!(&program.statements[1], Statement::Assign { constant: true, .. }));
    }
    #[test] fn parses_all_file_operations_with_parentheses() {
        let program = parse("contents = file.read(\"notes.txt\"); file.create(\"new.txt\"); file.delete(\"old.txt\"); file.rename(\"a.txt\" \"b.txt\");").unwrap();
        assert!(matches!(&program.statements[0], Statement::Assign { value: Expression::FileRead(_), .. }));
        assert!(matches!(&program.statements[1], Statement::FileCreate(_)));
        assert!(matches!(&program.statements[2], Statement::FileDelete(_)));
        assert!(matches!(&program.statements[3], Statement::FileRename { .. }));
    }
    #[test] fn parses_file_write_overwrite_and_append() {
        let program = parse("file.write(\"notes.txt\" \"hello\" overwrite); file.write(\"notes.txt\" \"!\" append);").unwrap();
        assert!(matches!(&program.statements[0], Statement::FileWrite { mode: WriteMode::Overwrite, .. }));
        assert!(matches!(&program.statements[1], Statement::FileWrite { mode: WriteMode::Append, .. }));
    }
    #[test] fn parses_namespaced_runtime_calls_and_space_separated_arguments() {
        let program = parse("socket = net.tcp.connect(\"127.0.0.1\" 8080); delay = time.sleep(1000); argument = args.get(0); process.start(\"tool\");").unwrap();
        assert!(matches!(&program.statements[0], Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "net.tcp.connect" && arguments.len() == 2));
        assert!(matches!(&program.statements[1], Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "time.sleep" && arguments.len() == 1));
        assert!(matches!(&program.statements[2], Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "args.get" && arguments.len() == 1));
        assert!(matches!(&program.statements[3], Statement::Expression(Expression::Call { name, arguments }) if name == "process.start" && arguments.len() == 1));
    }
    #[test] fn parses_decimal_literals() {
        let program = parse("radius = 2.5;").unwrap();
        assert!(matches!(&program.statements[0], Statement::Assign { value: Expression::Number(value), .. } if *value == 2.5));
    }
}
