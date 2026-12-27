#[derive(Debug, Clone)]
pub struct Program {
    pub statements: Vec<Statement>,
}

#[derive(Debug, Clone)]
pub enum Statement {
    Print(Expression),
    Expression(Expression),
    FileWrite {
        path: Expression,
        contents: Expression,
        mode: WriteMode,
    },
    FileCreate(Expression),
    FileDelete(Expression),
    FileRename {
        source: Expression,
        destination: Expression,
    },
    Assign {
        name: String,
        value: Expression,
        constant: bool,
    },
    PrivateAssign {
        name: String,
        value: Expression,
    },
    Exit(Expression),
    ExitApp(Expression),
    Return(Expression),
    Function {
        name: String,
        parameters: Vec<String>,
        body: Vec<Statement>,
        private: bool,
    },
    FunctionAlias {
        alias: String,
        target: String,
    },
    Break,
    Continue,
    Increment {
        name: String,
        amount: f64,
    },
    CompoundAssign {
        name: String,
        op: BinaryOp,
        value: Expression,
    },
    While {
        condition: Expression,
        body: Vec<Statement>,
    },
    If {
        condition: Expression,
        then_branch: Vec<Statement>,
        else_branch: Vec<Statement>,
    },
    Located {
        line: usize,
        column: usize,
        statement: Box<Statement>,
    },
}

pub fn unwrap_statement(mut statement: &Statement) -> &Statement {
    while let Statement::Located { statement: inner, .. } = statement {
        statement = inner;
    }
    statement
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    Overwrite,
    Append,
}

#[derive(Debug, Clone)]
pub enum Expression {
    Number(f64),
    Boolean(bool),
    Null,
    String(String),
    Variable(String),
    Array(Vec<Expression>),
    Index(Box<Expression>, Box<Expression>),
    FileRead(Box<Expression>),
    Call {
        name: String,
        arguments: Vec<Expression>,
    },
    MethodCall {
        receiver: Box<Expression>,
        name: String,
        arguments: Vec<Expression>,
    },
    Property {
        receiver: Box<Expression>,
        name: String,
    },
    UnaryMinus(Box<Expression>),
    Binary {
        left: Box<Expression>,
        op: BinaryOp,
        right: Box<Expression>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Equal,
    NotEqual,
    Greater,
    Less,
    GreaterEqual,
    LessEqual,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String),
    Number(String),
    String(String),
    Semicolon,
    Equal,
    Constant,
    Plus,
    Minus,
    PlusPlus,
    MinusMinus,
    PlusEqual,
    MinusEqual,
    Star,
    Slash,
    Percent,
    LeftParen,
    RightParen,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Comma,
    Dot,
    NotEqual,
    Greater,
    Less,
    GreaterEqual,
    LessEqual,
    And,
    Or,
    End,
}

pub fn parse(source: &str) -> Result<Program, String> {
    parse_with_line_offset(source, 0)
}

pub fn parse_with_line_offset(source: &str, line_offset: usize) -> Result<Program, String> {
    let tokens = lex(source).map_err(|(error, offset)| locate_lex_error(source, error, offset, line_offset))?;
    let positions = token_positions(source);
    let mut parser = Parser {
        tokens,
        positions,
        cursor: 0,
        line_offset,
    };
    let result: Result<Program, String> = (|| {
        let mut statements = Vec::new();
        while !matches!(parser.peek(), Token::End) {
            let statement = parser.statement()?;
            let ends_program = matches!(unwrap_statement(&statement), Statement::Exit(_) | Statement::ExitApp(_));
            statements.push(statement);
            if ends_program {
                break;
            }
        }
        Ok(Program { statements })
    })();
    result.map_err(|error| {
        let (raw_line, column) = parser
            .positions
            .get(parser.cursor)
            .copied()
            .or_else(|| parser.positions.last().copied())
            .unwrap_or((1, 1));
        let line = if raw_line > parser.line_offset { raw_line - parser.line_offset } else { raw_line };
        format!("Line {line}, column {column}: {error}")
    })
}

