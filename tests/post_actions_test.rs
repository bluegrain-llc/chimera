mod common;

use std::path::Path;

use chimera::job::client::JobConclusion;
use common::*;
use serde_json::{Value, json};

fn node_action(
    workspace: &Path,
    log: &Path,
    name: &str,
    post_if: &str,
    main_failure: bool,
    post_failure: bool,
) -> Value {
    let dir = workspace.join(".github/actions").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("action.yml"),
        format!("name: {name}\nruns:\n  using: node20\n  main: main.js\n  post: post.js\n  post-if: {post_if:?}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.join("main.js"),
        format!(
            "const fs=require('fs'); fs.appendFileSync({log:?}, 'main {name}\\n'); fs.appendFileSync(process.env.GITHUB_STATE,'marker={name}\\n'); process.exitCode={};",
            u8::from(main_failure)
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("post.js"),
        format!(
            "const fs=require('fs'); fs.appendFileSync({log:?}, 'post {name} '+process.env.STATE_marker+'\\n'); if(process.env.STATE_marker!=={name:?}) throw new Error('state leaked'); process.exitCode={};",
            u8::from(post_failure)
        ),
    )
    .unwrap();
    local_action_step(name, &format!("./.github/actions/{name}"))
}

fn lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn failed_post_fails_the_job_and_final_job_status() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let action = node_action(
        env.workspace.workspace_dir(),
        &log,
        "action",
        "always()",
        false,
        true,
    );
    let mut manifest = manifest_with_steps(vec![action], &env.mock_server.uri());
    manifest.job_outputs = Some(json!({"status":"${{ job.status }}"}));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(lines(&log), ["main action", "post action action"]);
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(outputs["status"], "failure");
}

#[tokio::test]
async fn later_posts_observe_failures_in_reverse_registration_order() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let specs = [
        ("always", "always()", false),
        ("failure", "failure() && job.status == 'failure'", false),
        ("success", "success()", false),
        ("fail_one", "always()", true),
        ("fail_two", "always()", true),
    ];
    let steps = specs
        .into_iter()
        .map(|(name, condition, fail)| node_action(ws, &log, name, condition, false, fail))
        .collect();
    let manifest = manifest_with_steps(steps, &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        [
            "main always",
            "main failure",
            "main success",
            "main fail_one",
            "main fail_two",
            "post fail_two fail_two",
            "post fail_one fail_one",
            "post failure failure",
            "post always always"
        ]
    );
}

#[tokio::test]
async fn continue_on_error_applies_to_the_post_result() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let mut tolerated = node_action(ws, &log, "tolerated", "always()", false, true);
    tolerated["continueOnError"] = json!(true);
    let manifest = manifest_with_steps(
        vec![
            node_action(ws, &log, "failure", "failure()", false, false),
            node_action(
                ws,
                &log,
                "success",
                "success() && job.status == 'success'",
                false,
                false,
            ),
            tolerated,
        ],
        &env.mock_server.uri(),
    );
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        lines(&log),
        [
            "main failure",
            "main success",
            "main tolerated",
            "post tolerated tolerated",
            "post success success"
        ]
    );
}

#[tokio::test]
async fn failed_main_still_runs_its_post_and_prior_cleanup() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let manifest = manifest_with_steps(
        vec![
            node_action(ws, &log, "prior", "failure()", false, false),
            node_action(ws, &log, "failed", "always()", true, true),
            node_action(ws, &log, "skipped", "always()", false, false),
        ],
        &env.mock_server.uri(),
    );
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        [
            "main prior",
            "main failed",
            "post failed failed",
            "post prior prior"
        ]
    );
}

fn composite(workspace: &Path, name: &str, steps: &str) -> Value {
    let dir = workspace.join(".github/actions").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("action.yml"),
        format!("name: {name}\nruns:\n  using: composite\n  steps:\n{steps}"),
    )
    .unwrap();
    local_action_step(name, &format!("./.github/actions/{name}"))
}

#[tokio::test]
async fn nested_composite_post_failure_propagates_to_later_job_posts() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let observer = node_action(ws, &log, "observer", "failure()", false, false);
    node_action(ws, &log, "nested", "always()", false, true);
    composite(ws, "inner", "    - uses: ./.github/actions/nested\n");
    let outer = composite(ws, "outer", "    - uses: ./.github/actions/inner\n");
    let manifest = manifest_with_steps(vec![observer, outer], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        [
            "main observer",
            "main nested",
            "post nested nested",
            "post observer observer"
        ]
    );
}

#[tokio::test]
async fn embedded_post_honors_its_continue_on_error() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    node_action(ws, &log, "nested", "always()", false, true);
    let outer = composite(
        ws,
        "outer",
        "    - uses: ./.github/actions/nested\n      continue-on-error: true\n",
    );
    let manifest = manifest_with_steps(vec![outer], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(lines(&log), ["main nested", "post nested nested"]);
}

