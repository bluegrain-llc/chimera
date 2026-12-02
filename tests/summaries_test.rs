mod common;

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use chimera::job::cancel::JobCancel;
use chimera::job::client::JobConclusion;
use common::*;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, Request, ResponseTemplate};

const GET: &str = "/twirp/results.services.receiver.Receiver/GetStepSummarySignedBlobURL";
const META: &str = "/twirp/results.services.receiver.Receiver/CreateStepSummaryMetadata";

async fn mount_results(env: &TestEnv) {
    let base = env.mock_server.uri();
    Mock::given(method("POST")).and(path(GET))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap();
            ResponseTemplate::new(200).set_body_json(json!({
                "summary_url":format!("{base}/summary/{}", body["step_backend_id"].as_str().unwrap()),
                "soft_size_limit":"1048576", "blob_storage_type":"BLOB_STORAGE_TYPE_AZURE"
            }))
        }).mount(&env.mock_server).await;
    Mock::given(method("PUT"))
        .and(path_regex("^/summary/"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&env.mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path(META))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true})))
        .mount(&env.mock_server)
        .await;
}

async fn summaries(env: &TestEnv) -> Vec<(String, String)> {
    env.mock_server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| {
            r.method == "PUT"
                && (r.url.path().starts_with("/summary/")
                    || r.url.path().contains("/attachments/Checks.Step.Summary/"))
        })
        .map(|r| {
            (
                r.url
                    .path_segments()
                    .unwrap()
                    .next_back()
                    .unwrap()
                    .to_string(),
                String::from_utf8(r.body).unwrap(),
            )
        })
        .collect()
}

fn assert_command_files_removed(paths: &Path) {
    let paths = std::fs::read_to_string(paths).unwrap();
    let paths: Vec<_> = paths.lines().collect();
    assert_eq!(
        paths.iter().copied().collect::<HashSet<_>>().len(),
        paths.len()
    );
    for path in paths {
        assert!(
            !Path::new(path).exists(),
            "original file retained after uploads: {path}"
        );
        assert!(!Path::new(&format!("{path}-scrubbed")).exists());
    }
}