struct Parser {
    tokens: Vec<Token>,
    positions: Vec<(usize, usize)>,
    cursor: usize,
    line_offset: usize,
}
impl Parser {
    fn peek(&self) -> Token {
        self.tokens.get(self.cursor).cloned().unwrap_or(Token::End)
    }
    fn take(&mut self) -> Token {
        let token = self.peek();
        self.cursor += 1;
        token
    }
    fn expect(&mut self, expected: Token, message: &str) -> Result<(), String> {
        if self.peek() == expected {
            self.take();
            Ok(())
        } else {
            Err(message.into())
        }
    }
    fn statement(&mut self) -> Result<Statement, String> {
        let (raw_line, column) = self.positions.get(self.cursor).copied().unwrap_or((1, 1));
        let line = if raw_line > self.line_offset { raw_line - self.line_offset } else { raw_line };
        let statement = self.statement_inner()?;
        Ok(Statement::Located { line, column, statement: Box::new(statement) })
    }

    fn statement_inner(&mut self) -> Result<Statement, String> {
        let keyword = match self.take() {
            Token::Identifier(name) => name,
            other => return Err(format!("Expected a statement, found {other:?}")),
        };
        if matches!(self.peek(), Token::Equal | Token::Constant)
            && matches!(
                keyword.as_str(),
                "if" | "elif"
                    | "else"
                    | "while"
                    | "break"
                    | "continue"
                    | "fn"
                    | "func"
                    | "function"
                    | "privatefunction" | "privatefunc" | "privatefn" | "pfunction" | "pfunc" | "pfn"
                    | "return"
                    | "exit"
                    | "exitapp"
                    | "print"
                    | "file"
                    | "import"
                    | "from"
            )
        {
            return Err(format!(
                "Reserved keyword '{keyword}' cannot be used as a variable name"
            ));
        }
        match keyword.as_str() {
            "if" | "elif" => self.if_statement(),
            "while" => {
                let condition = self.expression(0)?;
                let body = self.block()?;
                Ok(Statement::While { condition, body })
            }
            "fn" | "func" | "function" => self.function_statement(false),
            "privatefunction" | "privatefunc" | "privatefn" | "pfunction" | "pfunc" | "pfn" => self.function_statement(true),
            "pvar" | "privatevar" => {
                let name = match self.take() {
                    Token::Identifier(name) => name,
                    other => return Err(format!("Expected a private variable name, found {other:?}")),
                };
                self.expect(Token::Equal, "Expected '=' after private variable name")?;
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after private variable declaration")?;
                Ok(Statement::PrivateAssign { name, value })
            }
            "return" => {
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after return")?;
                Ok(Statement::Return(value))
            }
            "break" => {
                self.expect(Token::Semicolon, "Expected ';' after break")?;
                Ok(Statement::Break)
            }
            "continue" => {
                self.expect(Token::Semicolon, "Expected ';' after continue")?;
                Ok(Statement::Continue)
            }
            "file" => self.file_statement(),
            "print" => {
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after print statement")?;
                Ok(Statement::Print(value))
            }
            "exit" | "exitapp" => {
                let code = if self.peek() == Token::Semicolon {
                    Expression::Number(0.0)
                } else {
                    self.expression(0)?
                };
                self.expect(Token::Semicolon, "Expected ';' after exit")?;
                if keyword == "exitapp" { Ok(Statement::ExitApp(code)) } else { Ok(Statement::Exit(code)) }
            }
            name if self.peek() == Token::Dot || self.peek() == Token::LeftParen => {
                let expression = self.named_call(name.to_owned())?;
                self.expect(Token::Semicolon, "Expected ';' after function call")?;
                Ok(Statement::Expression(expression))
            }
            name if self.peek() == Token::Semicolon => {
                self.take();
                Ok(Statement::Expression(Expression::Call {
                    name: name.to_owned(),
                    arguments: Vec::new(),
                }))
            }
            name if matches!(
                self.peek(),
                Token::String(_)
                    | Token::Number(_)
                    | Token::Identifier(_)
                    | Token::Minus
                    | Token::LeftParen
            ) =>
            {
                let argument = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after function call")?;
                Ok(Statement::Expression(Expression::Call {
                    name: name.to_owned(),
                    arguments: vec![argument],
                }))
            }
            name if matches!(self.peek(), Token::PlusPlus | Token::MinusMinus) => {
                let amount = if self.take() == Token::PlusPlus {
                    1.0
                } else {
                    -1.0
                };
                self.expect(Token::Semicolon, "Expected ';' after increment/decrement")?;
                Ok(Statement::Increment {
                    name: name.to_owned(),
                    amount,
                })
            }
            name if matches!(self.peek(), Token::PlusEqual | Token::MinusEqual) => {
                let op = if self.take() == Token::PlusEqual {
                    BinaryOp::Add
                } else {
                    BinaryOp::Subtract
                };
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after compound assignment")?;
                Ok(Statement::CompoundAssign {
                    name: name.to_owned(),
                    op,
                    value,
                })
            }
            name => {
                let constant = match self.peek() {
                    Token::Equal => {
                        self.take();
                        false
                    }
                    Token::Constant => {
                        self.take();
                        true
                    }
                    _ => return Err(format!("Expected '=' or '==' after variable name '{name}'")),
                };
                let value = self.expression(0)?;
                self.expect(Token::Semicolon, "Expected ';' after variable assignment")?;
                Ok(Statement::Assign {
                    name: name.to_owned(),
                    value,
                    constant,
                })
            }
        }
    }
    fn function_statement(&mut self, private: bool) -> Result<Statement, String> {
        if matches!(self.peek(), Token::Identifier(ref word) if word == "alias") {
            self.take();
            let alias = match self.take() {
                Token::Identifier(name) => name,
                other => return Err(format!("Expected alias name, found {other:?}")),
            };
            self.expect(Token::Equal, "Expected '=' in function alias")?;
            let target = match self.take() {
                Token::Identifier(name) => name,
                other => return Err(format!("Expected target function name, found {other:?}")),
            };
            self.expect(Token::Semicolon, "Expected ';' after function alias")?;
            return Ok(Statement::FunctionAlias { alias, target });
        }
        let name = match self.take() {
            Token::Identifier(name) => name,
            other => return Err(format!("Expected function name, found {other:?}")),
        };
        if matches!(
            name.as_str(),
            "if" | "elif"
                | "else"
                | "while"
                | "break"
                | "continue"
                | "fn"
                | "func"
                | "function" | "privatefunction" | "privatefunc" | "privatefn" | "pfunction" | "pfunc" | "pfn"
                | "return"
                | "exit"
                | "exitapp"
                | "print"
                | "file"
                | "import"
                | "from"
        ) {
            return Err(format!(
                "Reserved keyword '{name}' cannot be used as a function name"
            ));
        }
        let mut parameters = Vec::new();
        while let Token::Identifier(parameter) = self.peek() {
            if matches!(
                parameter.as_str(),
                "if" | "while"
                    | "fn"
                    | "func"
                    | "function"
                    | "return"
                    | "exit"
                    | "print"
                    | "break"
                    | "continue"
            ) {
                break;
            }
            parameters.push(parameter);
            self.take();
            if self.peek() == Token::Comma {
                self.take();
                if !matches!(self.peek(), Token::Identifier(_)) {
                    return Err("Expected a function parameter after ','".into());
                }
            }
        }
        let body = self.block()?;
        Ok(Statement::Function {
            name,
            parameters,
            body,
            private,
        })
    }

