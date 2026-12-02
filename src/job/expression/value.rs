use std::cmp::Ordering;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum Value {
    String(String),
    Number(f64),
    Bool(bool),
    Null,
    Array(Arc<Vec<Value>>),
    Object(Arc<Object>),
}

#[derive(Debug)]
pub(crate) struct Object {
    pub entries: Vec<(String, Value)>,
    pub case_sensitive: bool,
}

// Deserialize directly rather than through serde_json::Value's sorted map: the
// reference fromJSON/toJSON round trip preserves the original property order.
impl<'de> serde::Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;
        impl<'de> serde::de::Visitor<'de> for ValueVisitor {
            type Value = Value;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a JSON value")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Value, E> {
                Ok(Value::Bool(value))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Value, E> {
                Ok(Value::Number(value as f64))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Value, E> {
                Ok(Value::Number(value as f64))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Value, E> {
                Ok(Value::Number(value))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Value, E> {
                Ok(Value::String(value.into()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(Value::array(values))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Value, A::Error> {
                let mut entries: Vec<(String, Value)> = Vec::new();
                while let Some((key, value)) = map.next_entry()? {
                    if let Some((_, old)) = entries.iter_mut().find(|(name, _)| name == &key) {
                        *old = value;
                    } else {
                        entries.push((key, value));
                    }
                }
                Ok(Value::object(entries))
            }
        }
        deserializer.deserialize_any(ValueVisitor)
    }
}

impl Value {
    pub(crate) fn array(items: Vec<Value>) -> Self {
        Self::Array(Arc::new(items))
    }

    pub(crate) fn object(entries: Vec<(String, Value)>) -> Self {
        Self::object_with_case(entries, false)
    }

    pub(crate) fn object_with_case(entries: Vec<(String, Value)>, case_sensitive: bool) -> Self {
        Self::Object(Arc::new(Object {
            entries,
            case_sensitive,
        }))
    }

    pub(crate) fn is_primitive(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Object(_))
    }

    pub(crate) fn is_truthy(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::String(value) => !value.is_empty(),
            Self::Number(value) => *value != 0.0 && !value.is_nan(),
            Self::Null => false,
            Self::Array(_) | Self::Object(_) => true,
        }
    }

    pub(crate) fn to_display(&self) -> String {
        match self {
            Self::String(value) => value.clone(),
            Self::Number(value) => number_string(*value),
            Self::Bool(value) => value.to_string(),
            Self::Null => String::new(),
            Self::Array(_) => "Array".into(),
            Self::Object(_) => "Object".into(),
        }
    }

    pub(crate) fn number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(value) => {
                if *value {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Number(value) => *value,
            Self::String(value) => parse_number(value),
            _ => f64::NAN,
        }
    }

    pub(crate) fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::String(left), Self::String(right)) => Some(ordinal_ignore_case(left, right)),
            (Self::Bool(left), Self::Bool(right)) => Some(left.cmp(right)),
            (Self::Null, Self::Null) => None,
            (Self::Array(_), _)
            | (Self::Object(_), _)
            | (_, Self::Array(_))
            | (_, Self::Object(_)) => None,
            _ => self.number().partial_cmp(&other.number()),
        }
    }

    pub(crate) fn json_text(&self) -> String {
        fn write(value: &Value, depth: usize) -> String {
            let indent = "  ".repeat(depth + 1);
            let close_indent = "  ".repeat(depth);
            match value {
                Value::Array(items) if !items.is_empty() => {
                    let parts: Vec<_> = items
                        .iter()
                        .map(|v| format!("{indent}{}", write(v, depth + 1)))
                        .collect();
                    format!("[\n{}\n{close_indent}]", parts.join(",\n"))
                }
                Value::Array(_) => "[]".into(),
                Value::Object(object) if !object.entries.is_empty() => {
                    let parts: Vec<_> = object
                        .entries
                        .iter()
                        .map(|(key, val)| {
                            let key = serde_json::Value::String(key.clone()).to_string();
                            format!("{indent}{key}: {}", write(val, depth + 1))
                        })
                        .collect();
                    format!("{{\n{}\n{close_indent}}}", parts.join(",\n"))
                }
                Value::Object(_) => "{}".into(),
                Value::String(value) => serde_json::Value::String(value.clone()).to_string(),
                Value::Null => "null".into(),
                _ => value.to_display(),
            }
        }
        write(self, 0)
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(left), Self::Bool(right)) => left == right,
            (Self::Number(left), Self::Number(right)) => left == right,
            (Self::String(left), Self::String(right)) => ordinal_ignore_case(left, right).is_eq(),
            (Self::Array(left), Self::Array(right)) => Arc::ptr_eq(left, right),
            (Self::Object(left), Self::Object(right)) => Arc::ptr_eq(left, right),
            (Self::Array(_) | Self::Object(_), _) | (_, Self::Array(_) | Self::Object(_)) => false,
            _ => self.number() == other.number(),
        }
    }
}