#[tokio::test]
async fn composite_post_conditions_use_job_status_until_the_whole_post_finishes() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    node_action(ws, &log, "failure", "failure()", false, false);
    node_action(ws, &log, "success", "success()", false, false);
    node_action(ws, &log, "nested", "always()", false, true);
    let outer = composite(
        ws,
        "outer",
        "    - uses: ./.github/actions/failure\n    - uses: ./.github/actions/success\n    - uses: ./.github/actions/nested\n",
    );
    let manifest = manifest_with_steps(vec![outer], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        [
            "main failure",
            "main success",
            "main nested",
            "post nested nested",
            "post success success"
        ]
    );
}

#[tokio::test]
async fn invalid_post_condition_fails_job_but_does_not_stop_other_cleanup() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let manifest = manifest_with_steps(
        vec![
            node_action(ws, &log, "cleanup", "always()", false, false),
            node_action(ws, &log, "invalid", "unknown()", false, false),
        ],
        &env.mock_server.uri(),
    );
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        ["main cleanup", "main invalid", "post cleanup cleanup"]
    );
}

#[tokio::test]
async fn remote_pre_registers_cleanup_even_when_no_main_runs() {
    let mut env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    for (name, fail) in [("first", false), ("second", true)] {
        node_action(ws, &log, name, "always()", false, false);
        let source = ws.join(".github/actions").join(name);
        let dest = env.cached_action_dir("acme", name, commit);
        std::fs::create_dir_all(&dest).unwrap();
        for file in ["action.yml", "main.js", "post.js"] {
            std::fs::copy(source.join(file), dest.join(file)).unwrap();
        }
        let mut metadata = std::fs::read_to_string(dest.join("action.yml")).unwrap();
        metadata.push_str("  pre: pre.js\n");
        std::fs::write(dest.join("action.yml"), metadata).unwrap();
        std::fs::write(dest.join("pre.js"),format!("const fs=require('fs'); fs.appendFileSync({log:?},'pre {name}\\n'); fs.appendFileSync(process.env.GITHUB_STATE,'marker={name}\\n');process.exitCode={};",u8::from(fail))).unwrap();
    }
    let manifest = manifest_with_steps(
        vec![
            script_step("skipped_script", "exit 99"),
            remote_action_step("first", "acme/first", commit),
            remote_action_step("second", "acme/second", commit),
        ],
        &env.mock_server.uri(),
    );
    env.configure_from_manifest(&manifest);
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        [
            "pre first",
            "pre second",
            "post second second",
            "post first first"
        ]
    );
    let requests = env.mock_server.received_requests().await.unwrap();
    let completed: Vec<Value> = requests
        .iter()
        .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
        .flat_map(|b| b["value"].as_array().cloned().unwrap_or_default())
        .filter(|r| r["state"] == 2)
        .collect();
    assert_eq!(
        completed
            .iter()
            .map(|r| r["order"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    assert_eq!(completed[0]["name"], "Pre Run acme/first");
}

#[tokio::test]
async fn cancellation_during_a_post_outranks_prior_failure_and_runs_cancel_cleanup() {
    use chimera::job::cancel::JobCancel;
    use std::time::Duration;
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let cancelled = node_action(
        ws,
        &log,
        "cancelled",
        "cancelled() && job.status == 'cancelled'",
        false,
        false,
    );
    let failure = node_action(ws, &log, "failure", "failure()", false, false);
    let long = node_action(ws, &log, "long", "!cancelled()", false, false);
    let started = env.tmp.path().join("post-started");
    std::fs::write(
        ws.join(".github/actions/long/post.js"),
        format!(
            "require('fs').writeFileSync({started:?},'');setTimeout(()=>process.exit(0),30000);"
        ),
    )
    .unwrap();
    let manifest = manifest_with_steps(
        vec![cancelled, failure, long, script_step("failed", "exit 1")],
        &env.mock_server.uri(),
    );
    let cancel = JobCancel::new();
    let trigger = cancel.clone();
    let task = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        trigger.request(Duration::from_secs(10));
    });
    let (conclusion, _) = env.run_with_cancel(&manifest, cancel).await.unwrap();
    task.await.unwrap();
    assert_eq!(conclusion, JobConclusion::Cancelled);
    assert_eq!(
        lines(&log),
        [
            "main cancelled",
            "main failure",
            "main long",
            "post cancelled cancelled"
        ]
    );
}

#[tokio::test]
#[ignore = "waits for a real one-minute post timeout"]
async fn timed_out_post_fails_job_and_later_cleanup_observes_failure() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let ws = env.workspace.workspace_dir();
    let observer = node_action(ws, &log, "observer", "failure()", false, false);
    let mut timed = node_action(ws, &log, "timed", "always()", false, false);
    timed["timeoutInMinutes"] = json!(1);
    std::fs::write(
        ws.join(".github/actions/timed/post.js"),
        "setTimeout(()=>process.exit(0),90000);",
    )
    .unwrap();
    let manifest = manifest_with_steps(vec![observer, timed], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(
        lines(&log),
        ["main observer", "main timed", "post observer observer"]
    );
}

