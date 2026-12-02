use super::*;

#[test]
fn matches_compiled_native_runner_regex_vectors() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/matcher_regex_native.json"
    ))
    .unwrap();
    assert_eq!(fixture["runtime"], ".NET 8.0.33");
    let mut mismatches = Vec::new();
    for case in fixture["cases"].as_array().unwrap() {
        let pattern = case["pattern"].as_str().unwrap();
        let line = case["line"].as_str().unwrap();
        let expected = &case["expected"];
        let actual = PatternRegex::new(pattern);
        if expected["ok"] == false {
            if actual.is_ok() {
                mismatches.push(format!("accepted native-invalid pattern {pattern:?}"));
            }
            continue;
        }
        let result = actual.and_then(|regex| regex.captures(line));
        let value = match result {
            Ok(captures) => serde_json::json!({"matched":captures.is_some(),"groups":captures}),
            Err(error) => serde_json::json!({"error":format!("{error:#}")}),
        };
        if value != expected["result"] {
            mismatches.push(format!(
                "{pattern:?} {line:?}: actual={value} native={}",
                expected["result"]
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} native mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
