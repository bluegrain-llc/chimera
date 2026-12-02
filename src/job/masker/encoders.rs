use base64::Engine;
use base64::engine::general_purpose::STANDARD;

pub(super) fn values(value: &str) -> [Vec<u16>; 11] {
    let units: Vec<u16> = value.encode_utf16().collect();
    let encoded = |value: String| value.encode_utf16().collect();
    [
        encoded(STANDARD.encode(value.as_bytes())),
        encoded(shifted_base64(value, 1)),
        encoded(shifted_base64(value, 2)),
        encoded(value.replace('"', "\\\"")),
        encoded(value.replace('\'', "''")),
        encoded(json_escape(value)),
        encoded(uri_escape(value)),
        encoded(xml_escape(value)),
        if units.len() > 8 && units.first() == Some(&34) && units.last() == Some(&34) {
            units[1..units.len() - 1].to_vec()
        } else {
            Vec::new()
        },
        powershell_section(&units, false),
        powershell_section(&units, true),
    ]
}

fn shifted_base64(value: &str, shift: usize) -> String {
    let bytes = value.as_bytes();
    STANDARD.encode(if bytes.len() > shift {
        &bytes[shift..]
    } else {
        bytes
    })
}

fn json_escape(value: &str) -> String {
    let mut result = String::new();
    const HEX: &[u8] = b"0123456789abcdef";
    for character in value.chars() {
        match character {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\u{8}' => result.push_str("\\b"),
            '\u{c}' => result.push_str("\\f"),
            '\t' => result.push_str("\\t"),
            '\r' => result.push_str("\\r"),
            '\n' => result.push_str("\\n"),
            character
                if character < ' ' || matches!(character, '\u{85}' | '\u{2028}' | '\u{2029}') =>
            {
                result.push_str("\\u");
                let unit = u32::from(character);
                for shift in [12, 8, 4, 0] {
                    result.push(char::from(HEX[((unit >> shift) & 15) as usize]));
                }
            }
            character => result.push(character),
        }
    }
    result
}

fn uri_escape(value: &str) -> String {
    let mut result = String::new();
    const HEX: &[u8] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            result.push(char::from(byte));
        } else {
            result.push('%');
            result.push(char::from(HEX[usize::from(byte >> 4)]));
            result.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    result
}

fn xml_escape(value: &str) -> String {
    let mut result = String::new();
    for character in value.chars() {
        match character {
            '<' => result.push_str("&lt;"),
            '>' => result.push_str("&gt;"),
            '&' => result.push_str("&amp;"),
            '\'' => result.push_str("&apos;"),
            '"' => result.push_str("&quot;"),
            character => result.push(character),
        }
    }
    result
}

fn powershell_section(units: &[u16], after: bool) -> Vec<u16> {
    let section = if let Some(index) = units.windows(2).position(|pair| pair == [38, 43]) {
        if after {
            units.get(index + 3..).unwrap_or_default()
        } else {
            &units[..index + 2]
        }
    } else if let Some(index) = units.iter().rposition(|unit| *unit == 38) {
        if after {
            &units[index + 1..]
        } else {
            &units[..index + 1]
        }
    } else {
        &[]
    };
    if section.len() >= 6 {
        section.to_vec()
    } else {
        Vec::new()
    }
}
