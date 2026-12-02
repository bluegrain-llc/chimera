use std::io::Write;
use std::path::{Path, PathBuf};

use super::*;

fn make_test_tarball(files: &[(&str, &str)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());

    for (path, content) in files {
        // Add a prefix component to simulate GitHub's tarball format
        let full_path = format!("owner-repo-abc123/{path}");
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, &full_path, content.as_bytes())
            .unwrap();
    }

    let tar_data = builder.into_inner().unwrap();

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar_data).unwrap();
    encoder.finish().unwrap()
}

fn service_manifest(server: &wiremock::MockServer) -> JobManifest {
    serde_json::from_value(serde_json::json!({
        "plan": {"planId": "plan", "jobId": "job", "scopeIdentifier": "scope", "planType": "build"},
        "variables": {"system.github.launch_endpoint": {"value": format!("{}/ignored/base", server.uri())}},
        "resources": {"endpoints": [{"name": "SystemVssConnection", "url": server.uri(),
            "authorization": {"scheme": "OAuth", "parameters": {"AccessToken": "runtime-token"}}}]}
    })).unwrap()
}

fn service_cache(server: &wiremock::MockServer, cache_dir: PathBuf) -> ActionCache {
    let mut cache = ActionCache::from_manifest(
        cache_dir,
        reqwest::Client::new(),
        &service_manifest(server),
        CancellationToken::new(),
    )
    .unwrap();
    cache.http.retry_delay = std::time::Duration::ZERO;
    cache
}

fn scoped_info(server: &wiremock::MockServer, token: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "actions/checkout", "version": "v4", "resolved_name": "canonical/private",
        "resolved_sha": NEW_COMMIT, "tar_url": format!("{}/scoped/archive?signature=signed-secret", server.uri()),
        "authentication": {"token": token, "expires_at": "2030-01-01T00:00:00Z"}
    })
}

async fn mount_resolution(server: &wiremock::MockServer, info: serde_json::Value) {
    use wiremock::matchers::{body_json, header, method, path};
    wiremock::Mock::given(method("POST"))
        .and(path("/actions/build/plan/jobs/job/runnerresolve/actions"))
        .and(header("authorization", "Bearer runtime-token"))
        .and(body_json(serde_json::json!({"actions": [{"action": "actions/checkout", "version": "v4", "path": null}]})))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"actions": {"actions/checkout@v4": info}})))
        .expect(1).mount(server).await;
}

