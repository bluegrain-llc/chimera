use super::*;
use base64::Engine;
use serde_json::Value;

#[test]
fn matches_actual_runner_assignments_partial_results_and_errors() {
    let fixtures: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/env_file_native.json")).unwrap();
    let mut count = 0;
    for case in fixtures["cases"].as_array().unwrap() {
        if case.get("mode").is_some() {
            continue;
        }
        let bytes = case["bytes"]
            .as_str()
            .map(|bytes| {
                base64::engine::general_purpose::STANDARD
                    .decode(bytes)
                    .unwrap()
            })
            .unwrap_or_else(|| case["text"].as_str().unwrap().as_bytes().to_vec());
        let text = crate::utils::text::decode_stream_text(&bytes);
        let mut parser = Pairs::new(text);
        let mut pairs = Vec::new();
        let mut error = None;
        for item in parser.by_ref() {
            match item {
                Ok((key, value)) => pairs.push(serde_json::json!({"key":key,"value":value})),
                Err(value) => error = Some(value.to_string()),
            }
        }
        assert_eq!(
            serde_json::json!(pairs),
            case["expected"]["pairs"],
            "{}",
            case["name"]
        );
        assert_eq!(
            serde_json::json!(error),
            case["expected"]["error"],
            "{}",
            case["name"]
        );
        assert!(parser.next().is_none());
        count += 1;
    }
    assert_eq!(count, 43);
}
