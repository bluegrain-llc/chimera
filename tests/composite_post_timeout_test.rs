mod common;
use chimera::job::client::JobConclusion;
use common::*;
#[tokio::test]
#[ignore]
async fn composite_post_uses_one_timeout_for_the_whole_cleanup() {
    let env = TestEnv::setup().await;
    let ws = env.workspace.workspace_dir();
    let node = ws.join(".github/actions/node-wait");
    std::fs::create_dir_all(&node).unwrap();
    std::fs::write(
        node.join("action.yml"),
        "name: wait\nruns:\n  using: node24\n  main: main.js\n  post: post.js\n",
    )
    .unwrap();
    std::fs::write(node.join("main.js"), "").unwrap();
    std::fs::write(
        node.join("post.js"),
        "setTimeout(()=>process.exit(0),40000);",
    )
    .unwrap();
    let outer = ws.join(".github/actions/outer");
    std::fs::create_dir_all(&outer).unwrap();
    std::fs::write(outer.join("action.yml"),"name: outer\nruns:\n  using: composite\n  steps:\n    - uses: ./.github/actions/node-wait\n    - uses: ./.github/actions/node-wait\n").unwrap();
    let mut step = local_action_step("outer", "./.github/actions/outer");
    step["timeoutInMinutes"] = serde_json::json!(1);
    let manifest = manifest_with_steps(vec![step], &env.mock_server.uri());
    let start = std::time::Instant::now();
    let (conclusion, _) = env.run(&manifest).await.unwrap();
    assert_eq!(
        conclusion,
        JobConclusion::Failed,
        "elapsed {:?}",
        start.elapsed()
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(75));
}
