mod common;

use chimera::job::client::JobConclusion;
use common::*;
use serde_json::json;
use std::collections::HashMap;

#[tokio::test]
async fn whole_contexts_preserve_types_and_keep_process_environment_separate() {
    let env = TestEnv::setup().await;
    let context = json!({
        "github":{"repository":"owner/repo","ref_protected":true},
        "inputs":{"enabled":true,"count":2}, "vars":{"Release":"v1"},
        "secrets":{"SYNTHETIC":"fake-secret"}, "needs":{"setup":{"result":"success"}},
        "matrix":{"item":{"name":"fixture","values":[1,2]}}, "strategy":{"job-index":0}
    });
    let names = [
        "env", "runner", "inputs", "secrets", "vars", "steps", "github", "needs", "matrix",
        "strategy", "job",
    ];
    let mut own_env: HashMap<String, String> = names
        .iter()
        .map(|name| {
            (
                format!("WHOLE_{}", name.to_uppercase()),
                format!("${{{{ toJSON({name}) }}}}"),
            )
        })
        .collect();
    own_env.insert("LOCAL".into(), "step".into());
    let mut manifest = manifest_with_steps_and_context(
        vec![
            script_step("write", "echo 'version=v1' >> \"$GITHUB_OUTPUT\""),
            script_step_env(
                "check",
                r#"python3 - <<'PY'
import json,os
contexts={name:json.loads(os.environ['WHOLE_'+name.upper()]) for name in ['env','runner','inputs','secrets','vars','steps','github','needs','matrix','strategy','job']}
assert all(isinstance(value,dict) for value in contexts.values()), contexts
assert contexts['env']=={'BASE':'job','CaseName':'mixed'}, contexts['env']
assert contexts['inputs']=={'enabled':True,'count':2}
assert contexts['github']['ref_protected'] is True
assert contexts['secrets']=={'SYNTHETIC':'fake-secret'}
assert contexts['vars']=={'Release':'v1'}
assert contexts['steps']['write']['outputs']=={'version':'v1'}
assert contexts['steps']['write']['outcome']=='success'
assert contexts['job']['status']=='success'
assert contexts['needs']['setup']['result']=='success'
assert contexts['matrix']['item']['values']==[1,2]
assert contexts['strategy']['job-index']==0
assert contexts['runner']['os']=='Linux'
assert 'output' not in contexts['github']
step_env=json.loads(r'''${{ toJSON(env) }}''')
assert step_env['LOCAL']=='step'
assert set(step_env)=={'BASE','CaseName','LOCAL'}|{'WHOLE_'+name.upper() for name in contexts}, step_env.keys()
assert '${{ env.casename }}'==''
assert '${{ env.CaseName }}'=='mixed'
PY"#,
                own_env,
            ),
        ],
        &env.mock_server.uri(),
        context,
    );
    manifest.environment = HashMap::from([
        ("BASE".into(), "job".into()),
        ("CaseName".into(), "mixed".into()),
    ]);
    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn step_condition_sees_resolved_own_env_and_resolved_data_is_not_reinterpreted() {
    let env = TestEnv::setup().await;
    let mut check = script_step_env(
        "check",
        "test \"$COPY\" = '$'\"{{ unknownFunction() }}\"\necho 'reached=yes' >> \"$GITHUB_OUTPUT\"",
        HashMap::from([
            ("FLAG".into(), "${{ env.BASE }}".into()),
            ("COPY".into(), "${{ steps.write.outputs.literal }}".into()),
        ]),
    );
    check["condition"] = "env.FLAG == 'ready'".into();
    let mut manifest = manifest_with_steps(
        vec![
            script_step(
                "write",
                "printf 'literal=$%s\\n' '{{ unknownFunction() }}' >> \"$GITHUB_OUTPUT\"",
            ),
            check,
        ],
        &env.mock_server.uri(),
    );
    manifest.environment.insert("BASE".into(), "ready".into());
    manifest.job_outputs = Some(json!({"reached":"${{ steps.check.outputs.reached }}"}));
    let (conclusion, outputs) = env.run(&manifest).await.unwrap();
    assert_eq!(conclusion, JobConclusion::Succeeded);
    assert_eq!(outputs.get("reached").map(String::as_str), Some("yes"));
}

#[tokio::test]
async fn malformed_step_environment_fails_before_a_false_condition() {
    let env = TestEnv::setup().await;
    let mut step = script_step_env(
        "invalid",
        "exit 99",
        HashMap::from([("BAD".into(), "${{ format('{') }}".into())]),
    );
    step["condition"] = "false".into();
    let manifest = manifest_with_steps(vec![step], &env.mock_server.uri());
    assert_eq!(env.run(&manifest).await.unwrap().0, JobConclusion::Failed);
}

#[tokio::test]
async fn composite_whole_inputs_and_env_keep_the_action_scope() {
    let env = TestEnv::setup().await;
    let action = env.workspace.workspace_dir().join("action");
    std::fs::create_dir_all(&action).unwrap();
    std::fs::write(
        action.join("action.yml"),
        r#"name: scope
inputs:
  own:
    default: action-value
runs:
  using: composite
  steps:
    - shell: bash
      if: env.SUB == 'nested'
      env:
        SUB: nested
      run: |
        python3 - <<'PY'
        import json
        inputs=json.loads(r'''${{ toJSON(inputs) }}''')
        assert inputs=={'own':'action-value','extra-name':'extra-value'},inputs
        env=json.loads(r'''${{ toJSON(env) }}''')
        assert env=={'GLOBAL':'job','OUTER':'caller','SUB':'nested'},env
        PY
"#,
    )
    .unwrap();
    let mut step = local_action_step("scope", "./action");
    step["environment"] = json!({"OUTER":"caller"});
    step["inputs"] = json!({"extra-name":"extra-value"});
    let mut manifest = manifest_with_steps_and_context(
        vec![step],
        &env.mock_server.uri(),
        json!({"inputs":{"parent":true}}),
    );
    manifest.environment.insert("GLOBAL".into(), "job".into());
    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}

#[tokio::test]
async fn nested_action_inputs_use_the_parent_scope_and_include_empty_declared_inputs() {
    let env = TestEnv::setup().await;
    for name in ["outer", "inner"] {
        std::fs::create_dir_all(env.workspace.workspace_dir().join(name)).unwrap();
    }
    std::fs::write(
        env.workspace.workspace_dir().join("outer/action.yml"),
        r#"name: outer
inputs:
  value:
    default: parent
runs:
  using: composite
  steps:
    - uses: ./inner
      with:
        copied: ${{ inputs.value }}
"#,
    )
    .unwrap();
    std::fs::write(
        env.workspace.workspace_dir().join("inner/action.yml"),
        r#"name: inner
inputs:
  copied: {}
  empty: {}
runs:
  using: composite
  steps:
    - shell: bash
      run: |
        python3 - <<'PYTHON'
        import json
        inputs=json.loads(r"""${{ toJSON(inputs) }}""")
        assert inputs=={'copied':'parent','empty':''},inputs
        PYTHON
"#,
    )
    .unwrap();
    let manifest = manifest_with_steps_and_context(
        vec![local_action_step("scope", "./outer")],
        &env.mock_server.uri(),
        json!({"inputs":{"value":"workflow"}}),
    );
    assert_eq!(
        env.run(&manifest).await.unwrap().0,
        JobConclusion::Succeeded
    );
}
