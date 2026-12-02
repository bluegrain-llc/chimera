use std::collections::HashMap;

use super::ExprContext;
use super::value::{Value, ordinal_ignore_case};

pub(super) fn from_json(value: &serde_json::Value) -> Value {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(value) => Value::Bool(*value),
        serde_json::Value::Number(value) => Value::Number(value.as_f64().unwrap_or(f64::NAN)),
        serde_json::Value::String(value) => Value::String(value.clone()),
        serde_json::Value::Array(values) => Value::array(values.iter().map(from_json).collect()),
        serde_json::Value::Object(values) => Value::object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), from_json(value)))
                .collect(),
        ),
    }
}

fn string_map(values: &HashMap<String, String>) -> Vec<(String, Value)> {
    let mut entries: Vec<_> = values
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    entries.sort_by(|(left, _), (right, _)| left.cmp(right));
    entries
}

fn insert(entries: &mut Vec<(String, Value)>, key: &str, value: Value, replace: bool) {
    if let Some((_, old)) = entries
        .iter_mut()
        .find(|(name, _)| ordinal_ignore_case(name, key).is_eq())
    {
        if replace {
            *old = value;
        }
    } else {
        entries.push((key.into(), value));
    }
}

fn object_entries(root: &Value, key: &str) -> Vec<(String, Value)> {
    let Value::Object(root) = root else {
        return Vec::new();
    };
    root.entries
        .iter()
        .find_map(|(name, value)| {
            if ordinal_ignore_case(name, key).is_eq()
                && let Value::Object(value) = value
            {
                return Some(value.entries.clone());
            }
            None
        })
        .unwrap_or_default()
}

pub(super) fn snapshot(ctx: &ExprContext<'_>) -> Value {
    let root = from_json(ctx.context_data);
    let mut entries = match &root {
        Value::Object(object) => object.entries.clone(),
        _ => Vec::new(),
    };
    let env = ctx.expression_env.as_ref().unwrap_or(ctx.env);
    insert(
        &mut entries,
        "env",
        Value::object_with_case(string_map(env), !cfg!(windows)),
        true,
    );
    insert(
        &mut entries,
        "secrets",
        Value::object(string_map(ctx.secrets)),
        true,
    );

    let mut github = object_entries(&root, "github");
    // Only expression metadata belongs in github; command files and process-only
    // variables such as GITHUB_OUTPUT must never appear in the context snapshot.
    for key in [
        "action",
        "action_path",
        "action_ref",
        "action_repository",
        "action_status",
        "workspace",
        "event_path",
        "workflow",
        "run_id",
        "run_number",
        "run_attempt",
        "job",
        "actor",
        "repository",
        "repository_owner",
        "event_name",
        "sha",
        "ref",
        "server_url",
        "api_url",
        "graphql_url",
        "ref_name",
        "ref_type",
        "ref_protected",
        "base_ref",
        "head_ref",
        "actor_id",
        "triggering_actor",
        "repository_id",
        "repository_owner_id",
        "retention_days",
        "workflow_ref",
        "workflow_sha",
    ] {
        if let Some(value) = ctx.env.get(&format!("GITHUB_{}", key.to_ascii_uppercase())) {
            insert(
                &mut github,
                key,
                Value::String(value.clone()),
                matches!(key, "action" | "action_path"),
            );
        }
    }
    insert(&mut entries, "github", Value::object(github), true);
    let mut runner = object_entries(&root, "runner");
    for key in [
        "os",
        "arch",
        "name",
        "temp",
        "tool_cache",
        "environment",
        "debug",
        "workspace",
    ] {
        if let Some(value) = ctx.env.get(&format!("RUNNER_{}", key.to_ascii_uppercase())) {
            insert(&mut runner, key, Value::String(value.clone()), false);
        }
    }
    insert(&mut entries, "runner", Value::object(runner), true);

    let mut inputs = Vec::new();
    for (name, value) in ctx
        .env
        .iter()
        .filter(|_| ctx.action_inputs || ctx.expression_env.is_none())
    {
        if let Some(name) = name.strip_prefix("INPUT_") {
            insert(
                &mut inputs,
                &name.to_ascii_lowercase(),
                Value::String(value.clone()),
                true,
            );
        }
    }
    if ctx.action_inputs || !inputs.is_empty() {
        insert(&mut entries, "inputs", Value::object(inputs), true);
    }

    let mut steps = Vec::new();
    let mut names: Vec<_> = ctx
        .step_outputs
        .keys()
        .chain(ctx.step_outcomes.keys())
        .cloned()
        .collect();
    names.sort();
    names.dedup();
    for name in names {
        let outputs = ctx
            .step_outputs
            .get(&name)
            .map(string_map)
            .unwrap_or_default();
        let mut step = vec![("outputs".into(), Value::object(outputs))];
        if let Some(outcome) = ctx.step_outcomes.get(&name) {
            step.push(("outcome".into(), Value::String(outcome.outcome.clone())));
            step.push((
                "conclusion".into(),
                Value::String(outcome.conclusion.clone()),
            ));
        }
        insert(&mut steps, &name, Value::object(step), true);
    }
    insert(&mut entries, "steps", Value::object(steps), true);
    insert(&mut entries, "vars", Value::object(Vec::new()), false);
    Value::object(entries)
}
