mod common;

use chimera::job::cancel::JobCancel;
use chimera::job::client::JobConclusion;
use common::*;

#[tokio::test]
async fn malformed_files_fail_steps_publish_diagnostics_and_keep_prior_assignments() {
    for variable in ["GITHUB_ENV", "GITHUB_OUTPUT", "GITHUB_STATE"] {
        let env = TestEnv::setup().await;
        let script =
            format!("printf 'before=kept\\ninvalid line\\nafter=lost\\n' > \"${variable}\"");
        let mut write = script_step("write", &script);
        write["continueOnError"] = true.into();
        let check = if variable == "GITHUB_ENV" {
            "test \"$before\" = kept; test -z \"${after-}\""
        } else if variable == "GITHUB_OUTPUT" {
            "test '${{ steps.write.outputs.before }}' = kept; test -z '${{ steps.write.outputs.after }}'"
        } else {
            "true"
        };
        let manifest = manifest_with_steps(
            vec![write, script_step("check", check)],
            &env.mock_server.uri(),
        );

        let result = env
            .run_result_with_cancel(&manifest, JobCancel::new())
            .await
            .unwrap();

        assert_eq!(result.conclusion, JobConclusion::Succeeded);
        assert_eq!(result.step_results[0].annotations.len(), 2);
        let kind = variable
            .strip_prefix("GITHUB_")
            .unwrap()
            .to_ascii_lowercase();
        assert_eq!(
            result.step_results[0].annotations[0].message,
            format!("Unable to process file command '{kind}' successfully.")
        );
        assert_eq!(
            result.step_results[0].annotations[1].message,
            "Invalid format 'invalid line'"
        );
        assert!(result.step_results[1].annotations.is_empty());
    }
}

#[tokio::test]
async fn malformed_file_fails_the_job_while_always_steps_still_run() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![
            script_step("bad", r#"printf 'A<<END\nunterminated' > "$GITHUB_ENV""#),
            script_step_if("cleanup", "touch cleaned", "always()"),
        ],
        &env.mock_server.uri(),
    );

    assert_eq!(env.run(&manifest).await.unwrap().0, JobConclusion::Failed);
    assert!(env.workspace.workspace_dir().join("cleaned").exists());
}

#[tokio::test]
async fn blocked_node_options_reports_errors_without_failing_or_dropping_allowed_values() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![
            script_step(
                "blocked",
                r#"printf 'NODE_OPTIONS=--invalid\nnode_options=--also-invalid\nALLOWED=kept\n' > "$GITHUB_ENV""#,
            ),
            script_step(
                "check",
                r#"test -z "${NODE_OPTIONS-}"; test -z "${node_options-}"; test "$ALLOWED" = kept"#,
            ),
        ],
        &env.mock_server.uri(),
    );

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    assert_eq!(result.step_results[0].annotations.len(), 2);
    assert!(
        result.step_results[0]
            .annotations
            .iter()
            .all(|issue| issue.message
                == "Can't store NODE_OPTIONS output parameter using '$GITHUB_ENV' command.")
    );
}