#[tokio::test]
#[ignore = "requires Docker"]
async fn docker_post_failure_uses_the_same_job_result_and_continue_on_error_rules() {
    for tolerated in [false, true] {
        let env = TestEnv::setup().await;
        let ws = env.workspace.workspace_dir();
        let dir = ws.join(".github/actions/docker-post");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("action.yml"),"name: Docker cleanup\nruns:\n  using: docker\n  image: docker://alpine:3.19\n  entrypoint: /bin/true\n  post-entrypoint: /bin/false\n").unwrap();
        let log = env.tmp.path().join("log");
        let observer = node_action(
            ws,
            &log,
            "observer",
            if tolerated { "success()" } else { "failure()" },
            false,
            false,
        );
        let mut action = local_action_step("docker", "./.github/actions/docker-post");
        action["continueOnError"] = json!(tolerated);
        let manifest = manifest_with_steps(vec![observer, action], &env.mock_server.uri());
        let (conclusion, _) = env.run(&manifest).await.unwrap();
        assert_eq!(
            conclusion,
            if tolerated {
                JobConclusion::Succeeded
            } else {
                JobConclusion::Failed
            }
        );
        assert_eq!(lines(&log), ["main observer", "post observer observer"]);
    }
}

#[tokio::test]
async fn tolerated_post_reports_success_on_both_timeline_apis() {
    for results in [false, true] {
        let mut env = TestEnv::setup().await;
        let log = env.tmp.path().join("log");
        let mut action = node_action(
            env.workspace.workspace_dir(),
            &log,
            "tolerated",
            "always()",
            false,
            true,
        );
        action["displayName"] = json!("Tolerated cleanup");
        action["continueOnError"] = json!(true);
        let manifest = if results {
            manifest_with_results_endpoint(vec![action], &env.mock_server.uri())
        } else {
            manifest_with_steps(vec![action], &env.mock_server.uri())
        };
        env.configure_from_manifest(&manifest);
        let (conclusion, _) = env.run(&manifest).await.unwrap();
        assert_eq!(conclusion, JobConclusion::Succeeded);
        let requests = env.mock_server.received_requests().await.unwrap();
        let records: Vec<Value> = requests
            .iter()
            .filter_map(|r| serde_json::from_slice::<Value>(&r.body).ok())
            .flat_map(|body| {
                body[if results { "steps" } else { "value" }]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        assert!(
            records.iter().any(|r| r["name"] == "Post Tolerated cleanup"
                && if results {
                    r["conclusion"] == 2 && r.get("completed_at").is_some()
                } else {
                    r["result"] == 0 && r["state"] == 2
                }),
            "{records:?}"
        );
    }
}

#[tokio::test]
async fn continue_on_error_does_not_hide_an_invalid_post_condition() {
    let env = TestEnv::setup().await;
    let log = env.tmp.path().join("log");
    let mut action = node_action(
        env.workspace.workspace_dir(),
        &log,
        "invalid",
        "unknown()",
        false,
        false,
    );
    action["continueOnError"] = json!(true);
    let manifest = manifest_with_steps(vec![action], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Failed);
    assert_eq!(lines(&log), ["main invalid"]);
}

#[tokio::test]
async fn embedded_continue_on_error_expression_is_evaluated_for_main_and_post() {
    for main_failure in [false, true] {
        for tolerated in [false, true] {
            let env = TestEnv::setup().await;
            let ws = env.workspace.workspace_dir();
            let log = env.tmp.path().join("log");
            node_action(ws, &log, "nested", "always()", main_failure, !main_failure);
            let outer = composite(
                ws,
                "outer",
                "    - uses: ./.github/actions/nested\n      continue-on-error: ${{ inputs.allow_failure == 'true' }}\n",
            );
            let file = ws.join(".github/actions/outer/action.yml");
            let contents = std::fs::read_to_string(&file).unwrap();
            std::fs::write(
                file,
                format!("inputs:\n  allow_failure:\n    default: '{tolerated}'\n{contents}"),
            )
            .unwrap();
            let manifest = manifest_with_steps(vec![outer], &env.mock_server.uri());
            let (conclusion, _) = env.run(&manifest).await.unwrap();
            assert_eq!(
                conclusion,
                if tolerated {
                    JobConclusion::Succeeded
                } else {
                    JobConclusion::Failed
                }
            );
            assert_eq!(lines(&log), ["main nested", "post nested nested"]);
        }
    }
}

#[tokio::test]
async fn unused_continue_on_error_expression_is_not_evaluated() {
    let env = TestEnv::setup().await;
    let ws = env.workspace.workspace_dir();
    let log = env.tmp.path().join("log");
    let mut top = node_action(ws, &log, "top", "always()", false, false);
    top["continueOnError"] = json!("${{ fromJSON('') }}");
    node_action(ws, &log, "nested", "always()", false, false);
    let outer = composite(
        ws,
        "outer",
        "    - uses: ./.github/actions/nested\n      continue-on-error: ${{ fromJSON('') }}\n",
    );
    let manifest = manifest_with_steps(vec![top, outer], &env.mock_server.uri());
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        lines(&log),
        [
            "main top",
            "main nested",
            "post nested nested",
            "post top top"
        ]
    );
}