#[tokio::test]
async fn launch_resolution_uses_runtime_auth_and_scoped_archive_credentials_once_per_job() {
    use wiremock::matchers::{header, method, path, query_param};
    let server = wiremock::MockServer::start().await;
    mount_resolution(&server, scoped_info(&server, "private-download-token")).await;
    wiremock::Mock::given(method("GET"))
        .and(path("/scoped/archive"))
        .and(query_param("signature", "signed-secret"))
        .and(header(
            "authorization",
            format!(
                "Basic {}",
                base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    "x-access-token:private-download-token"
                )
            ),
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_bytes(make_test_tarball(&[("action.yml", "name: private")])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = service_cache(&server, tmp.path().join("actions"));
    let masks = cache.secret_masker();
    for _ in 0..3 {
        let dir = cache
            .get_action(&remote("v4"), tmp.path(), "unrelated-github-token")
            .await
            .unwrap();
        assert_eq!(
            dir,
            tmp.path()
                .join("actions/canonical/private")
                .join(NEW_COMMIT)
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("action.yml")).unwrap(),
            "name: private"
        );
    }
    assert_eq!(masks.mask("private-download-token"), "***");
    assert_eq!(
        masks.mask(&base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "x-access-token:private-download-token"
        )),
        "***"
    );
    server.verify().await;
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn supplied_info_skips_resolution_and_preserves_subpaths_and_resolved_identity() {
    use wiremock::matchers::{header, method, path};
    let server = wiremock::MockServer::start().await;
    let mut manifest = service_manifest(&server);
    manifest.actions_download_infos = Some(serde_json::from_value(serde_json::json!({"actions": {"actions/checkout@v4": {
        "resolvedNameWithOwner": "canonical/private", "resolvedSha": NEW_COMMIT,
        "tarballUrl": format!("{}/supplied", server.uri()), "authentication": {"token": "scoped"}
    }}})).unwrap());
    wiremock::Mock::given(method("GET"))
        .and(path("/supplied"))
        .and(header(
            "authorization",
            "Basic eC1hY2Nlc3MtdG9rZW46c2NvcGVk",
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_bytes(make_test_tarball(&[("nested/action.yml", "name: nested")])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = ActionCache::from_manifest(
        tmp.path().join("actions"),
        reqwest::Client::new(),
        &manifest,
        CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(cache.secret_masker().mask("scoped"), "***");
    let source = ActionSource::remote("actions", "checkout", "v4", Some("nested")).unwrap();
    let dir = cache
        .get_action(&source, tmp.path(), "wrong-token")
        .await
        .unwrap();
    assert_eq!(
        dir,
        tmp.path()
            .join("actions/canonical/private")
            .join(NEW_COMMIT)
            .join("nested")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("action.yml")).unwrap(),
        "name: nested"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn missing_scoped_auth_uses_github_token_and_anonymous_downloads_omit_auth() {
    use wiremock::matchers::{method, path};
    for (scoped, fallback, expected) in [
        (
            None,
            "github-token",
            Some("Basic eC1hY2Nlc3MtdG9rZW46Z2l0aHViLXRva2Vu"),
        ),
        (Some(""), "", None),
    ] {
        let server = wiremock::MockServer::start().await;
        let mut info = scoped_info(&server, "unused");
        info["authentication"] = scoped
            .map(|token| serde_json::json!({"token": token}))
            .unwrap_or(serde_json::Value::Null);
        mount_resolution(&server, info).await;
        wiremock::Mock::given(method("GET"))
            .and(path("/scoped/archive"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_bytes(make_test_tarball(&[("action.yml", "ok")])),
            )
            .mount(&server)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        service_cache(&server, tmp.path().join("actions"))
            .get_action(&remote("v4"), tmp.path(), fallback)
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        let auth = requests[1]
            .headers
            .get("authorization")
            .and_then(|h| h.to_str().ok());
        assert_eq!(auth, expected);
    }
}

#[tokio::test]
async fn denied_resolution_does_not_bypass_policy_even_for_cached_commit_sha() {
    use wiremock::matchers::method;
    for status in [422, 429] {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        cached_action(tmp.path(), OLD_COMMIT, "cached");
        let error = service_cache(&server, tmp.path().into())
            .get_action(&remote(OLD_COMMIT), tmp.path(), "github-token")
            .await
            .unwrap_err();
        assert!(error.to_string().contains(&status.to_string()), "{error:#}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn resolution_retries_transient_failures_and_requires_requested_action() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wiremock::matchers::{method, path};
    let server = wiremock::MockServer::start().await;
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    wiremock::Mock::given(method("POST"))
        .and(path("/actions/build/plan/jobs/job/runnerresolve/actions"))
        .respond_with(move |_: &wiremock::Request| {
            if counter.fetch_add(1, Ordering::SeqCst) < 2 {
                wiremock::ResponseTemplate::new(503)
            } else {
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"actions": {}}))
            }
        })
        .expect(3)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let error = service_cache(&server, tmp.path().join("actions"))
        .get_action(&remote("v4"), tmp.path(), "token")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("omitted"), "{error:#}");
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(server.received_requests().await.unwrap().len(), 3);
}

#[tokio::test]
async fn denied_or_expired_archive_credentials_never_fall_back_or_cache_failure() {
    use wiremock::matchers::{method, path};
    for (status, attempts) in [(401, 3), (403, 1), (404, 1)] {
        let server = wiremock::MockServer::start().await;
        mount_resolution(&server, scoped_info(&server, "expired-private-token")).await;
        wiremock::Mock::given(method("GET"))
            .and(path("/scoped/archive"))
            .respond_with(wiremock::ResponseTemplate::new(status))
            .expect(attempts)
            .mount(&server)
            .await;
        let tmp = tempfile::tempdir().unwrap();
        let cache = service_cache(&server, tmp.path().join("actions"));
        let error = cache
            .get_action(&remote("v4"), tmp.path(), "github-token")
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(&status.to_string()), "{error}");
        for secret in ["expired-private-token", "signed-secret", "github-token"] {
            assert!(!error.contains(secret), "{error}");
        }
        assert!(
            !tmp.path()
                .join("actions/canonical/private")
                .join(NEW_COMMIT)
                .exists()
        );
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), attempts as usize + 1);
        for request in &requests[1..] {
            assert_eq!(
                request.headers["authorization"],
                "Basic eC1hY2Nlc3MtdG9rZW46ZXhwaXJlZC1wcml2YXRlLXRva2Vu"
            );
        }
    }
}

#[tokio::test]
async fn archive_retries_and_cross_host_redirect_strips_scoped_authorization() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wiremock::matchers::{method, path};
    let server = wiremock::MockServer::start().await;
    let target = wiremock::MockServer::start().await;
    mount_resolution(&server, scoped_info(&server, "scoped")).await;
    let counter = Arc::new(AtomicUsize::new(0));
    let count = counter.clone();
    let target_url = format!("{}/redirected", target.uri());
    wiremock::Mock::given(method("GET"))
        .and(path("/scoped/archive"))
        .respond_with(move |_: &wiremock::Request| {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                wiremock::ResponseTemplate::new(503)
            } else {
                wiremock::ResponseTemplate::new(302).insert_header("location", target_url.as_str())
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    wiremock::Mock::given(method("GET"))
        .and(path("/redirected"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_bytes(make_test_tarball(&[("action.yml", "redirected")])),
        )
        .expect(1)
        .mount(&target)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let dir = service_cache(&server, tmp.path().join("actions"))
        .get_action(&remote("v4"), tmp.path(), "wrong-token")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("action.yml")).unwrap(),
        "redirected"
    );
    assert!(
        !target.received_requests().await.unwrap()[0]
            .headers
            .contains_key("authorization")
    );
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn same_origin_redirect_also_clears_scoped_authorization() {
    use wiremock::matchers::{method, path};
    let server = wiremock::MockServer::start().await;
    mount_resolution(&server, scoped_info(&server, "scoped")).await;
    wiremock::Mock::given(method("GET"))
        .and(path("/scoped/archive"))
        .respond_with(
            wiremock::ResponseTemplate::new(302).insert_header("location", "/same-origin"),
        )
        .expect(1)
        .mount(&server)
        .await;
    wiremock::Mock::given(method("GET"))
        .and(path("/same-origin"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_bytes(make_test_tarball(&[("action.yml", "same-origin")])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    service_cache(&server, tmp.path().join("actions"))
        .get_action(&remote("v4"), tmp.path(), "token")
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(requests[1].headers.contains_key("authorization"));
    assert!(!requests[2].headers.contains_key("authorization"));
}

#[tokio::test]
async fn resolution_validates_identity_and_full_commit_before_using_cache() {
    for (repository, commit) in [
        ("../escape", NEW_COMMIT),
        ("owner/repo/extra", NEW_COMMIT),
        ("owner/repo", "v1"),
    ] {
        let server = wiremock::MockServer::start().await;
        let mut info = scoped_info(&server, "scoped");
        info["resolved_name"] = repository.into();
        info["resolved_sha"] = commit.into();
        mount_resolution(&server, info).await;
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            service_cache(&server, tmp.path().join("actions"))
                .get_action(&remote("v4"), tmp.path(), "token")
                .await
                .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn legacy_resolution_discovers_resource_and_uses_scoped_plan_route() {
    use wiremock::matchers::{body_json, header, method, path, query_param};
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(method("OPTIONS")).and(path("/_apis/"))
        .and(header("authorization", "Bearer runtime-token"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"value": [{
            "id": "27d7f831-88c1-4719-8ca1-6a061dad90eb", "area": "distributedtask", "resourceName": "actions",
            "routeTemplate": "{scopeIdentifier}/_apis/{area}/hubs/{hubName}/plans/{planId}/{resource}"
        }]}))).expect(1).mount(&server).await;
    let mut info = scoped_info(&server, "scoped");
    info["resolved_sha"] = OLD_COMMIT.into();
    wiremock::Mock::given(method("POST")).and(path("/scope/_apis/distributedtask/hubs/build/plans/plan/actions"))
        .and(query_param("jobId", "job")).and(query_param("api-version", "6.0-preview.1"))
        .and(header("authorization", "Bearer runtime-token"))
        .and(body_json(serde_json::json!({"actions": [{"nameWithOwner": "actions/checkout", "ref": "v4", "path": null}]})))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"actions": {"actions/checkout@v4": info}})))
        .expect(1).mount(&server).await;
    let tmp = tempfile::tempdir().unwrap();
    let mut manifest = service_manifest(&server);
    manifest.variables.clear();
    let action = tmp
        .path()
        .join("actions/canonical/private")
        .join(OLD_COMMIT);
    std::fs::create_dir_all(&action).unwrap();
    let cache = ActionCache::from_manifest(
        tmp.path().join("actions"),
        reqwest::Client::new(),
        &manifest,
        CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(
        cache
            .get_action(&remote("v4"), tmp.path(), "token")
            .await
            .unwrap(),
        action
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn launch_forwards_original_dependency_refs_for_policy_checks() {
    use wiremock::matchers::{body_json, method};
    let server = wiremock::MockServer::start().await;
    let mut manifest = service_manifest(&server);
    manifest.actions_dependencies = vec!["actions/checkout@main".into()];
    wiremock::Mock::given(method("POST"))
        .and(body_json(serde_json::json!({"actions": [{"action": "actions/checkout", "version": "v4", "path": null}],
            "actions_dependencies": ["actions/checkout@main"]})))
        .respond_with(wiremock::ResponseTemplate::new(422)).expect(1).mount(&server).await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = ActionCache::from_manifest(
        tmp.path().join("actions"),
        reqwest::Client::new(),
        &manifest,
        CancellationToken::new(),
    )
    .unwrap();
    assert!(
        cache
            .get_action(&remote("v4"), tmp.path(), "token")
            .await
            .unwrap_err()
            .to_string()
            .contains("422")
    );
    server.verify().await;
}

#[tokio::test]
async fn new_jobs_resolve_moving_refs_again_while_each_job_keeps_its_first_resolution() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let server = wiremock::MockServer::start().await;
    let mut old = scoped_info(&server, "scoped");
    old["resolved_sha"] = OLD_COMMIT.into();
    let new = scoped_info(&server, "scoped");
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(move |_: &wiremock::Request| {
            let info = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                old.clone()
            } else {
                new.clone()
            };
            wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"actions": {"actions/checkout@v4": info}}))
        })
        .expect(2)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    for commit in [OLD_COMMIT, NEW_COMMIT] {
        std::fs::create_dir_all(tmp.path().join("canonical/private").join(commit)).unwrap();
    }
    for commit in [OLD_COMMIT, NEW_COMMIT] {
        let job_cache = service_cache(&server, tmp.path().into());
        for _ in 0..3 {
            let dir = job_cache
                .get_action(&remote("v4"), tmp.path(), "token")
                .await
                .unwrap();
            assert_eq!(dir, tmp.path().join("canonical/private").join(commit));
        }
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn transport_errors_do_not_disclose_signed_urls() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let mut http = DownloadHttp::new(reqwest::Client::new());
    http.retry_delay = std::time::Duration::ZERO;
    let result = http
        .send(
            reqwest::Method::GET,
            http_url(&format!("http://{address}/archive?signature=signed-secret")).unwrap(),
            None,
            Some("Bearer private-token".into()),
            false,
        )
        .await
        .unwrap_err();
    let error = format!("{result:#}");
    assert!(error.contains("HTTP request failed"), "{error}");
    assert!(!error.contains("signed-secret"), "{error}");
    assert!(!error.contains("private-token"), "{error}");
}

#[tokio::test]
async fn cancellation_interrupts_in_flight_resolution() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(
            wiremock::ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(60)),
        )
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = service_cache(&server, tmp.path().join("actions"));
    let cancel = cache.http.cancel.clone();
    let source = remote("v4");
    let request = cache.get_action(&source, tmp.path(), "token");
    let stop = async {
        while server.received_requests().await.unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(request, stop)
    })
    .await
    .unwrap();
    assert!(result.unwrap_err().to_string().contains("cancelled"));
}

