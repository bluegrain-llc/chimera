mod json;

use std::fmt;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Number, Value};

/// Newtonsoft matches members without case and accepts primitive conversions.
/// Preserve source order while folding keys so the last duplicate still wins.
struct ConfigValue(Value);

impl<'de> Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ConfigVisitor;
        impl<'de> Visitor<'de> for ConfigVisitor {
            type Value = ConfigValue;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a matcher configuration value")
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(ConfigValue(Value::Null))
            }
            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ConfigValue(Value::Bool(value)))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ConfigValue(value.into()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(ConfigValue(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Number::from_f64(value)
                    .map(|value| ConfigValue(Value::Number(value)))
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ConfigValue(Value::String(value.into())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(ConfigValue(value)) = access.next_element()? {
                    values.push(value);
                }
                Ok(ConfigValue(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some((key, ConfigValue(value))) =
                    access.next_entry::<String, ConfigValue>()?
                {
                    values.insert(key.to_ascii_lowercase(), value);
                }
                Ok(ConfigValue(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(ConfigVisitor)
    }
}

pub(super) fn load<T: serde::de::DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    let bytes =
        std::fs::read(file).with_context(|| format!("reading matcher file {}", file.display()))?;
    let text = json::normalize(&bytes)?;
    let ConfigValue(mut value) = serde_json::from_str(&text)?;
    normalize(&mut value, Contract::File)?;
    Ok(serde_json::from_value(value)?)
}

#[derive(Clone, Copy)]
enum Contract {
    File,
    Matcher,
    Pattern,
}

fn normalize(value: &mut Value, contract: Contract) -> Result<()> {
    let Value::Object(values) = value else {
        return Ok(());
    };
    for (key, value) in values {
        match (contract, key.as_str()) {
            (Contract::File, "problemmatcher") | (Contract::Matcher, "pattern") => {
                if value.is_null() {
                    *value = Value::Array(Vec::new());
                }
                let next = if matches!(contract, Contract::File) {
                    Contract::Matcher
                } else {
                    Contract::Pattern
                };
                if let Value::Array(values) = value {
                    for value in values {
                        normalize(value, next)?;
                    }
                }
            }
            (Contract::Matcher, "owner" | "severity" | "frompath")
            | (Contract::Pattern, "regexp") => {
                if value.is_null() {
                    *value = Value::String(String::new());
                } else if value.is_boolean() || value.is_number() {
                    *value = Value::String(match value {
                        Value::Bool(true) => "True".into(),
                        Value::Bool(false) => "False".into(),
                        _ => value.to_string(),
                    });
                }
            }
            (
                Contract::Pattern,
                "file" | "line" | "column" | "code" | "message" | "frompath" | "severity",
            ) if !value.is_null() => {
                let number = match value {
                    Value::String(text) if text.trim().is_empty() => {
                        *value = Value::Null;
                        continue;
                    }
                    Value::String(text) => text
                        .trim()
                        .parse::<i32>()
                        .context("invalid matcher capture index")?,
                    Value::Number(number) => {
                        let number = number
                            .as_f64()
                            .context("invalid matcher capture index")?
                            .round_ties_even();
                        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number) {
                            bail!("matcher capture index out of range");
                        }
                        number as i32
                    }
                    _ => bail!("invalid matcher capture index"),
                };
                *value = Value::Number(number.into());
            }
            (Contract::Pattern, "loop") => {
                let boolean = match value {
                    Value::Bool(value) => *value,
                    Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
                    Value::String(text) if text.trim().eq_ignore_ascii_case("true") => true,
                    Value::String(text) if text.trim().eq_ignore_ascii_case("false") => false,
                    _ => bail!("invalid matcher loop flag"),
                };
                *value = Value::Bool(boolean);
            }
            _ => {}
        }
    }
    Ok(())
}