#[tokio::test]
async fn stale_writers_cannot_change_later_handler_environment_or_outputs() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![
            script_step(
                "first",
                r#"echo "PREVIOUS_ENV=$GITHUB_ENV" >> "$GITHUB_ENV"
            echo "PREVIOUS_OUTPUT=$GITHUB_OUTPUT" >> "$GITHUB_ENV"
            (sleep 0.2; echo STALE=bad >> "$GITHUB_ENV"; echo stale=bad >> "$GITHUB_OUTPUT") >/dev/null 2>&1 &"#,
            ),
            script_step(
                "second",
                r#"test "$PREVIOUS_ENV" != "$GITHUB_ENV"
            test "$PREVIOUS_OUTPUT" != "$GITHUB_OUTPUT"
            sleep 0.4
            test -z "${STALE-}"
            echo current=good >> "$GITHUB_OUTPUT""#,
            ),
            script_step(
                "check",
                r#"test -z "${STALE-}"
            test -z '${{ steps.second.outputs.stale }}'
            test '${{ steps.second.outputs.current }}' = good"#,
            ),
        ],
        &env.mock_server.uri(),
    );

    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn linux_env_crlf_is_preserved_while_path_lines_and_duplicates_follow_native_order() {
    let env = TestEnv::setup().await;
    let manifest = manifest_with_steps(
        vec![
            script_step(
                "write",
                r#"printf 'VALUE=with-cr\r\n' > "$GITHUB_ENV"
            printf '/one\r\n/two\r/one\n' > "$GITHUB_PATH""#,
            ),
            script_step(
                "check",
                r#"python3 -c 'import os; assert os.environ["VALUE"]=="with-cr\r"; assert os.environ["PATH"].split(":")[:2]==["/one","/two"]'"#,
            ),
        ],
        &env.mock_server.uri(),
    );

    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn node_and_embedded_lifecycle_handlers_isolate_files_and_keep_partial_state_for_posts() {
    let env = TestEnv::setup().await;
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let node = env.cached_action_dir("owner", "files", commit);
    std::fs::create_dir_all(&node).unwrap();
    std::fs::write(
        node.join("action.yml"),
        "name: files\nruns:\n  using: node24\n  pre: pre.cjs\n  main: main.cjs\n  post: post.cjs\n",
    )
    .unwrap();
    std::fs::write(node.join("common.cjs"), r#"const fs=require('fs');
        module.exports=stage=>{
          const names=['GITHUB_ENV','GITHUB_PATH','GITHUB_OUTPUT','GITHUB_STATE','GITHUB_STEP_SUMMARY'];
          const paths=names.map(name=>process.env[name]);
          if(paths.some(path=>fs.statSync(path).size!==0)) throw Error('nonempty handler file');
          if(new Set(paths.map(path=>path.slice(-36))).size!==1) throw Error('different suffixes');
          if(process.env.STATE_leak) throw Error('other action state leaked');
          fs.appendFileSync('file-identities',JSON.stringify({stage,action:process.env.GITHUB_ACTION,paths})+'\n');
          return fs;
        };"#).unwrap();
    std::fs::write(
        node.join("pre.cjs"),
        r#"const fs=require('./common.cjs')('pre');
        fs.appendFileSync(process.env.GITHUB_STATE,'pre_file='+process.env.GITHUB_STATE+'\n');"#,
    )
    .unwrap();
    std::fs::write(node.join("main.cjs"), r#"const fs=require('./common.cjs')('main');
        if(!process.env.STATE_pre_file || process.env.STATE_pre_file===process.env.GITHUB_STATE) throw Error('pre state lost or file reused');
        console.log('::save-state name=key::stream');
        fs.appendFileSync(process.env.GITHUB_STATE,'key=kept\nKEY=last\ninvalid state\nafter=lost\n');
        console.log('::set-output name=value::stream');
        fs.appendFileSync(process.env.GITHUB_OUTPUT,'value=first\nVALUE=main\n');"#).unwrap();
    std::fs::write(node.join("post.cjs"), r#"const fs=require('./common.cjs')('post');
        if(process.env.STATE_key!=='last' || process.env.STATE_KEY || process.env.STATE_after) throw Error('partial state differs');
        fs.writeFileSync(process.env.GITHUB_ACTION+'-post','done');"#).unwrap();
    let outer = env.cached_action_dir("owner", "outer", commit);
    std::fs::create_dir_all(&outer).unwrap();
    std::fs::write(
        outer.join("action.yml"),
        format!(
            r#"name: outer
runs:
  using: composite
  steps:
    - uses: owner/files@{commit}
      id: child
    - shell: bash
      if: always()
      run: test '${{{{ steps.child.outputs.value }}}}' = main
"#
        ),
    )
    .unwrap();
    let manifest = manifest_with_steps(
        vec![
            script_step("unrelated", r#"echo leak=bad > "$GITHUB_STATE""#),
            remote_action_step("node", "owner/files", commit),
            {
                let mut step = remote_action_step("outer", "owner/outer", commit);
                step["condition"] = "always()".into();
                step
            },
            script_step_if(
                "check",
                "test '${{ steps.node.outputs.value }}' = main",
                "always()",
            ),
        ],
        &env.mock_server.uri(),
    );

    assert_eq!(env.run(&manifest).await.unwrap().0, JobConclusion::Failed);
    for action in ["node", "outer"] {
        assert_eq!(
            std::fs::read_to_string(env.workspace.workspace_dir().join(format!("{action}-post")))
                .unwrap(),
            "done"
        );
    }
    let records =
        std::fs::read_to_string(env.workspace.workspace_dir().join("file-identities")).unwrap();
    let records: Vec<serde_json::Value> = records
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 6);
    let suffixes: std::collections::HashSet<_> = records
        .iter()
        .map(|record| {
            let path = record["paths"][0].as_str().unwrap();
            path[path.len() - 36..].to_string()
        })
        .collect();
    assert_eq!(suffixes.len(), 6);
}

#[tokio::test]
async fn empty_output_names_fail_before_later_assignments_and_later_parse_errors() {
    let env = TestEnv::setup().await;
    let mut write = script_step(
        "write",
        r#"printf 'before=kept\n=empty\nafter=lost\ninvalid\n' > "$GITHUB_OUTPUT""#,
    );
    write["continueOnError"] = true.into();
    let manifest = manifest_with_steps(
        vec![
            write,
            script_step(
                "check",
                "test '${{ steps.write.outputs.before }}' = kept; test -z '${{ steps.write.outputs.after }}'; test '${{ steps.write.outcome }}' = failure; test '${{ steps.write.conclusion }}' = success",
            ),
        ],
        &env.mock_server.uri(),
    );

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(result.conclusion, JobConclusion::Succeeded);
    let native: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/env_output_name_native.json")).unwrap();
    assert_eq!(result.step_results[0].annotations.len(), 2);
    assert_eq!(
        result.step_results[0].annotations[1].message,
        native["cases"][0]["expected"]["message"].as_str().unwrap()
    );
}

#[tokio::test]
async fn top_level_pre_and_post_outputs_do_not_leak_into_main_step_contexts() {
    let env = TestEnv::setup().await;
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let action = env.cached_action_dir("owner", "outputs", commit);
    std::fs::create_dir_all(&action).unwrap();
    std::fs::write(action.join("action.yml"), "name: outputs\nruns:\n  using: node24\n  pre: pre.cjs\n  main: main.cjs\n  post: post.cjs\n").unwrap();
    for stage in ["pre", "main", "post"] {
        std::fs::write(
            action.join(format!("{stage}.cjs")),
            format!("require('fs').appendFileSync(process.env.GITHUB_OUTPUT,'{stage}=value\\n');"),
        )
        .unwrap();
    }
    let mut manifest = manifest_with_steps(
        vec![
            script_step("first", "true"),
            remote_action_step("action", "owner/outputs", commit),
            script_step(
                "check",
                "test -z '${{ steps.first.outputs.pre }}'; test -z '${{ steps.action.outputs.pre }}'; test '${{ steps.action.outputs.main }}' = value",
            ),
        ],
        &env.mock_server.uri(),
    );
    manifest.job_outputs = Some(
        serde_json::json!({"first_pre":"${{ steps.first.outputs.pre }}", "pre":"${{ steps.action.outputs.pre }}", "main":"${{ steps.action.outputs.main }}", "post":"${{ steps.action.outputs.post }}"}),
    );

    let (conclusion, outputs) = env.run(&manifest).await.unwrap();

    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(
        outputs,
        std::collections::HashMap::from([("main".into(), "value".into())])
    );
}

#[tokio::test]
async fn empty_env_name_fails_but_later_steps_rebuild_the_expression_environment() {
    let env = TestEnv::setup().await;
    let mut write = script_step(
        "write",
        r#"printf '=accepted\nAFTER_EMPTY=lost\n' > "$GITHUB_ENV""#,
    );
    write["continueOnError"] = true.into();
    let manifest = manifest_with_steps(
        vec![
            write,
            script_step(
                "check",
                r#"
        test '${{ env[''] }}' = accepted
        test -z "${AFTER_EMPTY-}"
        python3 -c 'import os; assert "" not in os.environ'
    "#,
            ),
        ],
        &env.mock_server.uri(),
    );

    let result = env
        .run_result_with_cancel(&manifest, JobCancel::new())
        .await
        .unwrap();

    assert_eq!(
        result.conclusion,
        JobConclusion::Succeeded,
        "{}",
        serde_json::to_string(&result.step_results).unwrap()
    );
    assert_eq!(result.step_results[0].annotations.len(), 2);
    assert_eq!(
        result.step_results[0].annotations[1].message,
        "Value cannot be null. (Parameter 'name')"
    );
}

#[tokio::test]
async fn private_and_unnamed_step_contexts_do_not_publish_outputs_or_results() {
    let env = TestEnv::setup().await;
    let mut steps = Vec::new();
    for (id, name) in [
        ("generated", Some("__run_1")),
        ("empty", Some("")),
        ("unnamed", None),
    ] {
        let mut step = script_step(
            id,
            r#"echo hidden=value > "$GITHUB_OUTPUT"; echo PRIVATE_ENV=propagated > "$GITHUB_ENV""#,
        );
        step["contextName"] = name
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null);
        steps.push(step);
    }
    steps.push(script_step(
        "check",
        r#"test '${{ toJSON(steps) }}' = '{}'; test "$PRIVATE_ENV" = propagated"#,
    ));
    let manifest = manifest_with_steps(steps, &env.mock_server.uri());

    let result = env.run(&manifest).await.unwrap();

    assert_eq!(result.0, JobConclusion::Succeeded);
}

#[tokio::test]
async fn path_file_and_legacy_commands_use_the_job_culture_for_deduplication() {
    for (culture, expected) in [("en-US", "/ab:/a b"), ("th-TH", "/ab")] {
        let env = TestEnv::setup().await;
        let mut manifest = manifest_with_steps(
            vec![
                script_step("write", r#"printf '/a b\n/ab\n' > "$GITHUB_PATH""#),
                script_step(
                    "check",
                    &format!(
                        r#"python3 -c 'import os; assert os.environ["PATH"].startswith("{expected}:")'
            echo '::add-path::/a b'"#
                    ),
                ),
                script_step(
                    "check_legacy",
                    &format!(
                        r#"python3 -c 'import os; assert os.environ["PATH"].startswith("{}:")'"#,
                        if culture == "th-TH" {
                            "/a b"
                        } else {
                            "/a b:/ab"
                        }
                    ),
                ),
            ],
            &env.mock_server.uri(),
        );
        manifest.variables.insert(
            "SYSTEM.CULTURE".into(),
            serde_json::from_value(serde_json::json!({"value":culture,"isSecret":false})).unwrap(),
        );
        manifest
            .environment
            .insert("ACTIONS_ALLOW_UNSECURE_COMMANDS".into(), "true".into());

        let result = env.run(&manifest).await.unwrap();

        assert_eq!(result.0, JobConclusion::Succeeded, "{culture}");
    }
}

#[tokio::test]
async fn empty_name_failures_keep_the_current_context_and_rebuild_the_next_one() {
    let env = TestEnv::setup().await;
    let mut first = script_step(
        "first",
        r#"printf 'VALUE=global\n=first\n' > "$GITHUB_ENV""#,
    );
    first["environment"] = serde_json::json!({"VALUE":"declared"});
    first["continueOnError"] = serde_json::json!("${{ env[''] == '' && env.VALUE == 'global' }}");
    let mut second = script_step("second", r#"printf '=second\n' > "$GITHUB_ENV""#);
    second["continueOnError"] = serde_json::json!("${{ env[''] == 'first' }}");
    let mut manifest = manifest_with_steps(
        vec![
            first,
            second,
            script_step(
                "check",
                r#"test '${{ env[''] }}' = second; test '${{ steps.first.outcome }}' = failure; test '${{ steps.second.outcome }}' = failure"#,
            ),
        ],
        &env.mock_server.uri(),
    );

    manifest.environment.insert("VALUE".into(), "global".into());

    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn composite_outputs_and_failure_conditions_keep_the_parent_environment() {
    for tolerate_child in [false, true] {
        let env = TestEnv::setup().await;
        let action = env.workspace.workspace_dir().join("context-boundary");
        std::fs::create_dir_all(&action).unwrap();
        std::fs::write(
            action.join("action.yml"),
            format!(
                r#"name: contexts
outputs:
  original:
    value: ${{{{ env.VALUE }}}}
  empty:
    value: ${{{{ env[''] }}}}
runs:
  using: composite
  steps:
    - shell: bash
      continue-on-error: {}
      run: printf 'VALUE=new\n=accepted\nAFTER_EMPTY=lost\n' > "$GITHUB_ENV"
    - shell: bash
      if: always()
      run: test '${{{{ env[''] }}}}' = accepted; test '${{{{ env.VALUE }}}}' = new
"#,
                if tolerate_child {
                    "${{ env.VALUE == 'new' && env[''] == '' }}"
                } else {
                    "false"
                }
            ),
        )
        .unwrap();
        let mut composite = local_action_step("composite", "./context-boundary");
        composite["continueOnError"] =
            serde_json::json!("${{ env.VALUE == 'old' && env[''] == '' }}");
        let mut manifest = manifest_with_steps(
            vec![
                composite,
                script_step(
                    "check",
                    r#"test '${{ steps.composite.outputs.original }}' = old
        test -z '${{ steps.composite.outputs.empty }}'
        test '${{ env.VALUE }}' = new
        test '${{ env[''] }}' = accepted
        test -z "${AFTER_EMPTY-}""#,
                ),
            ],
            &env.mock_server.uri(),
        );
        manifest.environment.insert("VALUE".into(), "old".into());

        assert_eq!(
            env.run(&manifest).await.unwrap().0,
            JobConclusion::Succeeded,
            "tolerate_child={tolerate_child}"
        );
    }
}

#[tokio::test]
#[ignore]
async fn container_handlers_remap_fresh_files_and_apply_processing_failures() {
    use chimera::docker::container::JobContainerSpec;
    let env = TestEnv::setup().await;
    let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let node = env.cached_action_dir("owner", "container-files", commit);
    std::fs::create_dir_all(&node).unwrap();
    std::fs::write(
        node.join("action.yml"),
        "name: files\nruns:\n  using: node24\n  pre: pre.cjs\n  main: main.cjs\n  post: post.cjs\n",
    )
    .unwrap();
    for stage in ["pre", "main", "post"] {
        std::fs::write(node.join(format!("{stage}.cjs")), format!(r#"
const fs = require('fs');
const paths = ['GITHUB_ENV','GITHUB_PATH','GITHUB_OUTPUT','GITHUB_STATE','GITHUB_STEP_SUMMARY'].map(name => process.env[name]);
if (paths.some(path => !path.startsWith('/github/workflow/') || fs.statSync(path).size)) throw Error('bad command files');
fs.appendFileSync('container-file-identities', paths.join('\n')+'\n');
fs.appendFileSync(process.env.GITHUB_STATE, 'stage={stage}\n');
if ('{stage}' === 'main' && process.env.STATE_stage !== 'pre') throw Error('missing pre state');
if ('{stage}' === 'post' && process.env.STATE_stage !== 'main') throw Error('missing main state');
if ('{stage}' === 'post') fs.writeFileSync('container-node-post', 'done');
"#)).unwrap();
    }
    let check_paths = r#"for name in GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY; do
        eval 'file=$'"$name"
        case "$file" in /github/workflow/*) ;; *) exit 1 ;; esac
        test -f "$file" && test ! -s "$file"
        echo "$file" >> container-file-identities
    done"#;
    let docker = env.workspace.workspace_dir().join("docker-files");
    std::fs::create_dir_all(&docker).unwrap();
    std::fs::write(docker.join("action.yml"), "name: files\nruns:\n  using: docker\n  image: docker://alpine:3.19\n  entrypoint: sh\n  args:\n    - /github/workspace/docker-files/main.sh\n").unwrap();
    std::fs::write(
        docker.join("main.sh"),
        format!(
            r#"set -eu
{check_paths}
printf 'FROM_DOCKER=kept\ninvalid docker\nLOST=bad\n' > "$GITHUB_ENV"
echo value=docker > "$GITHUB_OUTPUT"
"#
        ),
    )
    .unwrap();
    let composite = env.workspace.workspace_dir().join("composite-files");
    std::fs::create_dir_all(&composite).unwrap();
    std::fs::write(
        composite.join("action.yml"),
        format!(
            r#"name: files
runs:
  using: composite
  steps:
    - shell: sh
      run: |
{}
        test "$FROM_DOCKER" = kept
        test -z "${{LOST-}}"
        printf 'FROM_COMPOSITE=kept\ninvalid composite\n' > "$GITHUB_ENV"
"#,
            check_paths
                .lines()
                .map(|line| format!("        {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
    let mut bad_script = script_step(
        "script",
        &format!(
            r#"{check_paths}
printf 'FROM_SCRIPT=kept\ninvalid script\n' > "$GITHUB_ENV"
"#
        ),
    );
    bad_script["continueOnError"] = true.into();
    let mut bad_docker = local_action_step("docker", "./docker-files");
    bad_docker["continueOnError"] = true.into();
    let mut bad_composite = local_action_step("composite", "./composite-files");
    bad_composite["continueOnError"] = true.into();
    let manifest = manifest_with_steps(
        vec![
            bad_script,
            remote_action_step("node", "owner/container-files", commit),
            bad_docker,
            bad_composite,
            script_step(
                "check",
                r#"test "$FROM_SCRIPT" = kept
        test "$FROM_DOCKER" = kept
        test "$FROM_COMPOSITE" = kept
        test '${{ steps.docker.outputs.value }}' = docker
        test -z "${LOST-}""#,
            ),
        ],
        &env.mock_server.uri(),
    );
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
    let post_ran = env
        .workspace
        .workspace_dir()
        .join("container-node-post")
        .exists();
    let paths = std::fs::read_to_string(
        env.workspace
            .workspace_dir()
            .join("container-file-identities"),
    );
    resources.cleanup().await;

    assert_eq!(result.unwrap().0, JobConclusion::Succeeded);
    assert!(post_ran);
    let paths = paths.unwrap();
    let paths: Vec<_> = paths.lines().collect();
    assert_eq!(paths.len(), 30);
    assert_eq!(
        paths.iter().collect::<std::collections::HashSet<_>>().len(),
        30
    );
    for handler in paths.chunks(5) {
        assert_eq!(
            handler
                .iter()
                .map(|path| &path[path.len() - 36..])
                .collect::<std::collections::HashSet<_>>()
                .len(),
            1
        );
    }
}