#[test]
fn codeload_bearer_feature_is_limited_to_codeload_urls() {
    let mut http = DownloadHttp::new(reqwest::Client::new());
    for url in [
        "https://codeload.github.com/owner/repo",
        "https://github.example/_codeload/archive",
    ] {
        let url = http_url(url).unwrap();
        assert!(
            http.archive_auth(&url, "token")
                .unwrap()
                .starts_with("Basic ")
        );
        http.bearer_for_codeload = true;
        assert_eq!(
            http.archive_auth(&url, "token").as_deref(),
            Some("Bearer token")
        );
        http.bearer_for_codeload = false;
    }
    http.bearer_for_codeload = true;
    assert!(
        http.archive_auth(
            &http_url("https://api.github.com/archive").unwrap(),
            "token"
        )
        .unwrap()
        .starts_with("Basic ")
    );
}

const OLD_COMMIT: &str = "1111111111111111111111111111111111111111";
const NEW_COMMIT: &str = "2222222222222222222222222222222222222222";

fn remote(git_ref: &str) -> ActionSource {
    ActionSource::Remote {
        owner: "actions".into(),
        repo: "checkout".into(),
        git_ref: git_ref.into(),
        path: None,
    }
}

fn cache_for(server: &wiremock::MockServer, cache_dir: PathBuf) -> ActionCache {
    ActionCache::with_api_url(cache_dir, reqwest::Client::new(), server.uri())
}

