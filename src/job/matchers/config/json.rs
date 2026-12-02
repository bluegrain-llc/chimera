use anyhow::{Context, Result, bail, ensure};

/// Normalize the JSON extensions accepted by Newtonsoft without changing field
/// order. Values are still decoded and validated by serde and the contracts.
pub(super) fn normalize(bytes: &[u8]) -> Result<String> {
    let text = crate::utils::text::decode_stream_text(bytes);
    let chars: Vec<char> = text.chars().collect();
    let mut cursor = 0;
    let mut output = String::new();
    while cursor < chars.len() {
        if trivia(&chars, &mut cursor)? {
            output.push(' ');
            continue;
        }
        let character = chars[cursor];
        cursor += 1;
        match character {
            '"' | '\'' => output.push_str(&quoted(&chars, &mut cursor, character)?),
            ',' => {
                let mut next = cursor;
                while trivia(&chars, &mut next)? {}
                if !matches!(chars.get(next), Some(']' | '}')) {
                    output.push(',');
                }
            }
            '{' | '}' | '[' | ']' | ':' => output.push(character),
            _ => {
                let start = cursor - 1;
                while chars.get(cursor).is_some_and(|character| {
                    !character.is_whitespace()
                        && !matches!(
                            character,
                            ',' | ':' | '{' | '}' | '[' | ']' | '/' | '"' | '\''
                        )
                }) {
                    cursor += 1;
                }
                let token: String = chars[start..cursor].iter().collect();
                let mut next = cursor;
                while trivia(&chars, &mut next)? {}
                if chars.get(next) == Some(&':') {
                    ensure!(
                        token.chars().all(|character| character.is_alphanumeric()
                            || matches!(character, '_' | '$')),
                        "invalid unquoted matcher property"
                    );
                    output.push_str(&serde_json::to_string(&token)?);
                } else {
                    output.push_str(&token);
                }
            }
        }
    }
    if output.trim().is_empty() {
        return Ok("null".into());
    }
    Ok(output)
}

fn trivia(chars: &[char], cursor: &mut usize) -> Result<bool> {
    match (chars.get(*cursor), chars.get(*cursor + 1)) {
        (Some(character), _) if character.is_whitespace() => {
            *cursor += 1;
            Ok(true)
        }
        (Some('/'), Some('/')) => {
            *cursor += 2;
            while chars
                .get(*cursor)
                .is_some_and(|character| !matches!(character, '\r' | '\n'))
            {
                *cursor += 1;
            }
            Ok(true)
        }
        (Some('/'), Some('*')) => {
            *cursor += 2;
            while *cursor + 1 < chars.len() {
                if chars[*cursor] == '*' && chars[*cursor + 1] == '/' {
                    *cursor += 2;
                    return Ok(true);
                }
                *cursor += 1;
            }
            bail!("unterminated matcher configuration comment")
        }
        _ => Ok(false),
    }
}

fn quoted(chars: &[char], cursor: &mut usize, quote: char) -> Result<String> {
    let mut result = String::from("\"");
    while let Some(character) = chars.get(*cursor).copied() {
        *cursor += 1;
        if character == quote {
            result.push('"');
            return Ok(result);
        }
        match character {
            '\\' => {
                let escape = *chars
                    .get(*cursor)
                    .context("incomplete matcher string escape")?;
                *cursor += 1;
                if escape == '\'' {
                    result.push('\'');
                } else {
                    result.push('\\');
                    result.push(escape);
                }
            }
            '"' => result.push_str("\\\""),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            character if u32::from(character) < 32 => {
                result.push_str(&format!("\\u{:04x}", u32::from(character)))
            }
            character => result.push(character),
        }
    }
    bail!("unterminated matcher configuration string")
}
