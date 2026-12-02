use super::*;
use base64::Engine;

static SERIAL: Mutex<()> = Mutex::new(());
use std::io;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn capture(json: bool, emit: impl FnOnce()) -> String {
    let buffer = Buffer::default();
    let writer = buffer.clone();
    if json {
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .json()
            .with_writer(move || writer.clone())
            .event_format(Formatter::new(
                tracing_subscriber::fmt::format().json().without_time(),
                true,
            ))
            .finish();
        tracing::subscriber::with_default(subscriber, emit);
    } else {
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .event_format(Formatter::new(
                tracing_subscriber::fmt::format().without_time(),
                false,
            ))
            .finish();
        tracing::subscriber::with_default(subscriber, emit);
    }
    String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
}

#[test]
fn diagnostic_registration_masks_current_encodings_and_releases_the_job() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let masks = SecretMasker::new(["diagnostic-value-8173"]);
    let registration = register(masks.clone());
    let encoded = base64::engine::general_purpose::STANDARD.encode("diagnostic-value-8173");
    masks.add("diagnostic-later-9528");

    let hidden = capture(
        false,
        || tracing::info!(value = %encoded, later = "diagnostic-later-9528", "diagnostic fixture"),
    );
    drop(registration);
    let released = capture(false, || tracing::info!("diagnostic-value-8173"));

    assert!(!hidden.contains(&encoded) && !hidden.contains("diagnostic-later-9528"));
    assert!(hidden.contains("***"));
    assert!(released.contains("diagnostic-value-8173"));
}

#[test]
fn overlapping_secrets_in_concurrent_jobs_are_merged_before_replacement() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _first = register(SecretMasker::new(["diagnostic-overlap-ABC"]));
    let _second = register(SecretMasker::new(["ABC-ending-9217"]));

    let output = capture(false, || {
        tracing::info!("pre diagnostic-overlap-ABC-ending-9217 post")
    });

    assert!(output.contains("pre *** post"), "{output}");
}

#[test]
fn json_diagnostics_mask_values_before_serializing_and_preserve_valid_json() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let masks = SecretMasker::new(["diagnostic-quoted-\"-5271"]);
    masks.add_regex("credential-[a-z]+").unwrap();
    let _registration = register(masks);

    let output = capture(true, || {
        tracing::error!(
            raw = "diagnostic-quoted-\"-5271",
            regex = "credential-secret",
            number = 123,
            "json diagnostic fixture"
        )
    });

    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["fields"]["raw"], "***");
    assert_eq!(value["fields"]["regex"], "***");
    assert_eq!(value["fields"]["number"], 123);
    assert!(!output.contains("diagnostic-quoted") && !output.contains("credential-secret"));
}

#[test]
fn json_masks_crossing_field_boundaries_keep_redacted_text_without_leaking_tails() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let masks = SecretMasker::new(["diagnostic-cross-start"]);
    masks
        .add_regex("\"diagnostic-cross-start.*tail-secret-1927")
        .unwrap();
    let _registration = register(masks);

    let output = capture(true, || {
        tracing::warn!(
            first = "diagnostic-cross-start",
            second = "tail-secret-1927",
            "cross-field fixture"
        )
    });

    let value: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(value["redacted"], true);
    assert!(!output.contains("diagnostic-cross-start") && !output.contains("tail-secret-1927"));
    assert!(output.contains("***"));
}