fn cached_action(cache_dir: &Path, commit: &str, name: &str) -> PathBuf {
    let action_dir = cache_dir.join("actions/checkout").join(commit);
    std::fs::create_dir_all(&action_dir).unwrap();
    std::fs::write(action_dir.join("action.yml"), format!("name: {name}")).unwrap();
    action_dir
}

async fn mount_ref(server: &wiremock::MockServer, git_ref: &str, commit: &str) {
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(format!(
            "/repos/actions/checkout/commits/{git_ref}"
        )))
        .and(wiremock::matchers::header(
            "accept",
            "application/vnd.github.sha",
        ))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(commit))
        .mount(server)
        .await;
}

async fn mount_tarball(server: &wiremock::MockServer, commit: &str, name: &str) {
    let tarball = make_test_tarball(&[("action.yml", &format!("name: {name}"))]);
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(format!(
            "/repos/actions/checkout/tarball/{commit}"
        )))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(tarball))
        .mount(server)
        .await;
}

#[tokio::test]
async fn commit_sha_ref_is_served_from_cache_without_resolving() {
    let server = wiremock::MockServer::start().await;
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("actions");
    let action_dir = cached_action(&cache_dir, OLD_COMMIT, "checkout");
    let cache = cache_for(&server, cache_dir);

    let result = cache
        .get_action(&remote(OLD_COMMIT), tmp.path(), "fake-token")
        .await
        .unwrap();

    assert_eq!(result, action_dir);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn moving_ref_that_still_points_to_the_cached_commit_is_a_cache_hit() {
    let server = wiremock::MockServer::start().await;
    mount_ref(&server, "v4", OLD_COMMIT).await;
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("actions");
    let action_dir = cached_action(&cache_dir, OLD_COMMIT, "checkout");
    let cache = cache_for(&server, cache_dir);

    let result = cache
        .get_action(&remote("v4"), tmp.path(), "fake-token")
        .await
        .unwrap();

    assert_eq!(result, action_dir);
}

#[tokio::test]
async fn moving_ref_that_advanced_downloads_the_new_commit() {
    let server = wiremock::MockServer::start().await;
    mount_ref(&server, "v4", NEW_COMMIT).await;
    mount_tarball(&server, NEW_COMMIT, "checkout-updated").await;
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("actions");
    cached_action(&cache_dir, OLD_COMMIT, "checkout");
    let cache = cache_for(&server, cache_dir.clone());

    let result = cache
        .get_action(&remote("v4"), tmp.path(), "fake-token")
        .await
        .unwrap();

    assert_eq!(result, cache_dir.join("actions/checkout").join(NEW_COMMIT));
    let metadata = std::fs::read_to_string(result.join("action.yml")).unwrap();
    assert_eq!(metadata, "name: checkout-updated");
}

#[tokio::test]
async fn a_ref_is_resolved_once_per_job() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(
            "/repos/actions/checkout/commits/v4",
        ))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(OLD_COMMIT))
        .expect(1)
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("actions");
    cached_action(&cache_dir, OLD_COMMIT, "checkout");
    let cache = cache_for(&server, cache_dir);

    for _ in 0..3 {
        cache
            .get_action(&remote("v4"), tmp.path(), "fake-token")
            .await
            .unwrap();
    }

    server.verify().await;
}