    fn file_statement(&mut self) -> Result<Statement, String> {
        self.expect(Token::Dot, "Expected '.' after file")?;
        let operation = match self.take() {
            Token::Identifier(operation) => operation,
            other => return Err(format!("Expected a file operation, found {other:?}")),
        };
        self.expect(
            Token::LeftParen,
            &format!("Expected '(' after file.{operation}"),
        )?;
        let first = self.expression(0)?;
        if self.peek() == Token::Comma { self.take(); }
        let statement = match operation.as_str() {
            "write" => {
                let contents = self.expression(0)?;
                if self.peek() == Token::Comma { self.take(); }
                let mode = match self.take() {
                    Token::Identifier(mode) if mode == "overwrite" => WriteMode::Overwrite,
                    Token::Identifier(mode) if mode == "append" => WriteMode::Append,
                    other => {
                        return Err(format!(
                            "Expected overwrite or append as file.write mode, found {other:?}"
                        ));
                    }
                };
                Statement::FileWrite {
                    path: first,
                    contents,
                    mode,
                }
            }
            "create" => Statement::FileCreate(first),
            "delete" => Statement::FileDelete(first),
            "rename" => {
                let destination = self.expression(0)?;
                Statement::FileRename {
                    source: first,
                    destination,
                }
            }
            "read" => {
                return Err("file.read must be used as an expression, not as a statement".into());
            }
            _ => return Err(format!("Unknown file operation 'file.{operation}'")),
        };
        self.expect(
            Token::RightParen,
            &format!("Expected ')' after file.{operation} arguments"),
        )?;
        self.expect(
            Token::Semicolon,
            &format!("Expected ';' after file.{operation}"),
        )?;
        Ok(statement)
    }
    fn if_statement(&mut self) -> Result<Statement, String> {
        let condition = self.expression(0)?;
        let then_branch = self.block()?;
        let else_branch = if matches!(self.peek(), Token::Identifier(ref name) if name == "else" || name == "elif")
        {
            let branch = self.take();
            if matches!(branch, Token::Identifier(ref name) if name == "elif") {
                vec![self.if_statement()?]
            } else if matches!(self.peek(), Token::Identifier(ref name) if name == "if") {
                self.take();
                vec![self.if_statement()?]
            } else {
                self.block()?
            }
        } else {
            Vec::new()
        };
        Ok(Statement::If {
            condition,
            then_branch,
            else_branch,
        })
    }
    fn block(&mut self) -> Result<Vec<Statement>, String> {
        self.expect(Token::LeftBrace, "Expected '{' to start block")?;
        let mut statements = Vec::new();
        while self.peek() != Token::RightBrace {
            if self.peek() == Token::End {
                return Err("Unterminated block".into());
            }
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
        self.expect(
            Token::LeftParen,
            &format!("Expected '(' after function name '{qualified_name}'"),
        )?;
        let mut arguments = Vec::new();
        while self.peek() != Token::RightParen {
            if self.peek() == Token::End {
                return Err(format!("Unterminated argument list for {qualified_name}"));
            }
            arguments.push(self.expression(0)?);
            if self.peek() == Token::Comma { self.take(); }
        }
        self.take();
        if qualified_name == "file.read" {
            if arguments.len() != 1 {
                return Err("file.read expects exactly one argument".into());
            }
            Ok(Expression::FileRead(Box::new(arguments.remove(0))))
        } else {
            Ok(Expression::Call {
                name: qualified_name,
                arguments,
            })
        }
    }
    fn expression(&mut self, min_precedence: u8) -> Result<Expression, String> {
        let mut left = match self.take() {
            Token::Number(value) => Expression::Number(
                value
                    .parse()
                    .map_err(|_| format!("Invalid numeric literal: {value}"))?,
            ),
            Token::String(value) => Expression::String(value),
            Token::Identifier(name) => match name.as_str() {
                "if" | "elif" | "else" | "while" | "break" | "continue" | "fn" | "func"
                | "function" | "return" | "exit" | "exitapp" | "print" | "import" | "from"
                | "and" | "or" => {
                    return Err(format!(
                        "Reserved keyword '{name}' cannot be used as a variable or expression"
                    ));
                }
                "true" => Expression::Boolean(true),
                "false" => Expression::Boolean(false),
                "null" => Expression::Null,
                _ if self.peek() == Token::Dot => {
                    let mut qualified = name.clone();
                    while self.peek() == Token::Dot {
                        self.take();
                        let member = match self.take() {
                            Token::Identifier(member) => member,
                            other => return Err(format!("Expected a member name after '.', found {other:?}")),
                        };
                        qualified.push('.');
                        qualified.push_str(&member);
                    }
                    let parts = qualified.split('.').map(str::to_owned).collect::<Vec<_>>();
                    if self.peek() == Token::LeftParen {
                        self.named_call(qualified)?
                    } else {
                        let mut parts = parts.into_iter();
                        let root = parts.next().unwrap_or_default();
                        parts.fold(Expression::Variable(root), |receiver, name| {
                            Expression::Property { receiver: Box::new(receiver), name }
                        })
                    }
                }
                _ if self.peek() == Token::LeftParen => self.named_call(name.to_owned())?,
                _ => Expression::Variable(name),
            },
            Token::Minus => Expression::UnaryMinus(Box::new(self.expression(6)?)),
            Token::LeftParen => {
                let value = self.expression(0)?;
                self.expect(Token::RightParen, "Expected ')' after expression")?;
                value
            }
            Token::LeftBracket => {
                let mut values = Vec::new();
                while self.peek() != Token::RightBracket {
                    if self.peek() == Token::End {
                        return Err("Unterminated array literal".into());
}
                    values.push(self.expression(0)?);
                    if self.peek() == Token::Comma {
                        self.take();
                    } else if self.peek() != Token::RightBracket {
                        return Err("Expected ',' or ']' in array literal".into());
                    }
                }
                self.take();
                Expression::Array(values)
            }
            other => return Err(format!("Expected an expression, found {other:?}")),
        };
        loop {
            if self.peek() == Token::Dot {
                self.take();
                let name = match self.take() { Token::Identifier(name) => name, other => return Err(format!("Expected a string method after '.', found {other:?}")) };
                if self.peek() == Token::LeftParen {
                    self.take();
                    let mut arguments = Vec::new();
                    while self.peek() != Token::RightParen {
                        if self.peek() == Token::End { return Err(format!("Unterminated argument list for string method '{name}'")); }
                        arguments.push(self.expression(0)?);
                        if self.peek() == Token::Comma { self.take(); }
                    }
                    self.take();
                    left = Expression::MethodCall { receiver: Box::new(left), name, arguments };
                } else {
                    left = Expression::Property { receiver: Box::new(left), name };
                }
                continue;
            }
            if self.peek() == Token::LeftBracket {
                self.take();
                let index = self.expression(0)?;
                self.expect(Token::RightBracket, "Expected ']' after array index")?;
                left = Expression::Index(Box::new(left), Box::new(index));
                continue;
            }
            let (op, precedence) = match self.peek() {
                Token::Or => (BinaryOp::Or, 1),
                Token::And => (BinaryOp::And, 2),
                Token::Equal => (BinaryOp::Equal, 3),
                Token::NotEqual => (BinaryOp::NotEqual, 3),
                Token::Greater => (BinaryOp::Greater, 3),
                Token::Less => (BinaryOp::Less, 3),
                Token::GreaterEqual => (BinaryOp::GreaterEqual, 3),
                Token::LessEqual => (BinaryOp::LessEqual, 3),
                Token::Plus => (BinaryOp::Add, 4),
                Token::Minus => (BinaryOp::Subtract, 4),
                Token::Star => (BinaryOp::Multiply, 5),
                Token::Slash => (BinaryOp::Divide, 5),
                Token::Percent => (BinaryOp::Remainder, 5),
                Token::Identifier(ref name) if name == "or" => (BinaryOp::Or, 1),
                Token::Identifier(ref name) if name == "and" => (BinaryOp::And, 2),
                _ => break,
            };
            if precedence < min_precedence {
                break;
            }
            self.take();
            let right = self.expression(precedence + 1)?;
            left = Expression::Binary {
                left: Box::new(left),
                op,
                right: Box::new(right),
            };
        }
        Ok(left)
    }
}

fn locate_lex_error(source: &str, error: String, offset: usize, line_offset: usize) -> String {
    let (raw_line, column) = source.chars().take(offset).fold((1usize, 1usize), |(line, column), ch| {
        if ch == '\n' { (line + 1, 1) } else { (line, column + 1) }
    });
    let line = if raw_line > line_offset { raw_line - line_offset } else { raw_line };
    format!("Line {line}, column {column}: {error}")
}

fn token_positions(source: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = source.chars().collect();
    let mut positions = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '#' {
            i += 1;
            while i < chars.len() && chars[i] != '#' {
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
            continue;
        }
        let start = i;
        let (line, column) = chars[..start]
            .iter()
            .fold((1usize, 1usize), |(line, column), ch| {
                if *ch == '\n' {
                    (line + 1, 1)
                } else {
                    (line, column + 1)
                }
            });
        positions.push((line, column));
        match chars[i] {
            '"' => {
                i += 1;
                while i < chars.len() {
                    if chars[i] == '"' {
                        i += 1;
                        break;
                    }
                    if chars[i] == '/' && i + 1 < chars.len() {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
            }
            c if c.is_ascii_digit() => {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            c => {
                i += 1;
                if i < chars.len()
                    && matches!(
                        (c, chars[i]),
                        ('=', '=')
                            | ('=', '>')
                            | ('=', '<')
                            | ('!', '=')
                            | ('>', '=')
                            | ('<', '=')
                            | ('+', '+')
                            | ('-', '-')
                            | ('+', '=')
                            | ('-', '=')
                            | ('&', '&')
                            | ('|', '|')
                    )
                {
                    i += 1;
                }
            }
        }
    }
    positions.push((
        source.chars().filter(|ch| *ch == '\n').count() + 1,
        source.rsplit('\n').next().unwrap_or("").chars().count() + 1,
    ));
    positions
}

fn lex(source: &str) -> Result<Vec<Token>, (String, usize)> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            c if c.is_whitespace() => i += 1,
            '#' => {
                let comment_start = i;
                i += 1;
                while i < chars.len() && chars[i] != '#' { i += 1; }
                if i >= chars.len() { return Err(("Unterminated comment".into(), comment_start)); }
                i += 1;
            }
            '"' => {
                let string_start = i;
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < chars.len() {
                    match chars[i] {
                        '"' => {
                            i += 1;
                            closed = true;
                            break;
                        }
                        '/' => {
                            if value.ends_with('<') {
                                value.push('/');
                                i += 1;
                                continue;
                            }
                            i += 1;
                            if i >= chars.len() {
                                value.push('/');
                                break;
                            }
                            match chars[i] {
                                'n' => {
                                    value.push('\n');
                                    i += 1;
                                }
                                '/' => {
                                    value.push('/');
                                    i += 1;
                                }
                                other => {
                                    value.push(other);
                                    i += 1;
                                }
                            }
                        }
                        other => {
                            value.push(other);
                            i += 1;
                        }
                    }
                }
                if !closed {
                    return Err(("Unterminated string literal".into(), string_start));
                }
                tokens.push(Token::String(value));
            }
            ';' => {
                tokens.push(Token::Semicolon);
                i += 1;
            }
            '(' => {
                tokens.push(Token::LeftParen);
                i += 1;
            }
            '[' => {
                tokens.push(Token::LeftBracket);
                i += 1;
            }
            ']' => {
                tokens.push(Token::RightBracket);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RightParen);
                i += 1;
            }
            '{' => {
                tokens.push(Token::LeftBrace);
                i += 1;
            }
            '}' => {
                tokens.push(Token::RightBrace);
                i += 1;
            }
            '!' if i + 1 < chars.len() && chars[i + 1] == '=' => {
                tokens.push(Token::NotEqual);
                i += 2;
            }
            '>' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::GreaterEqual);
                    i += 2;
                } else {
                    tokens.push(Token::Greater);
                    i += 1;
                }
            }
            '<' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::LessEqual);
                    i += 2;
                } else {
                    tokens.push(Token::Less);
                    i += 1;
                }
            }
            '&' => {
                tokens.push(Token::And);
                if i + 1 < chars.len() && chars[i + 1] == '&' {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '|' => {
                tokens.push(Token::Or);
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '+' => {
                if i + 1 < chars.len() && chars[i + 1] == '+' {
                    tokens.push(Token::PlusPlus);
                    i += 2;
                } else if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::PlusEqual);
                    i += 2;
                } else {
                    tokens.push(Token::Plus);
                    i += 1;
                }
            }
            '-' => {
                if i + 1 < chars.len() && chars[i + 1] == '-' {
                    tokens.push(Token::MinusMinus);
                    i += 2;
                } else if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::MinusEqual);
                    i += 2;
                } else {
                    tokens.push(Token::Minus);
                    i += 1;
                }
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            '/' => {
                tokens.push(Token::Slash);
                i += 1;
            }
            '%' => {
                tokens.push(Token::Percent);
                i += 1;
            }
            '=' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    tokens.push(Token::Constant);
                    i += 2;
                } else if i + 1 < chars.len() && chars[i + 1] == '>' {
                    tokens.push(Token::GreaterEqual);
                    i += 2;
                } else if i + 1 < chars.len() && chars[i + 1] == '<' {
                    tokens.push(Token::LessEqual);
                    i += 2;
                } else {
                    tokens.push(Token::Equal);
                    i += 1;
                }
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '.' {
                    i += 1;
                    let fraction_start = i;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == fraction_start {
                        return Err(("Expected digits after decimal point".into(), i - 1));
                    }
                }
                tokens.push(Token::Number(chars[start..i].iter().collect()));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let identifier = chars[start..i].iter().collect::<String>().to_ascii_lowercase();
                tokens.push(match identifier.as_str() {
                    "and" => Token::And,
                    "or" => Token::Or,
                    _ => Token::Identifier(identifier),
                });
            }
            other => return Err((format!("Unexpected character '{other}'"), i)),
        }
    }
    tokens.push(Token::End);
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_private_variable_declarations() {
        let program = parse("pvar first = 1; privatevar second = 2;").unwrap();
        assert!(matches!(unwrap_statement(&program.statements[0]), Statement::PrivateAssign { name, value: Expression::Number(1.0) } if name == "first"));
        assert!(matches!(unwrap_statement(&program.statements[1]), Statement::PrivateAssign { name, value: Expression::Number(2.0) } if name == "second"));
    }

    #[test]
    fn parses_case_insensitive_print_and_exit() {
        let program = parse("PRINT \"Hello\"; ExIt 3;").unwrap();
        assert_eq!(program.statements.len(), 2);
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Print(Expression::String(value)) if value == "Hello")
        );
        assert!(matches!(
            unwrap_statement(&program.statements[1]),
            Statement::Exit(Expression::Number(3.0))
        ));
    }
    #[test]
    fn parses_multiline_string_escape() {
        let program = parse("print \"one/n//ntwo\";").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Print(Expression::String(value)) if value == "one\n/ntwo")
        );
    }
    #[test]
    fn parses_multiline_comment() {
        let program =
            parse("# Ceescript test\nCompile with: csc.exe test.ces -o test.exe\n#\nprint \"ok\";")
                .unwrap();
        assert_eq!(program.statements.len(), 1);
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Print(Expression::String(value)) if value == "ok")
        );
    }
    #[test]
    fn parses_comparison_aliases_and_word_boolean_operators() {
        let program = parse("a = 1; b = 2; greater = a => b; less = a =< b; both = true and false; either = true or false;").unwrap();
        assert_eq!(program.statements.len(), 6);
    }

    #[test]
    fn ignores_minimessage_hex_tags_and_reports_lex_error_after_comments() {
        assert!(parse("text = \"<#73a7ff>foreground <##171d24>background\";").is_ok());
        let error = parse("# comment with punctuation. #\nprint 1.;").unwrap_err();
        assert!(error.starts_with("Line 2, column 8:"), "{error}");
    }

    #[test]
    fn parses_assignments_and_precedence() {
        let program = parse("amount = 2 + 3 * 4; limit == 20;").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Assign { name, constant: false, value: Expression::Binary { op: BinaryOp::Add, .. } } if name == "amount")
        );
        assert!(matches!(
            unwrap_statement(&program.statements[1]),
            Statement::Assign { constant: true, .. }
        ));
    }
    #[test]
    fn parses_all_file_operations_with_parentheses() {
        let program = parse("contents = file.read(\"notes.txt\"); file.create(\"new.txt\"); file.delete(\"old.txt\"); file.rename(\"a.txt\" \"b.txt\");").unwrap();
        assert!(matches!(
            unwrap_statement(&program.statements[0]),
            Statement::Assign {
                value: Expression::FileRead(_),
                ..
            }
        ));
        assert!(matches!(unwrap_statement(&program.statements[1]), Statement::FileCreate(_)));
        assert!(matches!(unwrap_statement(&program.statements[2]), Statement::FileDelete(_)));
        assert!(matches!(
            unwrap_statement(&program.statements[3]),
            Statement::FileRename { .. }
        ));
    }
    #[test]
    fn parses_file_write_overwrite_and_append() {
        let program = parse("file.write(\"notes.txt\" \"hello\" overwrite); file.write(\"notes.txt\" \"!\" append);").unwrap();
        assert!(matches!(
            unwrap_statement(&program.statements[0]),
            Statement::FileWrite {
                mode: WriteMode::Overwrite,
                ..
            }
        ));
        assert!(matches!(
            unwrap_statement(&program.statements[1]),
            Statement::FileWrite {
                mode: WriteMode::Append,
                ..
            }
        ));
    }
    #[test]
    fn parses_namespaced_runtime_calls_and_space_separated_arguments() {
        let program = parse("socket = net.tcp.connect(\"127.0.0.1\" 8080); delay = time.sleep(1000); argument = args.get(0); process.start(\"tool\");").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "net.tcp.connect" && arguments.len() == 2)
        );
        assert!(
            matches!(unwrap_statement(&program.statements[1]), Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "time.sleep" && arguments.len() == 1)
        );
        assert!(
            matches!(unwrap_statement(&program.statements[2]), Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "args.get" && arguments.len() == 1)
        );
        assert!(
            matches!(unwrap_statement(&program.statements[3]), Statement::Expression(Expression::Call { name, arguments }) if name == "process.start" && arguments.len() == 1)
        );
    }
    #[test]
    fn parses_function_declarations_aliases_returns_and_calls() {
        let program = parse("fn add a b { result = a + b; return result; exit; } func second { exit; } function third { exit; } function alias sum = add; answer = sum(5 10); greet \"Ceebug\"; sayHello;").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Function { name, parameters, body, .. } if name == "add" && parameters == &["a", "b"] && matches!(body.get(1).map(unwrap_statement), Some(Statement::Return(_))))
        );
        assert!(
            matches!(unwrap_statement(&program.statements[1]), Statement::Function { name, .. } if name == "second")
        );
        assert!(
            matches!(unwrap_statement(&program.statements[2]), Statement::Function { name, .. } if name == "third")
        );
        assert!(
            matches!(unwrap_statement(&program.statements[3]), Statement::FunctionAlias { alias, target } if alias == "sum" && target == "add")
        );
        assert!(
            matches!(unwrap_statement(&program.statements[4]), Statement::Assign { value: Expression::Call { name, arguments }, .. } if name == "sum" && arguments.len() == 2)
        );
        assert!(
            matches!(unwrap_statement(&program.statements[5]), Statement::Expression(Expression::Call { name, arguments }) if name == "greet" && arguments.len() == 1)
        );
        assert!(
            matches!(unwrap_statement(&program.statements[6]), Statement::Expression(Expression::Call { name, arguments }) if name == "sayhello" && arguments.is_empty())
        );
    }

    #[test]
    fn parses_while_increment_compound_assignment_and_loop_control() {
        let program = parse(
            "count = 0; while count < 5 { count++; count += 1; if count = 3 { continue; } break; }",
        )
        .unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[1]), Statement::While { body, .. }
            if matches!(body.first().map(unwrap_statement), Some(Statement::Increment { name, amount }) if name == "count" && *amount == 1.0)
            && matches!(body.get(1).map(unwrap_statement), Some(Statement::CompoundAssign { name, op: BinaryOp::Add, .. }) if name == "count")
            && matches!(body.get(2).map(unwrap_statement), Some(Statement::If { then_branch, .. }) if matches!(then_branch.first().map(unwrap_statement), Some(Statement::Continue)))
            && matches!(body.get(3).map(unwrap_statement), Some(Statement::Break)))
        );
    }

    #[test]
    fn parses_decrement_and_compound_subtraction() {
        let program = parse("count--; count -= 2;").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Increment { amount, .. } if *amount == -1.0)
        );
        assert!(matches!(
            unwrap_statement(&program.statements[1]),
            Statement::CompoundAssign {
                op: BinaryOp::Subtract,
                ..
            }
        ));
    }

    #[test]
    fn reports_line_and_column_for_parser_errors() {
        let error = parse("print \"ok\";\ncount++\n}").unwrap_err();
        assert!(error.starts_with("Line 3, column 1:"), "{error}");
    }

    #[test]
    fn rejects_reserved_words_as_variable_names() {
        let error = parse("if = 3;").unwrap_err();
        assert!(error.contains("Reserved keyword 'if'"), "{error}");
    }

    #[test]
    fn parses_colons_and_hash_characters_inside_string_literals() {
        let program = parse("prompt = \"Enter text: # not a comment\"; print prompt;").unwrap();
        assert!(matches!(
            unwrap_statement(&program.statements[0]),
            Statement::Assign { value: Expression::String(value), .. }
                if value == "Enter text: # not a comment"
        ));
    }

    #[test]
    fn parses_decimal_literals() {
        let program = parse("radius = 2.5;").unwrap();
        assert!(
            matches!(unwrap_statement(&program.statements[0]), Statement::Assign { value: Expression::Number(value), .. } if *value == 2.5)
        );
    }
}