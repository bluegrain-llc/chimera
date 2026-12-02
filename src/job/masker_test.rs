use super::*;

#[test]
fn matches_native_encoders_registrations_and_masking() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/secret_masker_native.json"
    ))
    .unwrap();
    let names = [
        "Base64StringEscape",
        "Base64StringEscapeShift1",
        "Base64StringEscapeShift2",
        "CommandLineArgumentEscape",
        "ExpressionStringEscape",
        "JsonStringEscape",
        "UriDataEscape",
        "XmlDataEscape",
        "TrimDoubleQuotes",
        "PowerShellPreAmpersandEscape",
        "PowerShellPostAmpersandEscape",
    ];
    for case in fixture["cases"].as_array().unwrap() {
        let input = &case["input"];
        let masker = SecretMasker::with_culture(input["culture"].as_str().unwrap_or_default());
        let mut error = false;
        let strings = |key: &str| input[key].as_array().cloned().unwrap_or_default();
        for (index, value) in strings("values").iter().enumerate() {
            let value = value.as_str().unwrap();
            masker.add(value);
            if case["expected"]["ok"] == true {
                for (name, encoded) in names.iter().zip(encoders::values(value)) {
                    assert_eq!(
                        serde_json::json!(encoded),
                        case["expected"]["result"]["encoded"][index][name],
                        "{} encoder {name}",
                        case["name"]
                    );
                }
            }
        }
        for pattern in strings("regexes") {
            error |= masker.add_regex(pattern.as_str().unwrap()).is_err();
        }
        if let Some(job) = input.get("job") {
            let manifest = serde_json::from_value(job.clone()).unwrap();
            error |= masker.add_manifest(&manifest).is_err();
        }
        for value in strings("dynamic") {
            masker.add_multiline(value.as_str().unwrap());
        }
        assert_eq!(
            !error, case["expected"]["ok"],
            "{} registration",
            case["name"]
        );
        if error {
            continue;
        }
        let observed: Vec<_> = strings("texts")
            .iter()
            .map(|text| masker.mask(text.as_str().unwrap()))
            .collect();
        assert_eq!(
            serde_json::json!(observed),
            case["expected"]["result"]["masked"],
            "{} masking",
            case["name"]
        );
    }
}

#[test]
fn masks_a_registered_secret() {
    let masker = SecretMasker::new(["hunter2"]);

    let masked = masker.mask("password is hunter2!");

    assert_eq!(masked, "password is ***!");
}

#[test]
fn masks_the_longer_of_two_overlapping_secrets_whole() {
    let masker = SecretMasker::new(["abc123", "abc123XYZ"]);

    let masked = masker.mask("token=abc123XYZ");

    assert_eq!(masked, "token=***");
}

#[test]
fn masks_each_line_of_a_multiline_secret() {
    let key = "-----BEGIN KEY-----\nMIIEvQIBADANBgkq\nhkiG9w0BAQEFAASC\n-----END KEY-----";
    let masker = SecretMasker::new([key]);

    let masked = masker.mask("  hkiG9w0BAQEFAASC");

    assert_eq!(masked, "  ***");
}

#[test]
fn ignores_blank_secrets() {
    let masker = SecretMasker::new(["", "  \n "]);

    let masked = masker.mask("nothing to hide");

    assert_eq!(masked, "nothing to hide");
}

#[test]
fn values_added_through_a_clone_are_shared() {
    let masker = SecretMasker::default();
    let clone = masker.clone();

    clone.add("late-secret");

    assert_eq!(masker.mask("late-secret"), "***");
}

#[test]
fn reveals_secret_only_when_text_contains_one() {
    let masker = SecretMasker::new(["s3cr3t"]);

    assert!(masker.reveals_secret("prefix-s3cr3t"));
    assert!(!masker.reveals_secret("harmless"));
}

#[test]
fn output_filtering_uses_the_native_masked_value_comparison() {
    let masker = SecretMasker::new(["***"]);
    assert!(!masker.reveals_secret("***"));
    masker.add_regex("(?=x)").unwrap();
    assert_eq!(masker.mask("x"), "***x");
    assert!(masker.reveals_secret("x"));
}

#[test]
fn a_regex_execution_failure_suppresses_the_entire_line() {
    let masker = SecretMasker::default();
    masker.add_regex("^(a+)+$").unwrap();
    let text = format!("{}!", "a".repeat(64));
    assert_eq!(masker.mask(&text), "***");
}

#[test]
fn literal_search_uses_utf16_boundaries_and_retains_overlapping_occurrences() {
    let masker = SecretMasker::default();
    masker.add("\u{0100}");
    assert_eq!(masker.mask("\u{0001}\u{0101}"), "\u{0001}\u{0101}");
    assert_eq!(
        masker.mask("\u{0001}\u{0101}\u{0100}"),
        "\u{0001}\u{0101}***"
    );
    masker.add("aba");
    assert_eq!(masker.mask("ababa"), "***");
}
