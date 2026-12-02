use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::expression::{ExprContext, resolve_expression};
use super::schema::ActionsEnvironment;

/// Environment URLs use the runner's string template evaluation: primitive
/// expression results become strings, while collections fail finalization.
/// An absent/null declaration differs from an expression yielding an empty URL.
pub(super) fn evaluate_environment_url(
    environment: Option<&ActionsEnvironment>,
    context: &ExprContext<'_>,
) -> Result<Option<String>> {
    let Some(url) = environment.and_then(|environment| environment.url.as_ref()) else {
        return Ok(None);
    };
    let kind = url.get("type").and_then(Value::as_u64).unwrap_or(0);
    if url.is_null() || kind == 7 {
        return Ok(None);
    }
    let value = match url {
        // The token converter also represents StringToken directly as a JSON
        // string or omits its default type=0. Never evaluate literal contents.
        Value::String(value) => value.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Number(_) => resolve_expression(&format!("${{{{ {url} }}}}"), context)?,
        Value::Object(_) => match kind {
            0 => url
                .get("lit")
                .and_then(Value::as_str)
                .context("invalid literal environment.url")?
                .to_string(),
            3 => {
                let expression = url
                    .get("expr")
                    .and_then(Value::as_str)
                    .context("invalid environment.url expression")?;
                resolve_expression(&format!("${{{{ {expression} }}}}"), context)?
            }
            5 => url
                .get("bool")
                .and_then(Value::as_bool)
                .context("invalid boolean environment.url")?
                .to_string(),
            6 => {
                let number = url
                    .get("num")
                    .and_then(Value::as_number)
                    .context("invalid numeric environment.url")?;
                resolve_expression(&format!("${{{{ {number} }}}}"), context)?
            }
            _ => bail!("environment.url must be a string"),
        },
        _ => bail!("environment.url must be a string"),
    };
    Ok(Some(value))
}
