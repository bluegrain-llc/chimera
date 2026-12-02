use super::*;

#[test]
fn culture_selection_uses_job_value_then_process_locale_precedence() {
    let environment = |key: &str| match key {
        "LC_ALL" => Some("fr_FR.UTF-8".into()),
        "LC_MESSAGES" => Some("de_DE.UTF-8".into()),
        "LANG" => Some("ja_JP.UTF-8".into()),
        _ => None,
    };
    assert_eq!(culture_name(Some("sv-SE"), environment), "sv-SE");
    assert_eq!(culture_name(Some(""), environment), "und");
    assert_eq!(culture_name(None, environment), "fr-FR");
    assert_eq!(
        culture_name(None, |key| if key == "LANG" {
            Some("en_US.UTF-8".into())
        } else {
            None
        }),
        "en-US"
    );
    for value in ["C", "C.UTF-8", "POSIX", ""] {
        assert_eq!(culture_name(Some(value), |_| None), "und");
    }
}

#[test]
fn root_collation_matches_canonical_and_ignorable_path_duplicates_without_folding_case() {
    let comparison = PathComparison::new(Some("")).unwrap();
    assert!(comparison.equals("/café", "/cafe\u{301}"));
    assert!(comparison.equals("/ab", "/a\u{ad}b"));
    assert!(comparison.equals("/ab", "/a\u{200b}b"));
    assert!(!comparison.equals("/A", "/a"));
    assert!(!comparison.equals("/a b", "/ab"));
}
