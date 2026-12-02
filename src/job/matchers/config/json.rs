use anyhow::{Context, Result, bail, ensure};

/// Normalize the JSON extensions accepted by Newtonsoft without changing field
/// order. Values are still decoded and validated by serde and the contracts.
pub(super) fn normalize(bytes: &[u8]) -> Result<String> {
    let text = decode(bytes);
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

fn decode(bytes: &[u8]) -> String {
    if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe, 0, 0]) {
        return utf32(bytes, true);
    }
    if let Some(bytes) = bytes.strip_prefix(&[0, 0, 0xfe, 0xff]) {
        return utf32(bytes, false);
    }
    for (bom, little) in [([0xff, 0xfe], true), ([0xfe, 0xff], false)] {
        if let Some(bytes) = bytes.strip_prefix(&bom) {
            let mut units: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    if little {
                        u16::from_le_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_be_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            if !bytes.len().is_multiple_of(2) {
                units.push(0xfffd);
            }
            return String::from_utf16_lossy(&units);
        }
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}

fn utf32(bytes: &[u8], little: bool) -> String {
    let mut value: String = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| {
            let bytes = [chunk[0], chunk[1], chunk[2], chunk[3]];
            let value = if little {
                u32::from_le_bytes(bytes)
            } else {
                u32::from_be_bytes(bytes)
            };
            char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER)
        })
        .collect();
    if !bytes.len().is_multiple_of(4) {
        value.push(char::REPLACEMENT_CHARACTER);
    }
    value
}
