use super::expression_test::{ctx_with_env, ctx_with_json, empty_ctx};
use super::*;

#[test]
fn reference_numeric_coercion_and_nan_comparisons() {
    for (expression, expected) in [
        ("null == 0", true),
        ("null == false", true),
        ("null == ''", true),
        ("true == '1'", true),
        ("false == '  '", true),
        ("'01' == 1", true),
        ("'2' < 10", true),
        ("'2' < '10'", false),
        ("'x' < 10", false),
        ("'x' >= 0", false),
        ("'x' == 0", false),
        ("'x' != 0", true),
        ("'0xff' == 255", true),
        ("'0Xff' == 255", false),
        ("'0o10' == 8", true),
        ("'0xffffffff' == -1", true),
        ("'0x100000000' == 0", false),
        ("'1e3' == 1000", true),
        ("'1,000' == 1000", false),
        ("NaN == NaN", false),
        ("NaN != NaN", true),
        ("!NaN", true),
        ("NaN < 1", false),
        ("NaN >= 1", false),
        ("null <= null", true),
        ("null < null", false),
        ("false < true", true),
        ("true > null", true),
        ("Infinity > 1", true),
        ("-Infinity < -1", true),
        (".5 == +0.5", true),
    ] {
        assert_eq!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .is_truthy(),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn collection_identity_survives_context_and_member_access() {
    let data = serde_json::json!({"matrix":{"first":{"items":[1,2]},"second":{"items":[1,2]}}});
    let ctx = ctx_with_json(&data);
    for (expression, expected) in [
        ("matrix == matrix", true),
        ("matrix.first == matrix.first", true),
        ("(matrix).first.items == matrix.first.items", true),
        ("matrix.first == matrix.second", false),
        ("fromJSON('[1]') == fromJSON('[1]')", false),
        ("matrix.first.items.* == matrix.first.items.*", false),
        ("matrix.first <= matrix.first", true),
        ("matrix.first > matrix.first", false),
        ("matrix.first < matrix.second", false),
        ("matrix.first == 'Object'", false),
        ("contains(matrix.first.items, true)", true),
    ] {
        assert_eq!(
            parse_and_eval(expression, &ctx).unwrap().is_truthy(),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn ordinal_case_comparison_and_surrogate_order() {
    for expression in [
        "'Hello' == 'hello'",
        "'Ä' == 'ä'",
        "'ᾀ' == 'ᾈ'",
        "'ᾳ' == 'ᾼ'",
        "contains('xᾐ', 'ᾘ')",
        "endsWith('xῳ', 'ῼ')",
        "'σ' == 'ς'",
        "'Z' < 'a' == false",
        "'𐀀' > ''",
    ] {
        assert!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .is_truthy(),
            "{expression}"
        );
    }
    for expression in ["'ß' == 'SS'", "'ı' == 'I'", "'K' == 'K'"] {
        assert!(
            !parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .is_truthy(),
            "{expression}"
        );
    }
}

#[test]
fn primitive_string_conversion_and_g15_numbers() {
    for (expression, expected) in [
        ("format('{0}/{1}/{2}', null, true, false)", "/true/false"),
        (
            "format('{0}/{1}', fromJSON('[]'), fromJSON('{}'))",
            "Array/Object",
        ),
        ("1e-6", "1E-06"),
        ("1e15", "1E+15"),
        ("1e14", "100000000000000"),
        ("1.2345678901234567", "1.23456789012346"),
        ("-0", "-0"),
        ("NaN", "NaN"),
        ("toJSON(NaN)", "NaN"),
        ("toJSON(Infinity)", "Infinity"),
    ] {
        assert_eq!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .to_display(),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn formatting_is_parsed_once_and_arguments_are_lazy() {
    for (expression, expected) in [
        ("format('{0} {1}', '{1}', 'second')", "{1} second"),
        ("format('{{0}} {0}', 'value')", "{0} value"),
        ("format('{{{0}}}', 'x')", "{x}"),
        ("format('{00:}', 'x')", "x"),
        ("format('{0}-{0}', 'x')", "x-x"),
        ("format('constant', fromJSON('invalid'))", "constant"),
        ("format('{1}', fromJSON('invalid'), 'second')", "second"),
        ("format('{0}', '{{{}')", "{{{}"),
    ] {
        assert_eq!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .to_display(),
            expected,
            "{expression}"
        );
    }
    for expression in [
        "format('{')",
        "format('}')",
        "format('{0')",
        "format('{1}', 'x')",
        "format('{256}', 'x')",
        "format('{0:N2}', 1)",
        "format('{ 0}', 'x')",
        "format('{0,2}', 'x')",
    ] {
        assert!(
            parse_and_eval(expression, &empty_ctx()).is_err(),
            "{expression}"
        );
    }
}

#[test]
fn whole_contexts_serialize_available_values_without_losing_types() {
    let data = serde_json::json!({
        "github":{"repository":"owner/repo","ref_protected":true}, "vars":{"Name":"value"},
        "inputs":{"flag":true,"count":2}, "needs":{"setup":{"result":"success"}},
        "matrix":{"item":[1,2]}, "strategy":{"job-index":0}, "job":{"status":"success"}
    });
    let mut ctx = ctx_with_json(&data);
    let env = HashMap::from([
        ("RUNNER_OS".into(), "Linux".into()),
        ("GITHUB_OUTPUT".into(), "command-file".into()),
    ]);
    ctx.env = &env;
    ctx.expression_env = Some(HashMap::from([("Declared".into(), "env-value".into())]));
    let secrets = HashMap::from([("Key".into(), "synthetic".into())]);
    ctx.secrets = &secrets;
    let outputs = HashMap::from([(
        "Build".into(),
        HashMap::from([("Version".into(), "v1".into())]),
    )]);
    ctx.step_outputs = &outputs;
    let outcomes = HashMap::from([(
        "Build".into(),
        StepOutcome {
            outcome: "success".into(),
            conclusion: "success".into(),
        },
    )]);
    ctx.step_outcomes = &outcomes;
    for name in [
        "github", "vars", "inputs", "needs", "matrix", "strategy", "job", "env", "runner",
        "secrets", "steps",
    ] {
        let json = parse_and_eval(&format!("toJSON({name})"), &ctx)
            .unwrap()
            .to_display();
        assert!(
            serde_json::from_str::<serde_json::Value>(&json)
                .unwrap()
                .is_object(),
            "{name}: {json}"
        );
    }
    for expression in [
        "INPUTS.flag == true",
        "github.ref_protected == true",
        "STEPS.build.OUTPUTS.version == 'v1'",
        "vars.name == 'value'",
        "secrets.key == 'synthetic'",
        "env.Declared == 'env-value'",
        "runner.os == 'Linux'",
    ] {
        assert!(
            parse_and_eval(expression, &ctx).unwrap().is_truthy(),
            "{expression}"
        );
    }
    assert_eq!(parse_and_eval("github.output", &ctx).unwrap(), Value::Null);
    assert_eq!(parse_and_eval("env.RUNNER_OS", &ctx).unwrap(), Value::Null);
    if !cfg!(windows) {
        assert_eq!(parse_and_eval("env.declared", &ctx).unwrap(), Value::Null);
    }
}

#[test]
fn array_indices_coerce_to_nonnegative_integer_indices() {
    for expression in [
        "fromJSON('[10,20]')[true] == 20",
        "fromJSON('[10,20]')[null] == 10",
        "fromJSON('[10,20]')['1.9'] == 20",
        "fromJSON('[10,20]')[-0] == 10",
        "fromJSON('{\"true\":1}').true == 1",
    ] {
        assert!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .is_truthy(),
            "{expression}"
        );
    }
    assert_eq!(
        parse_and_eval("fromJSON('[10]')[-1]", &empty_ctx()).unwrap(),
        Value::Null
    );
}

#[test]
fn logical_and_collection_functions_skip_unused_arguments() {
    for (expression, expected) in [
        ("true || fromJSON('invalid')", "true"),
        ("false && fromJSON('invalid')", "false"),
        ("contains(fromJSON('[]'), fromJSON('invalid'))", "false"),
        ("contains(fromJSON('{}'), fromJSON('invalid'))", "false"),
        ("join(fromJSON('[1]'), fromJSON('invalid'))", "1"),
        ("join('a', fromJSON('invalid'))", "a"),
        ("join('[1,2]')", "[1,2]"),
        ("join(fromJSON('[1,2]'), fromJSON('{}'))", "1,2"),
    ] {
        assert_eq!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .to_display(),
            expected,
            "{expression}"
        );
    }
    let env = HashMap::from([("INPUT_OWN".into(), "value".into())]);
    assert_eq!(
        parse_and_eval("inputs.own", &ctx_with_env(&env))
            .unwrap()
            .to_display(),
        "value"
    );
}

#[test]
fn case_requires_boolean_conditions_and_evaluates_only_the_selected_branch() {
    for (expression, expected) in [
        ("case(true, 'selected', fromJSON('invalid'))", "selected"),
        ("case(false, fromJSON('invalid'), 'default')", "default"),
        (
            "case(false, fromJSON('invalid'), true, 'second', fromJSON('invalid'))",
            "second",
        ),
    ] {
        assert_eq!(
            parse_and_eval(expression, &empty_ctx())
                .unwrap()
                .to_display(),
            expected
        );
    }
    for expression in ["case(1, 'yes', 'no')", "case(true, 1, false, 2)"] {
        assert!(
            parse_and_eval(expression, &empty_ctx()).is_err(),
            "{expression}"
        );
    }
    let data = serde_json::json!({"matrix":{"items":[1]}});
    assert!(
        parse_and_eval("case(true, matrix, null) == matrix", &ctx_with_json(&data))
            .unwrap()
            .is_truthy()
    );
}

#[test]
fn function_names_and_arity_are_validated_even_in_unused_branches() {
    for expression in [
        "true || unknownFunction()",
        "false && contains('x')",
        "format('unused', success(1))",
        "join('x', ',', 'extra')",
    ] {
        assert!(
            parse_and_eval(expression, &empty_ctx()).is_err(),
            "{expression}"
        );
    }
}

#[test]
fn string_tokens_reject_whole_collections_but_format_can_convert_them() {
    let data = serde_json::json!({"matrix":{"items":[1]}});
    let ctx = ctx_with_json(&data);
    assert!(resolve_template("${{ matrix }}", &ctx).is_err());
    assert!(resolve_expression("${{ matrix.items }}", &ctx).is_err());
    assert_eq!(
        resolve_template("items=${{ matrix.items }}", &ctx).unwrap(),
        "items=Array"
    );
}

#[test]
fn process_input_variables_do_not_shadow_workflow_inputs_and_empty_actions_are_isolated() {
    let data = serde_json::json!({"inputs":{"parent":true}});
    let env = HashMap::from([("INPUT_PARENT".into(), "process".into())]);
    let mut ctx = ctx_with_json(&data);
    ctx.env = &env;
    ctx.expression_env = Some(HashMap::new());
    assert_eq!(
        parse_and_eval("inputs.parent", &ctx).unwrap(),
        Value::Bool(true)
    );
    let empty = HashMap::new();
    assert_eq!(
        parse_and_eval("inputs.parent", &ctx.clone().with_inputs(&empty)).unwrap(),
        Value::Null
    );
    assert_eq!(
        parse_and_eval("toJSON(inputs)", &ctx.with_inputs(&empty))
            .unwrap()
            .to_display(),
        "{}"
    );
}

#[test]
fn from_json_retains_property_order_for_serialization() {
    assert_eq!(
        parse_and_eval(
            r#"toJSON(fromJSON('{"z":1,"a":[true,null],"z":2}'))"#,
            &empty_ctx()
        )
        .unwrap()
        .to_display(),
        "{\n  \"z\": 2,\n  \"a\": [\n    true,\n    null\n  ]\n}"
    );
}
