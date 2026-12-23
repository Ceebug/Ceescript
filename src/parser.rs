#[derive(Debug)]
pub struct Program { pub statements: Vec<Statement> }

#[derive(Debug)]
pub enum Statement {
    Print(Expression),
    Assign { name: String, value: Expression, constant: bool },
    Exit(Expression),
}

#[derive(Debug, Clone)]
pub enum Expression {
    Number(f64),
    String(String),
    Variable(String),
    UnaryMinus(Box<Expression>),
    Binary { left: Box<Expression>, op: BinaryOp, right: Box<Expression> },
}

#[derive(Debug, Clone, Copy)]
pub enum BinaryOp { Add, Subtract, Multiply, Divide, Remainder }

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String), Number(String), String(String),
    Semicolon, Equal, Constant, Plus, Minus, Star, Slash, Percent,
    LeftParen, RightParen, End,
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
    fn expression(&mut self, min_precedence: u8) -> Result<Expression, String> {
        let mut left = match self.take() {
            Token::Number(value) => Expression::Number(value.parse().map_err(|_| format!("Invalid numeric literal: {value}"))?),
            Token::String(value) => Expression::String(value),
            Token::Identifier(name) => match name.as_str() {
                "true" => Expression::Number(1.0),
                "false" => Expression::Number(0.0),
                "null" => return Err("null is not supported by the current compiler backend".into()),
                _ => Expression::Variable(name),
            },
            Token::Minus => Expression::UnaryMinus(Box::new(self.expression(3)?)),
            Token::LeftParen => { let value = self.expression(0)?; self.expect(Token::RightParen, "Expected ')' after expression")?; value },
            other => return Err(format!("Expected an expression, found {other:?}")),
        };
        loop {
            let (op, precedence) = match self.peek() {
                Token::Plus => (BinaryOp::Add, 1), Token::Minus => (BinaryOp::Subtract, 1),
                Token::Star => (BinaryOp::Multiply, 2), Token::Slash => (BinaryOp::Divide, 2),
                Token::Percent => (BinaryOp::Remainder, 2), _ => break,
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
                    '/' => { i += 1; if i >= chars.len() { value.push('/'); break; } match chars[i] { 'n' => { value.push('\n'); i += 1; }, '/' => { value.push('/'); i += 1; }, other => { value.push(other); i += 1; } } }
                    other => { value.push(other); i += 1; }
                }}
                if !closed { return Err("Unterminated string literal".into()); }
                tokens.push(Token::String(value));
            }
            ';' => { tokens.push(Token::Semicolon); i += 1; }
            '(' => { tokens.push(Token::LeftParen); i += 1; }
            ')' => { tokens.push(Token::RightParen); i += 1; }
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
                    i += 1;
                    let fraction_start = i;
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
    #[test] fn parses_decimal_literals() {
        let program = parse("radius = 2.5;").unwrap();
        assert!(matches!(&program.statements[0], Statement::Assign { value: Expression::Number(value), .. } if *value == 2.5));
    }
}