#[tokio::test]
async fn unresolvable_ref_fails() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(
            "/repos/actions/checkout/commits/missing",
        ))
        .respond_with(wiremock::ResponseTemplate::new(422))
        .mount(&server)
        .await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = cache_for(&server, tmp.path().join("actions"));

    let result = cache
        .get_action(&remote("missing"), tmp.path(), "fake-token")
        .await;

    let error = result.unwrap_err().to_string();
    assert!(error.contains("actions/checkout@missing"), "{error}");
}

#[tokio::test]
async fn resolution_must_return_a_commit_sha() {
    let server = wiremock::MockServer::start().await;
    mount_ref(&server, "v4", "<html>not a sha</html>").await;
    let tmp = tempfile::tempdir().unwrap();
    let cache = cache_for(&server, tmp.path().join("actions"));

    let result = cache
        .get_action(&remote("v4"), tmp.path(), "fake-token")
        .await;

    assert!(result.is_err());
}

#[test]
fn commit_sha_detection() {
    assert!(is_commit_sha(OLD_COMMIT));
    assert!(is_commit_sha("ABCDEF0123456789abcdef0123456789abcdef01"));
    assert!(!is_commit_sha("v4"));
    assert!(!is_commit_sha("abc1234"));
    assert!(!is_commit_sha("g".repeat(40).as_str()));
}

