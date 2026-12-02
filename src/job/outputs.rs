use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::expression::{ExprContext, resolve_expression, resolve_template};

/// Evaluate the whole declaration before publishing any values. An invalid
/// expression must not leave a partially published output mapping.
pub(super) fn evaluate_job_outputs(
    declaration: Option<&Value>,
    context: &ExprContext<'_>,
) -> Result<HashMap<String, String>> {
    let Some(declaration) = declaration.filter(|value| !value.is_null()) else {
        return Ok(HashMap::new());
    };
    if declaration.get("type").and_then(Value::as_u64) == Some(7) {
        return Ok(HashMap::new());
    }
    if let Some(kind) = declaration.get("type").and_then(Value::as_u64)
        && kind != 2
    {
        bail!("job outputs must be a mapping");
    }

    let mut outputs = HashMap::<String, String>::new();
    let mut insert = |name: String, value: &Value| -> Result<()> {
        let value = evaluate_value(value, context)?;
        // The reference runner's output dictionary is case insensitive and
        // retains the first spelling when a later declaration replaces a value.
        let key = outputs
            .keys()
            .find(|key| key.eq_ignore_ascii_case(&name))
            .cloned()
            .unwrap_or(name);
        outputs.insert(key, value);
        Ok(())
    };

    if declaration.get("type").and_then(Value::as_u64) == Some(2) {
        let entries = declaration
            .get("map")
            .and_then(Value::as_array)
            .context("job outputs mapping has no entries")?;
        for entry in entries {
            let key = entry.get("Key").or_else(|| entry.get("key"));
            let key = key.context("job output has no name")?;
            let name = key
                .as_str()
                .or_else(|| {
                    (key.get("type").and_then(Value::as_u64) == Some(0))
                        .then(|| key.get("lit").and_then(Value::as_str))
                        .flatten()
                })
                .context("job output name must be a literal string")?;
            let value = entry
                .get("Value")
                .or_else(|| entry.get("value"))
                .context("job output has no value")?;
            insert(name.to_string(), value)?;
        }
    } else {
        let mapping = declaration
            .as_object()
            .context("job outputs must be a mapping")?;
        for (name, value) in mapping {
            insert(name.clone(), value)?;
        }
    }
    Ok(outputs)
}

fn evaluate_value(value: &Value, context: &ExprContext<'_>) -> Result<String> {
    match value {
        Value::String(template) => resolve_template(template, context),
        Value::Null => Ok(String::new()),
        Value::Bool(_) | Value::Number(_) => Ok(value.to_string()),
        Value::Object(token) => match token.get("type").and_then(Value::as_u64) {
            // A literal containing expression-looking text must stay literal.
            Some(0) => Ok(token
                .get("lit")
                .and_then(Value::as_str)
                .context("invalid literal job output")?
                .to_string()),
            Some(1) => token
                .get("seq")
                .and_then(Value::as_array)
                .context("invalid job output template sequence")?
                .iter()
                .map(|part| evaluate_value(part, context))
                .collect(),
            Some(3) => {
                let expression = token
                    .get("expr")
                    .and_then(Value::as_str)
                    .context("invalid job output expression")?;
                resolve_expression(&format!("${{{{ {expression} }}}}"), context)
            }
            Some(5) => Ok(token
                .get("bool")
                .and_then(Value::as_bool)
                .context("invalid boolean job output")?
                .to_string()),
            Some(6) => Ok(token
                .get("num")
                .and_then(Value::as_number)
                .context("invalid numeric job output")?
                .to_string()),
            Some(7) => Ok(String::new()),
            _ => bail!("unsupported job output template token"),
        },
        Value::Array(_) => bail!("job output value must be a string"),
    }
}
