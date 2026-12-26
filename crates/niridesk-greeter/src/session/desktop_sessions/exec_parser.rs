//! Spec-compliant FreeDesktop `.desktop` `Exec=` command parser.
//!
//! Handles double/single quoting, backslash escaping, `%%` literal percent decoding, and stripping
//! of FreeDesktop field codes (`%f`, `%F`, `%u`, `%U`, `%d`, `%D`, `%n`, `%N`, `%i`, `%c`, `%k`,
//! `%v`, `%m`) without losing intentional empty quoted arguments such as `""`.
//!
//! Zero-GTK module boundary: depends only on `std` and `thiserror`.
//!
//! - **Does NOT own**: `.desktop` INI parsing or directory scanning (`discovery.rs`).

use thiserror::Error;

/// Error returned when a `.desktop` `Exec=` line or `--session` override cannot be tokenized.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SessionParseError {
    #[error("unterminated quote in Exec command line: {0:?}")]
    UnterminatedQuote(String),

    #[error("Exec command line produced no executable arguments")]
    EmptyCommand,
}

const DESKTOP_FIELD_CODES: &[char] = &[
    'f', 'F', 'u', 'U', 'd', 'D', 'n', 'N', 'i', 'c', 'k', 'v', 'm',
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuoteState {
    None,
    Double,
    Single,
}

/// Parse a FreeDesktop `.desktop` `Exec=` command string into an `argv` vector:
/// - handles double quotes (`"..."`) with `\"`, `\\`, `\$`, `` \` `` unescaping,
/// - handles single quotes (`'...'`) literally,
/// - handles unquoted backslash escapes,
/// - converts `%%` into literal `%`,
/// - strips FreeDesktop field codes (`%f`, `%F`, `%u`, `%U`, `%i`, `%c`, `%k`, etc.).
pub fn parse_desktop_exec(input: &str) -> Result<Vec<String>, SessionParseError> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut token_had_quotes = false;
    let mut token_stripped_field_code = false;

    let mut chars = input.chars().peekable();
    let mut quote = QuoteState::None;

    while let Some(ch) = chars.next() {
        match quote {
            QuoteState::Double => match ch {
                '"' => {
                    quote = QuoteState::None;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        match next {
                            '"' | '\\' | '$' | '`' => current.push(next),
                            other => {
                                current.push('\\');
                                current.push(other);
                            }
                        }
                    } else {
                        return Err(SessionParseError::UnterminatedQuote(input.to_string()));
                    }
                }
                '%' => {
                    handle_percent_code(
                        &mut chars,
                        &mut current,
                        &mut token_stripped_field_code,
                    );
                }
                other => current.push(other),
            },
            QuoteState::Single => {
                if ch == '\'' {
                    quote = QuoteState::None;
                } else {
                    current.push(ch);
                }
            }
            QuoteState::None => match ch {
                c if c.is_whitespace() => {
                    if in_token {
                        push_parsed_token(
                            &mut args,
                            &mut current,
                            token_had_quotes,
                            token_stripped_field_code,
                        );
                        in_token = false;
                        token_had_quotes = false;
                        token_stripped_field_code = false;
                    }
                }
                '"' => {
                    quote = QuoteState::Double;
                    in_token = true;
                    token_had_quotes = true;
                }
                '\'' => {
                    quote = QuoteState::Single;
                    in_token = true;
                    token_had_quotes = true;
                }
                '\\' => {
                    in_token = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                }
                '%' => {
                    in_token = true;
                    handle_percent_code(
                        &mut chars,
                        &mut current,
                        &mut token_stripped_field_code,
                    );
                }
                other => {
                    in_token = true;
                    current.push(other);
                }
            },
        }
    }

    if quote != QuoteState::None {
        return Err(SessionParseError::UnterminatedQuote(input.to_string()));
    }

    if in_token {
        push_parsed_token(
            &mut args,
            &mut current,
            token_had_quotes,
            token_stripped_field_code,
        );
    }

    if args.is_empty() {
        return Err(SessionParseError::EmptyCommand);
    }

    Ok(args)
}

fn handle_percent_code(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    current: &mut String,
    stripped_flag: &mut bool,
) {
    match chars.peek().copied() {
        Some('%') => {
            chars.next();
            current.push('%');
        }
        Some(code) if DESKTOP_FIELD_CODES.contains(&code) => {
            chars.next();
            *stripped_flag = true;
        }
        _ => {
            current.push('%');
        }
    }
}

fn push_parsed_token(
    args: &mut Vec<String>,
    current: &mut String,
    had_quotes: bool,
    stripped_field_code: bool,
) {
    // Drop standalone empty tokens produced by stripping field codes like `%U`, while preserving
    // intentional empty quoted strings like `""`.
    if !current.is_empty() || (had_quotes && !stripped_field_code) {
        args.push(std::mem::take(current));
    } else {
        current.clear();
    }
}
