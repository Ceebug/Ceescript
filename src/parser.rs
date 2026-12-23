#[derive(Debug)]
pub struct Program {
    pub statements: Vec<Statement>,
}

#[derive(Debug)]
pub enum Statement {
    Print(String),
    Exit(i32),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Identifier(String),
    Number(String),
    String(String),
    Semicolon,
    End,
}

pub fn parse(source: &str) -> Result<Program, String> {
    let tokens = lex(source)?;
    let mut cursor = 0;
    let mut statements = Vec::new();

    while !matches!(tokens.get(cursor), Some(Token::End) | None) {
        let keyword = match tokens.get(cursor) {
            Some(Token::Identifier(name)) => name.as_str(),
            _ => return Err(format!("Expected a statement at token {}", cursor + 1)),
        };
        cursor += 1;

        match keyword {
            "print" => {
                let value = match tokens.get(cursor) {
                    Some(Token::String(value)) => value.clone(),
                    _ => {
                        return Err(
                            "This compiler milestone supports print with a string literal".into(),
                        );
                    }
                };
                cursor += 1;
                expect_semicolon(&tokens, &mut cursor)?;
                statements.push(Statement::Print(value));
            }
            "exit" | "exitapp" => {
                let code = match tokens.get(cursor) {
                    Some(Token::Number(value)) => {
                        cursor += 1;
                        value
                            .parse::<i32>()
                            .map_err(|_| format!("Invalid exit code: {value}"))?
                    }
                    _ => 0,
                };
                expect_semicolon(&tokens, &mut cursor)?;
                statements.push(Statement::Exit(code));
                break;
            }
            other => {
                return Err(format!(
                    "Unsupported statement '{other}' in this compiler milestone"
                ));
            }
        }
    }

    Ok(Program { statements })
}

fn expect_semicolon(tokens: &[Token], cursor: &mut usize) -> Result<(), String> {
    match tokens.get(*cursor) {
        Some(Token::Semicolon) => {
            *cursor += 1;
            Ok(())
        }
        _ => Err("Expected ';' after statement".into()),
    }
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            c if c.is_whitespace() => i += 1,
            '#' => {
                i += 1;
                while i < chars.len() && chars[i] != '#' {
                    i += 1;
                }
                if i == chars.len() {
                    return Err("Unterminated # comment".into());
                }
                i += 1;
            }
            '"' => {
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
                    return Err("Unterminated string literal".into());
                }
                tokens.push(Token::String(value));
            }
            ';' => {
                tokens.push(Token::Semicolon);
                i += 1;
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                tokens.push(Token::Number(chars[start..i].iter().collect()));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let name: String = chars[start..i].iter().collect();
                tokens.push(Token::Identifier(name.to_ascii_lowercase()));
            }
            other => return Err(format!("Unexpected character '{other}'")),
        }
    }

    tokens.push(Token::End);
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_print_and_exit_case_insensitively() {
        let program = parse("PRINT \"Hello\"; ExIt 3;").unwrap();
        assert_eq!(program.statements.len(), 2);
        assert!(matches!(&program.statements[0], Statement::Print(value) if value == "Hello"));
        assert!(matches!(&program.statements[1], Statement::Exit(3)));
    }

    #[test]
    fn parses_multiline_string_escape() {
        let program = parse("print \"one/n//ntwo\";").unwrap();
        assert!(matches!(&program.statements[0], Statement::Print(value) if value == "one\n/ntwo"));
    }

    #[test]
    fn parses_multiline_comment() {
        let program = parse("# start\ncomment # print \"ok\";").unwrap();
        assert_eq!(program.statements.len(), 1);
    }

    #[test]
    fn exit_stops_parsing_following_statements() {
        let program = parse("exit 4; print \"unreachable\";").unwrap();
        assert_eq!(program.statements.len(), 1);
    }
}