use super::parser::Expr;
use super::value::Value;

enum Segment {
    Text(String),
    Argument(usize, String),
}

pub(crate) fn format(
    args: &[Expr],
    mut evaluate: impl FnMut(&Expr) -> Result<Value, String>,
) -> Result<Value, String> {
    let Some(template) = args.first() else {
        return Err("format() requires at least 1 argument".into());
    };
    let template = evaluate(template)?.to_display();
    let chars: Vec<char> = template.chars().collect();
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if matches!(ch, '{' | '}') && chars.get(index + 1) == Some(&ch) {
            text.push(ch);
            index += 2;
            continue;
        }
        if ch == '}' {
            return Err("format(): invalid format string".into());
        }
        if ch != '{' {
            text.push(ch);
            index += 1;
            continue;
        }
        segments.push(Segment::Text(std::mem::take(&mut text)));
        index += 1;
        let start = index;
        while chars.get(index).is_some_and(char::is_ascii_digit) {
            index += 1;
        }
        let number: String = chars[start..index].iter().collect();
        let argument = number
            .parse::<u8>()
            .map_err(|_| "format(): invalid argument index")? as usize;
        if argument >= args.len() - 1 {
            return Err("format(): argument index is out of range".into());
        }
        let mut specifiers = String::new();
        if chars.get(index) == Some(&':') {
            index += 1;
            loop {
                match (chars.get(index), chars.get(index + 1)) {
                    (Some('}'), Some('}')) => {
                        specifiers.push('}');
                        index += 2;
                    }
                    (Some('}'), _) => break,
                    (Some(ch), _) => {
                        specifiers.push(*ch);
                        index += 1;
                    }
                    _ => return Err("format(): invalid format string".into()),
                }
            }
        }
        if chars.get(index) != Some(&'}') {
            return Err("format(): invalid format string".into());
        }
        index += 1;
        segments.push(Segment::Argument(argument, specifiers));
    }
    segments.push(Segment::Text(text));
    // Arguments are lazy and cached. Unused arguments must not be evaluated, and
    // inserted braces are data rather than another pass through the formatter.
    let mut cache = vec![None; args.len() - 1];
    let mut result = String::new();
    for segment in segments {
        match segment {
            Segment::Text(text) => result.push_str(&text),
            Segment::Argument(index, specifiers) => {
                let value = match &cache[index] {
                    Some(value) => value,
                    None => cache[index].insert(evaluate(&args[index + 1])?.to_display()),
                };
                if !specifiers.is_empty() {
                    return Err("format(): format specifiers are not supported".into());
                }
                result.push_str(value);
            }
        }
    }
    Ok(Value::String(result))
}