#[tokio::test]
async fn publishes_isolated_snapshots_in_order_with_shared_masks_and_overwrite_delete_semantics() {
    for results in [false, true] {
        let mut env = TestEnv::setup().await;
        mount_results(&env).await;
        Mock::given(method("PUT"))
            .and(path_regex("/attachments/Checks.Step.Summary/"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&env.mock_server)
            .await;
        let steps = vec![
            script_step(
                "first",
                r#"echo "$GITHUB_STEP_SUMMARY" >> summary-paths
                echo '::add-mask::summary-secret-one%0Asummary-secret-two'
                printf 'discard me' > "$GITHUB_STEP_SUMMARY"
                printf '# First\r\nsummary-secret-one\rsummary-secret-two' > "$GITHUB_STEP_SUMMARY""#,
            ),
            script_step(
                "deleted",
                r#"echo "$GITHUB_STEP_SUMMARY" >> summary-paths
                test ! -s "$GITHUB_STEP_SUMMARY"
                echo deleted > "$GITHUB_STEP_SUMMARY"
                rm "$GITHUB_STEP_SUMMARY""#,
            ),
            script_step(
                "empty",
                r#"echo "$GITHUB_STEP_SUMMARY" >> summary-paths
                test ! -s "$GITHUB_STEP_SUMMARY""#,
            ),
            script_step(
                "last",
                r#"echo "$GITHUB_STEP_SUMMARY" >> summary-paths
                printf '# Last\n' >> "$GITHUB_STEP_SUMMARY""#,
            ),
        ];
        let manifest = if results {
            manifest_with_results_endpoint(steps, &env.mock_server.uri())
        } else {
            manifest_with_steps(steps, &env.mock_server.uri())
        };
        env.configure_from_manifest(&manifest);

        let (conclusion, _) = env.run(&manifest).await.unwrap();

        assert_eq!(conclusion, JobConclusion::Succeeded);
        assert_eq!(
            summaries(&env).await,
            [
                ("first".into(), "# First\n***\n***\n".into()),
                ("last".into(), "# Last\n".into())
            ]
        );
        assert_command_files_removed(&env.workspace.workspace_dir().join("summary-paths"));
        let requests = env.mock_server.received_requests().await.unwrap();
        assert_eq!(
            requests.iter().filter(|r| r.url.path() == META).count(),
            if results { 2 } else { 0 }
        );
    }
}

#[tokio::test]
async fn processing_errors_annotate_successful_steps_and_upload_failures_do_not_fail_the_job() {
    let mut env = TestEnv::setup().await;
    Mock::given(method("POST"))
        .and(path(GET))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    let manifest = manifest_with_results_endpoint(
        vec![
            script_step(
                "oversize",
                r#"head -c 1048577 /dev/zero > "$GITHUB_STEP_SUMMARY""#,
            ),
            script_step(
                "processing",
                r#"echo value > "$GITHUB_STEP_SUMMARY"
            mkdir "$GITHUB_STEP_SUMMARY-scrubbed""#,
            ),
            script_step("upload", r#"echo upload > "$GITHUB_STEP_SUMMARY""#),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(result.step_results[0].annotations.len(), 1);
    assert!(
        result.step_results[0].annotations[0]
            .message
            .starts_with("$GITHUB_STEP_SUMMARY upload aborted")
    );
    assert_eq!(result.step_results[1].annotations.len(), 1);
    assert!(
        result.step_results[1].annotations[0]
            .message
            .starts_with("Failed to create step summary using 'GITHUB_STEP_SUMMARY':")
    );
    assert!(result.step_results[2].annotations.is_empty());
    assert!(summaries(&env).await.is_empty());
}

fn write_node_action(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("action.yml"),
        "name: summary\nruns:\n  using: node20\n  pre: pre.js\n  main: main.js\n  post: post.js\n",
    )
    .unwrap();
    for stage in ["pre", "main", "post"] {
        std::fs::write(dir.join(format!("{stage}.js")), format!(
            "const fs=require('fs'); const p=process.env.GITHUB_STEP_SUMMARY; if(fs.statSync(p).size) throw Error('not fresh'); fs.appendFileSync('summary-paths',p+'\\n'); fs.writeFileSync(p,'{stage}\\n');"
        )).unwrap();
    }
}

#[tokio::test]
async fn lifecycle_and_nested_actions_get_fresh_files_with_stable_embedded_summary_identities() {
    let mut env = TestEnv::setup().await;
    mount_results(&env).await;
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    write_node_action(&env.cached_action_dir("owner", "summary", commit));
    let outer = env.cached_action_dir("owner", "outer", commit);
    std::fs::create_dir_all(&outer).unwrap();
    std::fs::write(outer.join("action.yml"), format!("name: outer\nruns:\n  using: composite\n  steps:\n    - run: echo inner-one > \"$GITHUB_STEP_SUMMARY\"\n      shell: bash\n    - uses: owner/summary@{commit}\n    - run: echo inner-two > \"$GITHUB_STEP_SUMMARY\"\n      shell: bash\n")).unwrap();
    let manifest = manifest_with_results_endpoint(
        vec![
            remote_action_step("standalone", "owner/summary", commit),
            remote_action_step("composite", "owner/outer", commit),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);

    let (conclusion, _) = env.run(&manifest).await.unwrap();

    assert_eq!(conclusion, JobConclusion::Succeeded);
    let uploads = summaries(&env).await;
    assert_eq!(
        uploads
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        [
            "pre\n",
            "pre\n",
            "main\n",
            "inner-one\n",
            "main\n",
            "inner-two\n",
            "post\n",
            "post\n"
        ]
    );
    assert_eq!(uploads[2].0, "standalone");
    assert_ne!(uploads[0].0, uploads[2].0);
    assert_ne!(uploads[7].0, uploads[2].0);
    assert_eq!(uploads[1].0, uploads[4].0);
    assert_eq!(uploads[4].0, uploads[6].0);
    assert_ne!(uploads[3].0, uploads[5].0);
    assert_command_files_removed(&env.workspace.workspace_dir().join("summary-paths"));
}

#[tokio::test]
async fn drains_uploads_and_keeps_command_files_until_the_upload_finishes() {
    let mut env = TestEnv::setup().await;
    let base = env.mock_server.uri();
    Mock::given(method("POST"))
        .and(path(GET))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"summary_url":format!("{base}/summary/delayed"),"soft_size_limit":100}),
        ))
        .mount(&env.mock_server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/summary/delayed"))
        .respond_with(ResponseTemplate::new(201).set_delay(Duration::from_millis(500)))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    Mock::given(method("POST"))
        .and(path(META))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok":true})))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    let manifest = manifest_with_results_endpoint(
        vec![script_step(
            "delayed",
            r#"echo "$GITHUB_STEP_SUMMARY" > summary-paths
        echo retained > "$GITHUB_STEP_SUMMARY""#,
        )],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);

    let execution = env.run(&manifest);
    tokio::pin!(execution);
    let observe = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if !summaries(&env).await.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let original =
            std::fs::read_to_string(env.workspace.workspace_dir().join("summary-paths")).unwrap();
        assert_eq!(
            std::fs::read_to_string(original.trim()).unwrap(),
            "retained\n"
        );
        assert_eq!(
            std::fs::read_to_string(format!("{}-scrubbed", original.trim())).unwrap(),
            "retained\n"
        );
    };
    tokio::join!(observe, async {
        assert_eq!(execution.await.unwrap().0, JobConclusion::Succeeded);
    });

    assert_command_files_removed(&env.workspace.workspace_dir().join("summary-paths"));
}

