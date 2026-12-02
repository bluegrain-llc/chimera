use super::*;
use base64::Engine;
use sha2::{Digest, Sha256};

#[test]
fn skips_missing_empty_and_directory_paths() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("summary");
    let masks = SecretMasker::default();
    assert_eq!(prepare(&file, &masks).unwrap(), None);
    std::fs::write(&file, "").unwrap();
    assert_eq!(prepare(&file, &masks).unwrap(), None);
    assert_eq!(prepare(directory.path(), &masks).unwrap(), None);
}

#[test]
fn snapshots_normalized_masked_content_independently_from_later_writes() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("summary");
    let masks = SecretMasker::default();
    masks.add("sensitive-marker");
    std::fs::write(&file, "# Title\r\nsensitive-marker\rlast line").unwrap();

    let frozen = prepare(&file, &masks).unwrap().unwrap();
    std::fs::write(&file, "replaced").unwrap();

    assert_eq!(frozen, b"# Title\n***\nlast line\n");
    assert_eq!(prepare(&file, &masks).unwrap().unwrap(), b"replaced\n");
}

#[test]
fn applies_the_limit_to_raw_bytes_before_secret_scrubbing() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("summary");
    let masks = SecretMasker::default();
    let content = "a".repeat(SIZE_LIMIT as usize);
    masks.add(&content);
    std::fs::write(&file, &content).unwrap();
    assert_eq!(prepare(&file, &masks).unwrap().unwrap(), b"***\n");

    std::fs::write(&file, format!("{content}a")).unwrap();
    assert!(
        matches!(prepare(&file, &masks), Err(SummaryError::TooLarge(size)) if size == SIZE_LIMIT + 1)
    );
}

#[test]
fn decodes_boms_replaces_invalid_input_and_preserves_empty_lines() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("summary");
    let masks = SecretMasker::default();
    for (bytes, expected) in [
        (vec![0xff, 0xfe, b'x', 0, 13, 0, 10, 0, 10, 0], "x\n\n"),
        (vec![0xef, 0xbb, 0xbf, 0xff], "�\n"),
        (vec![0xef, 0xbb, 0xbf], ""),
    ] {
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(
            prepare(&file, &masks).unwrap().unwrap(),
            expected.as_bytes()
        );
    }
}

#[test]
fn reports_scrubbed_file_processing_failures() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("summary");
    std::fs::write(&file, "content").unwrap();
    std::fs::create_dir(directory.path().join("summary-scrubbed")).unwrap();

    assert!(matches!(
        prepare(&file, &SecretMasker::default()),
        Err(SummaryError::Processing(_))
    ));
}

#[test]
fn matches_the_actual_runner_summary_processor_fixtures() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/summary_file_native.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("summary");
        let masks = SecretMasker::default();
        if let Some(values) = case["masks"].as_array() {
            for value in values {
                masks.add(value.as_str().unwrap());
            }
        }
        if let Some(patterns) = case["regexes"].as_array() {
            for pattern in patterns {
                masks.add_regex(pattern.as_str().unwrap()).unwrap();
            }
        }
        let bytes = if let Some(bytes) = case["bytes"].as_str() {
            base64::engine::general_purpose::STANDARD
                .decode(bytes)
                .unwrap()
        } else if case.get("repeat").is_some() {
            case["repeat"]["text"]
                .as_str()
                .unwrap()
                .repeat(case["repeat"]["count"].as_u64().unwrap() as usize)
                .into_bytes()
        } else {
            case["text"].as_str().unwrap().as_bytes().to_vec()
        };
        match case["mode"].as_str() {
            Some("missing") => {}
            Some("directory") => std::fs::create_dir(&file).unwrap(),
            mode => {
                std::fs::write(&file, bytes).unwrap();
                if mode == Some("scrubbed-directory") {
                    std::fs::create_dir(directory.path().join("summary-scrubbed")).unwrap();
                }
            }
        }
        let expected = &case["expected"];
        assert!(
            expected["result"].is_null(),
            "native processor changed result: {}",
            case["name"]
        );
        let result = prepare(&file, &masks);
        if !expected["issues"].as_array().unwrap().is_empty() {
            let error = result.unwrap_err();
            match error {
                SummaryError::TooLarge(_) => assert_eq!(
                    error.to_string(),
                    expected["issues"][0]["message"].as_str().unwrap()
                ),
                SummaryError::Processing(_) => assert_eq!(case["mode"], "scrubbed-directory"),
            }
        } else if expected["queued"].as_array().unwrap().is_empty() {
            assert_eq!(result.unwrap(), None, "{}", case["name"]);
        } else {
            let bytes = result.unwrap().unwrap();
            assert_eq!(
                bytes.len() as u64,
                expected["queued"][0]["length"].as_u64().unwrap(),
                "{}",
                case["name"]
            );
            assert_eq!(
                format!("{:x}", Sha256::digest(&bytes)),
                expected["queued"][0]["sha256"].as_str().unwrap(),
                "{}",
                case["name"]
            );
        }
    }
}
