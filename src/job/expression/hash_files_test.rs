use super::*;

const A: &str = "bf5d3affb73efd2ec6c36ad3112dd933efed63c4e1cbffcfa88e2759c144f2d8";
const AB: &str = "e5a01fee14e0ed5c48714f22180f25ad8365b53f9779f79dc4a3d7e93963f94a";
const BA: &str = "18d79cb747ea174c59f3a3b41768672526d56fecc58360a99d283d0f9b0a3cc0";

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, value) in [
        ("a.txt", "a"),
        ("b.txt", "b"),
        ("exclude.txt", "exclude"),
        ("empty.txt", ""),
        (".hidden", "dot"),
        ("UPPER.TXT", "upper"),
        ("dir/inner.txt", "inner"),
        ("dir/deep/data", "deep"),
        ("literal[.txt", "bracket"),
        ("literal*.txt", "star"),
    ] {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value).unwrap();
    }
    dir
}

fn hash(dir: &Path, patterns: &[&str]) -> Result<String, String> {
    calculate(
        dir.to_str().unwrap(),
        &patterns
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>(),
    )
}

#[test]
fn file_boundaries_and_large_files_have_independently_derived_digests() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("first"), "ab").unwrap();
    fs::write(dir.path().join("second"), "c").unwrap();
    assert_eq!(
        hash(dir.path(), &["first", "second"]).unwrap(),
        "115323e562c4a4fdf7ceacedca660dc4bbe1389dab9323aad08440907c7426d0"
    );
    fs::write(dir.path().join("first"), "a").unwrap();
    fs::write(dir.path().join("second"), "bc").unwrap();
    assert_eq!(
        hash(dir.path(), &["first", "second"]).unwrap(),
        "fa19a6c0df56998a0e234d9f4e324b43cd2b6101f7df6b8ecb0a162af63270a0"
    );
    fs::write(dir.path().join("large"), vec![b'x'; 131_073]).unwrap();
    assert_eq!(
        hash(dir.path(), &["large"]).unwrap(),
        "b401c7d4fc2c6672efde9e06c9ce351439a8b9a6657ddf10595850593dc951c3"
    );
}

#[test]
fn character_classes_follow_reference_escaping_and_literal_search_roots() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), "a").unwrap();
    fs::write(dir.path().join("]"), "b").unwrap();
    fs::write(dir.path().join("[z-a].txt"), "a").unwrap();
    assert_eq!(hash(dir.path(), &[r"[a\]]"]).unwrap(), BA);
    assert_eq!(hash(dir.path(), &["[z-a].txt"]).unwrap(), A);
    for pattern in ["[]a]", "[]]", "[!]]"] {
        assert_eq!(hash(dir.path(), &[pattern]).unwrap(), "", "{pattern}");
    }
}

#[test]
fn question_marks_count_utf16_units() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("𐀀"), "a").unwrap();
    assert_eq!(hash(dir.path(), &["?"]).unwrap(), "");
    assert_eq!(hash(dir.path(), &["??"]).unwrap(), A);
    assert_eq!(hash(dir.path(), &["𐀀"]).unwrap(), A);
    assert_eq!(hash(dir.path(), &["[𐀀]"]).unwrap(), "");
}

#[test]
fn pattern_whitespace_and_escaped_dot_paths_match_the_toolkit() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a"), "a").unwrap();
    fs::write(dir.path().join("b"), "b").unwrap();
    assert_eq!(hash(dir.path(), &["\u{feff}a"]).unwrap(), A);
    assert_eq!(hash(dir.path(), &["\u{85}a"]).unwrap(), "");
    assert_eq!(hash(dir.path(), &["a\n\u{feff}b"]).unwrap(), AB);
    assert_eq!(hash(dir.path(), &[r"\./a/**"]).unwrap(), A);
    assert_eq!(hash(dir.path(), &["[.]/a/**"]).unwrap(), "");
    assert!(hash(dir.path(), &[r"\./a"]).is_err());
}

#[cfg(unix)]
#[test]
fn fifo_reads_wait_for_data_and_stop_at_the_hashing_deadline() {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pipe");
    let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    let writer = std::thread::spawn(move || {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .write_all(b"a")
            .unwrap();
    });
    let value = calculate_with_timeout(
        dir.path().to_str().unwrap(),
        &["pipe".into()],
        Duration::from_secs(2),
    )
    .unwrap();
    writer.join().unwrap();
    assert_eq!(value, A);
    let started = Instant::now();
    assert!(
        calculate_with_timeout(
            dir.path().to_str().unwrap(),
            &["pipe".into()],
            Duration::from_millis(30)
        )
        .unwrap_err()
        .contains("exceeded")
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn magical_segments_and_globstars_treat_leading_newlines_like_minimatch() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("\nfile"), "a").unwrap();
    assert_eq!(hash(dir.path(), &["*"]).unwrap(), "");
    assert_eq!(hash(dir.path(), &["**"]).unwrap(), A);
}

#[cfg(unix)]
#[test]
fn directory_entries_use_nodes_utf8_filename_conversion() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(std::ffi::OsStr::from_bytes(b"bad\xff")),
        "ignored",
    )
    .unwrap();
    assert!(hash(dir.path(), &["*"]).is_err());
    assert_eq!(
        hash(dir.path(), &["--follow-symbolic-links", "*"]).unwrap(),
        ""
    );
    fs::write(dir.path().join("bad�"), "a").unwrap();
    assert_eq!(
        hash(dir.path(), &["*"]).unwrap(),
        "251a262291b87cb3c93a6ed71865da1f2c090c3d0196661a8f4a705b65836f71"
    );
}