#[tokio::test]
async fn failed_steps_still_publish_their_summary_before_always_cleanup() {
    let mut env = TestEnv::setup().await;
    mount_results(&env).await;
    let manifest = manifest_with_results_endpoint(
        vec![
            script_step("failed", r#"echo failed > "$GITHUB_STEP_SUMMARY"; exit 1"#),
            script_step_if(
                "cleanup",
                r#"test ! -s "$GITHUB_STEP_SUMMARY"; echo cleanup > "$GITHUB_STEP_SUMMARY""#,
                "always()",
            ),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);

    assert_eq!(env.run(&manifest).await.unwrap().0, JobConclusion::Failed);
    assert_eq!(
        summaries(&env).await,
        [
            ("failed".into(), "failed\n".into()),
            ("cleanup".into(), "cleanup\n".into())
        ]
    );
}

#[tokio::test]
#[ignore]
async fn container_scripts_node_and_docker_actions_publish_their_own_summaries() {
    use chimera::docker::container::JobContainerSpec;
    let mut env = TestEnv::setup().await;
    mount_results(&env).await;
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    write_node_action(&env.cached_action_dir("owner", "summary", commit));
    let action = env.workspace.workspace_dir().join("docker-summary");
    std::fs::create_dir_all(&action).unwrap();
    std::fs::write(
        action.join("action.yml"),
        r#"name: Docker summary
runs:
  using: docker
  image: docker://alpine:3.19
  entrypoint: sh
  args:
    - '-c'
    - 'test ! -s "$GITHUB_STEP_SUMMARY"; echo docker > "$GITHUB_STEP_SUMMARY"'
"#,
    )
    .unwrap();
    let composite = env.workspace.workspace_dir().join("composite-summary");
    std::fs::create_dir_all(&composite).unwrap();
    std::fs::write(
        composite.join("action.yml"),
        r#"name: Composite summary
runs:
  using: composite
  steps:
    - shell: sh
      run: test ! -s "$GITHUB_STEP_SUMMARY"; echo composite > "$GITHUB_STEP_SUMMARY"
"#,
    )
    .unwrap();
    let manifest = manifest_with_results_endpoint(
        vec![
            script_step("script", r#"echo script > "$GITHUB_STEP_SUMMARY""#),
            remote_action_step("node", "owner/summary", commit),
            local_action_step("docker", "./docker-summary"),
            local_action_step("composite", "./composite-summary"),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);
    let spec = JobContainerSpec {
        image: "ubuntu:24.04".into(),
        environment: Default::default(),
        ports: vec![],
        volumes: vec![],
        options: None,
        credentials: None,
    };
    let mut resources = setup_docker(&env.tmp, &env.workspace, Some(&spec), &[]).await;

    let result = env.run_with_docker(&manifest, &resources).await;
    resources.cleanup().await;

    assert_eq!(result.unwrap().0, JobConclusion::Succeeded);
    let uploads = summaries(&env).await;
    assert_eq!(
        uploads
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>(),
        [
            "pre\n",
            "script\n",
            "main\n",
            "docker\n",
            "composite\n",
            "post\n"
        ]
    );
    assert_eq!(uploads[1].0, "script");
    assert_eq!(uploads[2].0, "node");
    assert_eq!(uploads[3].0, "docker");
    assert_ne!(uploads[4].0, "composite");
}

#[tokio::test]
async fn cancelled_scripts_publish_completed_writes_and_always_cleanup_summaries() {
    let mut env = TestEnv::setup().await;
    mount_results(&env).await;
    let manifest = manifest_with_results_endpoint(
        vec![
            script_step(
                "cancelled",
                r#"echo cancelled > "$GITHUB_STEP_SUMMARY"; touch ready-to-cancel; sleep 60"#,
            ),
            script_step_if(
                "cleanup",
                r#"echo cleanup > "$GITHUB_STEP_SUMMARY""#,
                "always()",
            ),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);
    let cancel = JobCancel::new();
    let trigger = cancel.clone();
    let ready = env.workspace.workspace_dir().join("ready-to-cancel");
    let cancellation = async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        trigger.request(Duration::from_secs(10));
    };

    let (execution, _) = tokio::join!(env.run_with_cancel(&manifest, cancel), cancellation);

    assert_eq!(execution.unwrap().0, JobConclusion::Cancelled);
    assert_eq!(
        summaries(&env).await,
        [
            ("cancelled".into(), "cancelled\n".into()),
            ("cleanup".into(), "cleanup\n".into())
        ]
    );
}
