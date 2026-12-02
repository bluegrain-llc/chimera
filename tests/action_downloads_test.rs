mod common;

use std::io::Write;

use chimera::job::client::JobConclusion;
use chimera::job::schema::JobVariable;
use common::*;
use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, ResponseTemplate};

const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SCOPED_TOKEN: &str = "private-scoped-download-secret";

fn archive(files: &[(&str, String)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, content) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("repo-sha/{name}"), content.as_bytes())
            .unwrap();
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&builder.into_inner().unwrap()).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn private_subpath_action_keeps_pre_main_post_on_server_commit_and_masks_scoped_outputs() {
    let mut env = TestEnv::setup().await;
    let stages = env.tmp.path().join("stages.log");
    let stage_script = |stage: &str| {
        format!(
            "require('fs').appendFileSync({}, '{}\\n');\nconsole.log('{}');\n",
            serde_json::to_string(&stages).unwrap(),
            stage,
            SCOPED_TOKEN
        )
    };
    let main = stage_script("main")
        + &format!(
            "require('fs').appendFileSync(process.env.GITHUB_OUTPUT, 'version=server-commit\\nsecret={}\\n');\n",
            SCOPED_TOKEN
        );
    let tarball = archive(&[
        ("sub/action.yml", "name: private\nruns:\n  using: node20\n  pre: pre.js\n  main: main.js\n  post: post.js\n".into()),
        ("sub/pre.js", stage_script("pre")), ("sub/main.js", main), ("sub/post.js", stage_script("post")),
    ]);
    Mock::given(method("POST"))
        .and(path("/actions/build/p/jobs/j/runnerresolve/actions"))
        .and(header("authorization", "Bearer test-access-token"))
        .and(body_json(
            json!({"actions": [{"action": "acme/private", "version": "main", "path": "sub"}]}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"actions": {"acme/private@main": {
                "resolved_name": "canonical/private", "resolved_sha": COMMIT,
                "tar_url": format!("{}/private-archive", env.mock_server.uri()),
                "authentication": {"token": SCOPED_TOKEN}
            }}}),
        ))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/private-archive"))
        .and(header(
            "authorization",
            format!(
                "Basic {}",
                base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    format!("x-access-token:{SCOPED_TOKEN}")
                )
            ),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(tarball))
        .expect(1)
        .mount(&env.mock_server)
        .await;
    let mut step = remote_action_step("private", "acme/private", "main");
    step["reference"]["path"] = "sub".into();
    let mut manifest = manifest_with_steps(vec![step], &env.mock_server.uri());
    manifest.variables.insert(
        "system.github.launch_endpoint".into(),
        JobVariable {
            value: env.mock_server.uri(),
            is_secret: false,
        },
    );
    manifest.job_outputs = Some(json!({
        "release": "${{ steps.private.outputs.version }}", "secret": "${{ steps.private.outputs.secret }}"
    }));
    env.configure_from_manifest(&manifest);

    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        std::fs::read_to_string(stages).unwrap(),
        "pre\nmain\npost\n"
    );
    assert_eq!(
        outputs,
        std::collections::HashMap::from([("release".into(), "server-commit".into())])
    );
    assert!(
        env.cached_action_dir("canonical", "private", COMMIT)
            .join("sub/main.js")
            .exists()
    );
    let requests = env.mock_server.received_requests().await.unwrap();
    let uploaded_logs: String = requests
        .iter()
        .filter(|r| r.method == "POST" && r.url.path().ends_with("/logs/1"))
        .map(|r| String::from_utf8_lossy(&r.body))
        .collect();
    assert!(uploaded_logs.contains("***"), "{uploaded_logs}");
    assert!(!uploaded_logs.contains(SCOPED_TOKEN), "{uploaded_logs}");
}