#[tokio::test]
async fn tarball_extraction() {
    let mock_server = wiremock::MockServer::start().await;

    let tarball = make_test_tarball(&[
        (
            "action.yml",
            "name: test-action\nruns:\n  using: node20\n  main: index.js\n",
        ),
        ("index.js", "console.log('hello');\n"),
    ]);

    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(
            "/repos/test-owner/test-action/tarball/v1",
        ))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_bytes(tarball)
                .insert_header("content-type", "application/gzip"),
        )
        .mount(&mock_server)
        .await;

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("actions/test-owner/test-action/v1");
    let cache = cache_for(&mock_server, tmp.path().join("actions"));

    cache
        .download_tarball("test-owner", "test-action", "v1", &dest, "fake-token")
        .await
        .unwrap();

    assert!(dest.join("action.yml").exists());
    let content = std::fs::read_to_string(dest.join("index.js")).unwrap();
    assert!(content.contains("console.log"));
}

#[tokio::test]
async fn local_path_returns_workspace_join() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();

    let cache = ActionCache::new(tmp.path().join("actions"), reqwest::Client::new());
    let source = ActionSource::Local {
        path: PathBuf::from(".github/actions/my-action"),
    };

    let result = cache
        .get_action(&source, &workspace, "fake-token")
        .await
        .unwrap();
    assert_eq!(result, workspace.join(".github/actions/my-action"));
}