pub(crate) fn ordinal_key(value: &str) -> Vec<u32> {
    value
        .chars()
        .map(|ch| {
            // Rust exposes full casing. These Greek characters have a distinct
            // Unicode simple-uppercase mapping instead of the full expansion.
            // UnicodeData.txt simple uppercase field (Unicode 15.0.0).
            match ch {
                '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' => {
                    return ch as u32 + 8;
                }
                '\u{1fb3}' | '\u{1fc3}' | '\u{1ff3}' => return ch as u32 + 9,
                _ => {}
            }
            let mut upper = ch.to_uppercase();
            let first = upper.next().unwrap_or(ch);
            let folded = if upper.next().is_none() && (ch.is_ascii() || !first.is_ascii()) {
                first
            } else {
                ch
            };
            // .NET's ICU ordinal comparer orders valid surrogate pairs after BMP
            // characters, then compares the folded Unicode scalar values.
            folded as u32
        })
        .collect()
}

pub(crate) fn ordinal_ignore_case(left: &str, right: &str) -> Ordering {
    ordinal_key(left).cmp(&ordinal_key(right))
}

/// Mirrors ExpressionUtility.ParseNumber, including its signed 32-bit radix values.
pub(crate) fn parse_number(value: &str) -> f64 {
    let text = value.trim();
    if text.is_empty() {
        return 0.0;
    }
    if let Some(digits) = text
        .strip_prefix("0x")
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return u32::from_str_radix(digits, 16)
            .map(|n| (n as i32) as f64)
            .unwrap_or(f64::NAN);
    }
    if let Some(digits) = text
        .strip_prefix("0o")
        .filter(|s| !s.is_empty() && s.chars().all(|c| ('0'..='7').contains(&c)))
    {
        return u32::from_str_radix(digits, 8)
            .map(|n| (n as i32) as f64)
            .unwrap_or(f64::NAN);
    }
    if text.eq_ignore_ascii_case("nan") {
        return f64::NAN;
    }
    if text.eq_ignore_ascii_case("infinity") || text.eq_ignore_ascii_case("+infinity") {
        return f64::INFINITY;
    }
    if text.eq_ignore_ascii_case("-infinity") {
        return f64::NEG_INFINITY;
    }
    if !text
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
    {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

/// The reference runner uses the invariant G15 representation.
fn number_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value == f64::INFINITY {
        return "Infinity".into();
    }
    if value == f64::NEG_INFINITY {
        return "-Infinity".into();
    }
    let scientific = format!("{value:.14e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return value.to_string();
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    if !(-4..15).contains(&exponent) {
        return format!(
            "{mantissa}E{}{:02}",
            if exponent >= 0 { "+" } else { "-" },
            exponent.abs()
        );
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let digits = mantissa.trim_start_matches('-').replace('.', "");
    let position = exponent + 1;
    if position <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-position) as usize))
    } else if position as usize >= digits.len() {
        format!(
            "{sign}{digits}{}",
            "0".repeat(position as usize - digits.len())
        )
    } else {
        let (whole, fraction) = digits.split_at(position as usize);
        format!("{sign}{whole}.{fraction}")
    }
}