#[test]
fn matches_pinned_helper_digests_and_pattern_order() {
    let dir = fixture();
    // Values captured from v2.338.2's hashFiles helper and independently checked
    // with Python hashlib over the individual binary SHA-256 digests.
    for (patterns, expected) in [
        (vec!["a.txt"], A),
        (vec!["a.txt", "b.txt"], AB),
        (vec!["b.txt", "a.txt"], BA),
        (vec!["a.txt", "a.txt"], A),
        (
            vec!["*.txt"],
            "c0a80a3e2090011934e8a60c65b27379fca5589cc4abd563484941683560abbe",
        ),
        (
            vec!["*.txt", "!exclude.txt"],
            "6326d8b7454d96447975b8440b5d0c651bbc00771f079148f9cb68a9dd5f9a50",
        ),
        (
            vec!["*.txt", "!a.txt", "a.txt"],
            "c0a80a3e2090011934e8a60c65b27379fca5589cc4abd563484941683560abbe",
        ),
        (
            vec!["!a.txt", "*.txt"],
            "c0a80a3e2090011934e8a60c65b27379fca5589cc4abd563484941683560abbe",
        ),
        (
            vec!["dir"],
            "58e68b1f98bf0d059180f5af8b801ec7550f9c2b50725b6c52c16cbe0135213e",
        ),
        (
            vec!["dir/"],
            "58e68b1f98bf0d059180f5af8b801ec7550f9c2b50725b6c52c16cbe0135213e",
        ),
        (
            vec!["dir/inner.txt", "dir"],
            "58e68b1f98bf0d059180f5af8b801ec7550f9c2b50725b6c52c16cbe0135213e",
        ),
        (
            vec!["dir/**"],
            "58e68b1f98bf0d059180f5af8b801ec7550f9c2b50725b6c52c16cbe0135213e",
        ),
        (
            vec![".*"],
            "81e9c1613351aa85b0736b2478de180a40035a5ae6c89235c8e3fee2c0148f97",
        ),
        (
            vec!["literal[.txt"],
            "7745a7d0b0124f9c11b869b291c917dc8a19ee090a7b227877affe538a308f46",
        ),
        (
            vec![r"literal\*.txt"],
            "71e751ecd59a96d028afa95f046a1a9d5b894f13fe2a37ddc99242c846bc0548",
        ),
        (vec!["[ab].txt"], AB),
        (vec!["a.txt/"], ""),
        (vec!["missing"], ""),
        (vec!["[abc"], ""),
        (vec!["[z-a].txt"], ""),
        (vec!["!*.txt"], ""),
        (vec!["# comment\n a.txt \n!exclude.txt\n"], A),
        (vec!["--follow-symbolic-links"], ""),
    ] {
        assert_eq!(
            hash(dir.path(), &patterns).unwrap(),
            expected,
            "{patterns:?}"
        );
    }
}

#[test]
fn absolute_paths_and_workspace_metacharacters_remain_literal() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work[space]*?");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("a.txt"), "a").unwrap();
    fs::write(root.path().join("outside"), "outside").unwrap();
    assert_eq!(hash(&workspace, &["./a.txt"]).unwrap(), A);
    assert_eq!(
        hash(&workspace, &[root.path().join("outside").to_str().unwrap()]).unwrap(),
        ""
    );
    for pattern in [
        "../outside",
        "dir/../a.txt",
        "dir/./a.txt",
        "!",
        "--unknown",
    ] {
        assert!(hash(&workspace, &[pattern]).is_err(), "{pattern}");
    }
    let dir = fixture();
    assert_eq!(
        hash(dir.path(), &[dir.path().join("a.txt").to_str().unwrap()]).unwrap(),
        A
    );
}

#[cfg(unix)]
#[test]
fn file_links_follow_targets_and_directory_links_require_the_option() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    fs::write(root.path().join("outside"), "a").unwrap();
    fs::create_dir(workspace.join("dir")).unwrap();
    fs::write(workspace.join("dir/a.txt"), "a").unwrap();
    symlink("../outside", workspace.join("file-link")).unwrap();
    symlink("dir", workspace.join("dir-link")).unwrap();
    symlink(".", workspace.join("dir/cycle")).unwrap();
    assert_eq!(hash(&workspace, &["file-link"]).unwrap(), A);
    assert_eq!(hash(&workspace, &["dir-link"]).unwrap(), "");
    assert_eq!(
        hash(&workspace, &["--follow-symbolic-links", "dir-link"]).unwrap(),
        A
    );
    symlink("missing", workspace.join("broken")).unwrap();
    assert!(hash(&workspace, &["broken"]).is_err());
    assert_eq!(
        hash(&workspace, &["--follow-symbolic-links", "broken"]).unwrap(),
        ""
    );
    assert_eq!(hash(&workspace, &["a.*"]).unwrap(), "");
}

#[cfg(unix)]
#[test]
fn unreadable_matching_files_fail_and_unmatched_directories_are_not_opened() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = fixture();
    fs::set_permissions(dir.path().join("b.txt"), fs::Permissions::from_mode(0o0)).unwrap();
    assert!(hash(dir.path(), &["b.txt"]).is_err());
    assert_eq!(hash(dir.path(), &["a.txt"]).unwrap(), A);
    fs::set_permissions(dir.path().join("dir"), fs::Permissions::from_mode(0o0)).unwrap();
    assert_eq!(hash(dir.path(), &["a.txt"]).unwrap(), A);
    assert!(hash(dir.path(), &["dir"]).is_err());
    fs::set_permissions(dir.path().join("dir"), fs::Permissions::from_mode(0o700)).unwrap();
}
