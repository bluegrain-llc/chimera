use std::collections::HashMap;
use std::fmt;
use std::sync::{OnceLock, RwLock};

use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::FmtContext;
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::registry::LookupSpan;
use uuid::Uuid;

use crate::job::masker::{SecretMasker, mask_diagnostics};

static ACTIVE: OnceLock<RwLock<HashMap<Uuid, SecretMasker>>> = OnceLock::new();

fn active() -> &'static RwLock<HashMap<Uuid, SecretMasker>> {
    ACTIVE.get_or_init(RwLock::default)
}

pub(crate) struct Registration(Uuid);

pub(crate) fn register(masks: SecretMasker) -> Registration {
    let id = Uuid::new_v4();
    active()
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id, masks);
    Registration(id)
}

impl Drop for Registration {
    fn drop(&mut self) {
        active()
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.0);
    }
}

pub(crate) struct Formatter<F> {
    inner: F,
    json: bool,
}

impl<F> Formatter<F> {
    pub(crate) fn new(inner: F, json: bool) -> Self {
        Self { inner, json }
    }
}

impl<S, N, F> FormatEvent<S, N> for Formatter<F>
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> FormatFields<'writer> + 'static,
    F: FormatEvent<S, N>,
{
    fn format_event(
        &self,
        context: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut text = String::new();
        self.inner
            .format_event(context, Writer::new(&mut text), event)?;
        let masks: Vec<_> = active()
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        if masks.is_empty() {
            return writer.write_str(&text);
        }
        let masked = match mask_diagnostics(&text, &masks) {
            Ok(masked) => masked,
            Err(_) => {
                return writer.write_str(if self.json {
                    "{\"level\":\"ERROR\",\"fields\":{\"message\":\"Secret redaction failed; event suppressed\"}}\n"
                } else { "Secret redaction failed; event suppressed\n" });
            }
        };
        if self.json {
            // Masks may span JSON syntax. Keep the redacted text as a message
            // when it no longer forms a structured event.
            let mut value = serde_json::from_str::<serde_json::Value>(&masked).unwrap_or_else(|_| {
                serde_json::json!({"level":event.metadata().level().as_str(), "fields":{"message":masked.trim_end()}, "redacted":true})
            });
            if redact_json(&mut value, &masks).is_err() {
                return writer.write_str("{\"level\":\"ERROR\",\"fields\":{\"message\":\"Secret redaction failed; event suppressed\"}}\n");
            }
            writer.write_str(&value.to_string())?;
            writer.write_char('\n')
        } else {
            writer.write_str(&masked)
        }
    }
}

fn redact_json(value: &mut serde_json::Value, masks: &[SecretMasker]) -> anyhow::Result<()> {
    match value {
        serde_json::Value::String(text) => *text = mask_diagnostics(text, masks)?,
        serde_json::Value::Array(values) => {
            for value in values {
                redact_json(value, masks)?;
            }
        }
        serde_json::Value::Object(values) => {
            let original = std::mem::take(values);
            for (key, mut value) in original {
                redact_json(&mut value, masks)?;
                values.insert(mask_diagnostics(&key, masks)?, value);
            }
        }
        _ => {
            let text = value.to_string();
            let masked = mask_diagnostics(&text, masks)?;
            if text != masked {
                *value = serde_json::Value::String(masked);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "diagnostics_test.rs"]
mod diagnostics_test;
