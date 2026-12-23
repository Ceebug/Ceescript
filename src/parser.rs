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
    Exit(Expression),
    Return(Expression),
    Function {
        name: String,
        parameters: Vec<String>,
        body: Vec<Statement>,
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
    UnaryMinus(Box<Expression>),
    Binary {
        left: Box<Expression>,
        op: BinaryOp,
        right: Box<Expression>,
    },
}

#[derive(Debug, Clone, Copy)]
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
    let tokens = lex(source).map_err(|error| locate_lex_error(source, error))?;
    let positions = token_positions(source);
    let mut parser = Parser {
        tokens,
        positions,
        cursor: 0,
    };
    let result: Result<Program, String> = (|| {
        let mut statements = Vec::new();
        while !matches!(parser.peek(), Token::End) {
            let statement = parser.statement()?;
            let ends_program = matches!(statement, Statement::Exit(_));
            statements.push(statement);
            if ends_program {
                break;
            }
        }
        Ok(Program { statements })
    })();
    result.map_err(|error| {
        let (line, column) = parser
            .positions
            .get(parser.cursor)
            .copied()
            .or_else(|| parser.positions.last().copied())
            .unwrap_or((1, 1));
        format!("Line {line}, column {column}: {error}")
    })
}

struct Parser {
    tokens: Vec<Token>,
    positions: Vec<(usize, usize)>,
    cursor: usize,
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
            "fn" | "func" | "function" => self.function_statement(),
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
                Ok(Statement::Exit(code))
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
  