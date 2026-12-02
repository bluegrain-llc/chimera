use super::*;

#[test]
fn selects_positive_invariant_timespans_with_native_precedence() {
    assert_eq!(
        matcher_timeout(Some("00:00:00.125"), Some("00:00:02")),
        Duration::from_millis(125)
    );
    assert_eq!(
        matcher_timeout(Some("invalid"), Some("00:00:02")),
        Duration::from_secs(2)
    );
    assert_eq!(
        matcher_timeout(Some("0"), Some("-00:00:02")),
        Duration::from_secs(1)
    );
    for (value, seconds) in [
        ("1", 86400),
        ("01:02", 3720),
        ("1.02:03:04", 93784),
        ("1:02:03:04", 93784),
    ] {
        assert_eq!(
            parse(value).unwrap(),
            Duration::from_secs(seconds),
            "{value}"
        );
    }
    for value in [
        "-1",
        "0",
        "00:60:00",
        "00:00:60",
        "00:00:00.12345678",
        "999999999999999999999999999999",
    ] {
        assert!(parse(value).is_none(), "{value}");
    }
}

#[test]
fn matches_native_positive_timeout_timespans() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/matcher_timeout_native.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let expected = case["expected"]["ticks"]
            .as_i64()
            .filter(|ticks| *ticks > 0)
            .map(|ticks| Duration::from_nanos(ticks as u64 * 100));
        assert_eq!(parse(case["value"].as_str().unwrap()), expected, "{case}");
    }
}