/// Build a tarball with unsafe path entries (bypassing tar crate's safety checks).
fn make_unsafe_tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar_bytes = Vec::new();
    for (path, content) in files {
        let path_bytes = path.as_bytes();
        // Build a 512-byte tar header manually
        let mut header = [0u8; 512];
        header[..path_bytes.len()].copy_from_slice(path_bytes);
        // Mode field (offset 100, 8 bytes): "0000644\0"
        header[100..108].copy_from_slice(b"0000644\0");
        // Size field (offset 124, 12 bytes): octal size
        let size_str = format!("{:011o}\0", content.len());
        header[124..136].copy_from_slice(size_str.as_bytes());
        // Type flag (offset 156): '0' = regular file
        header[156] = b'0';
        // Magic (offset 257): "ustar\0"
        header[257..263].copy_from_slice(b"ustar\0");
        // Version (offset 263): "00"
        header[263..265].copy_from_slice(b"00");
        // Compute checksum (offset 148, 8 bytes): treat checksum field as spaces
        header[148..156].copy_from_slice(b"        ");
        let cksum: u32 = header.iter().map(|&b| b as u32).sum();
        let cksum_str = format!("{:06o}\0 ", cksum);
        header[148..156].copy_from_slice(cksum_str.as_bytes());

        tar_bytes.extend_from_slice(&header);
        tar_bytes.extend_from_slice(content);
        // Pad to 512-byte boundary
        let padding = (512 - (content.len() % 512)) % 512;
        tar_bytes.extend(std::iter::repeat_n(0u8, padding));
    }
    // End-of-archive: two 512-byte blocks of zeros
    tar_bytes.extend(std::iter::repeat_n(0u8, 1024));

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar_bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn path_traversal_entries_are_skipped() {
    let tarball = make_unsafe_tarball(&[
        ("owner-repo-abc123/action.yml", b"name: legit\n"),
        ("owner-repo-abc123/../escape.txt", b"malicious\n"),
        (
            "owner-repo-abc123/sub/../../etc/passwd",
            b"also malicious\n",
        ),
    ]);

    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("extracted");
    std::fs::create_dir_all(&dest).unwrap();
    extract_tarball(&tarball, &dest).unwrap();

    // Legit file should be extracted
    assert!(dest.join("action.yml").exists());

    // Malicious entries should not escape or be created
    assert!(!tmp.path().join("escape.txt").exists());
    assert!(!tmp.path().join("etc").exists());
}

#[test]
fn extraction_keeps_the_executable_bit_and_symlinks() {
    use std::os::unix::fs::PermissionsExt;

    let mut builder = tar::Builder::new(Vec::new());
    let script = b"#!/bin/sh\necho hi\n";
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder
        .append_data(&mut header, "owner-repo-abc123/entrypoint.sh", &script[..])
        .unwrap();
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_size(0);
    builder
        .append_link(&mut link, "owner-repo-abc123/run.sh", "entrypoint.sh")
        .unwrap();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    let tarball = encoder.finish().unwrap();

    let tmp = tempfile::tempdir().unwrap();
    extract_tarball(&tarball, tmp.path()).unwrap();

    let mode = std::fs::metadata(tmp.path().join("entrypoint.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
    assert_eq!(
        std::fs::read_link(tmp.path().join("run.sh")).unwrap(),
        PathBuf::from("entrypoint.sh")
    );
}

#[test]
fn has_path_traversal_detection() {
    assert!(has_path_traversal(Path::new("../foo")));
    assert!(has_path_traversal(Path::new("foo/../../bar")));
    assert!(!has_path_traversal(Path::new("foo/bar")));
    assert!(!has_path_traversal(Path::new("foo")));
}

#[tokio::test]
async fn docker_action_returns_error() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = ActionCache::new(tmp.path().join("actions"), reqwest::Client::new());
    let source = ActionSource::Docker {
        image: "node:18".into(),
    };

    let result = cache.get_action(&source, tmp.path(), "fake-token").await;
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("should be handled before get_action")
    );
}
