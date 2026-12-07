use futures::{executor::block_on, FutureExt};
use indexmap::IndexMap;
use lpe::{EvalOptions, Result, Runtime, Value};
use serde_json::json;
use std::{cell::Cell, rc::Rc};

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn invoke(rt: &mut Runtime, receiver: &Value, name: &str, args: Vec<Value>) -> Result<Value> {
    let env = rt.global_env();
    let mut call = vec![receiver.clone(), text(name)];
    call.extend(args);
    block_on(rt.call_value(Value::Builtin("invoke".into()), call, env))
}

fn quote(rt: &mut Runtime, value: &Value) -> Result<Value> {
    let literal = rt.ast_literal(value.clone());
    rt.eval_ast(&json!(["q", literal]), &EvalOptions::default())
}

fn runtime(pattern: &str, flags: &str) -> (Runtime, Value) {
    let mut rt = Runtime::new();
    let re = rt.regexp(pattern, flags).unwrap();
    rt.set_global("re", re.clone());
    (rt, re)
}

#[test]
fn host_values_are_typed_identity_handles_without_a_global_constructor() {
    let (mut rt, re) = runtime("a", "");
    assert!(matches!(re, Value::RegExp(_)));
    let other = rt.regexp("a", "").unwrap();
    assert!(rt.equal(&re, &re.clone(), true));
    assert!(!rt.equal(&re, &other, true));
    assert_eq!(rt.eval("classOf(re)").unwrap(), text("[object RegExp]"));
    assert_eq!(rt.eval("isObj(re)").unwrap(), Value::Bool(true));
    assert!(!rt
        .lookup(rt.global_env(), "RegExp", &EvalOptions::default(), true)
        .unwrap()
        .is_callable());
}

#[test]
fn last_index_is_own_non_enumerable_writable_and_non_deletable() {
    let (mut rt, re) = runtime("a", "g");
    assert!(rt.has_own(&re, "lastIndex"));
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(0.0));
    assert_eq!(rt.keys(&re), Vec::<String>::new());
    rt.set(&re, "lastIndex", text("2")).unwrap();
    for error in [
        rt.delete(&re, "lastIndex").unwrap_err(),
        rt.eval("del(re, q(lastIndex))").unwrap_err(),
    ] {
        assert_eq!(error.kind, "TypeError");
        assert_eq!(
            error.message,
            "Cannot delete property 'lastIndex' of [object RegExp]"
        );
    }
    assert_eq!(rt.get(&re, "lastIndex"), text("2"));
    rt.set(&re, "extra", Value::Bool(true)).unwrap();
    rt.set(&re, "2", Value::Null).unwrap();
    assert_eq!(rt.keys(&re), vec!["2", "extra"]);
    assert!(rt.delete(&re, "extra").unwrap());
    for key in ["source", "flags", "global", "test", "exec", "toString"] {
        assert_eq!(rt.get(&re, key), Value::Undefined, "{key}");
    }
    assert_eq!(
        rt.eval("get_in(re, [\"source\"])").unwrap(),
        Value::Undefined
    );
    rt.set(&re, "source", text("b")).unwrap();
    assert_eq!(rt.get(&re, "source"), text("b"));
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        text("/b/g")
    );
}

#[test]
fn display_escapes_source_and_canonicalizes_flags() {
    for (pattern, flags, expected) in [
        ("", "", "/(?:)/"),
        ("a/b", "mig", "/a\\/b/gim"),
        (r"a\/b", "", r"/a\/b/"),
        ("a\nb\rc\u{2028}d\u{2029}", "", "/a\\nb\\rc\\u2028d\\u2029/"),
        ("\\\n", "", "/\\n/"),
    ] {
        let (mut rt, re) = runtime(pattern, flags);
        assert_eq!(
            invoke(&mut rt, &re, "toString", vec![]).unwrap(),
            text(expected)
        );
        assert_eq!(quote(&mut rt, &re).unwrap(), text(expected));
    }
    let mut rt = Runtime::new();
    for (pattern, flags) in [("[", ""), ("a", "gg"), ("a", "uv"), ("a", "z")] {
        assert_eq!(rt.regexp(pattern, flags).unwrap_err().kind, "SyntaxError");
    }
}

#[test]
fn global_and_sticky_exec_update_utf16_offsets_and_reset_on_failure() {
    for flags in ["g", "y", "gy"] {
        let (mut rt, re) = runtime("a", flags);
        rt.set(&re, "lastIndex", Value::Number(2.0)).unwrap();
        let found = invoke(&mut rt, &re, "exec", vec![text("\u{1f600}a")]).unwrap();
        assert_eq!(rt.get(&found, "index"), Value::Number(2.0));
        assert_eq!(rt.get(&found, "input"), text("\u{1f600}a"));
        assert_eq!(rt.get(&found, "0"), text("a"));
        assert_eq!(rt.get(&re, "lastIndex"), Value::Number(3.0));
        assert_eq!(
            invoke(&mut rt, &re, "exec", vec![text("\u{1f600}a")]).unwrap(),
            Value::Null
        );
        assert_eq!(rt.get(&re, "lastIndex"), Value::Number(0.0));
    }
    let (mut rt, re) = runtime("a", "y");
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("ba")]).unwrap(),
        Value::Bool(false)
    );
    let (mut rt, re) = runtime("a", "g");
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("ba")]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(2.0));
}

#[test]
fn last_index_uses_to_length_and_non_global_still_coerces_it() {
    let (mut rt, re) = runtime("a", "");
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.register_sync_host("indexValue", move |_, _| {
        count.set(count.get() + 1);
        Ok(Value::Number(100.0))
    });
    let hook = rt
        .lookup(rt.global_env(), "indexValue", &EvalOptions::default(), true)
        .unwrap();
    let index = rt.object(IndexMap::from([("valueOf".into(), hook)]));
    rt.set(&re, "lastIndex", index.clone()).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("a")]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(rt.get(&re, "lastIndex"), index);
    for (index, expected) in [
        (Value::Number(-1.0), true),
        (Value::Number(f64::NAN), true),
        (Value::Number(0.9), true),
        (text("1.9"), false),
        (Value::Number(f64::INFINITY), false),
    ] {
        let (mut rt, re) = runtime("a", "g");
        rt.set(&re, "lastIndex", index).unwrap();
        assert_eq!(
            invoke(&mut rt, &re, "test", vec![text("a")]).unwrap(),
            Value::Bool(expected)
        );
        assert_eq!(
            rt.get(&re, "lastIndex"),
            Value::Number(if expected { 1.0 } else { 0.0 })
        );
    }
}

#[test]
fn empty_matches_do_not_advance_last_index() {
    let (mut rt, re) = runtime("", "g");
    for _ in 0..2 {
        let found = invoke(&mut rt, &re, "exec", vec![text("a")]).unwrap();
        assert_eq!(rt.get(&found, "0"), text(""));
        assert_eq!(rt.get(&re, "lastIndex"), Value::Number(0.0));
    }
}

#[test]
fn unicode_and_legacy_matching_keep_distinct_code_unit_semantics() {
    for (flags, expected, end) in [
        ("g", Value::Utf16(vec![0xd83d]), 1.0),
        ("gu", text("\u{1f600}"), 2.0),
    ] {
        let (mut rt, re) = runtime(".", flags);
        let found = invoke(&mut rt, &re, "exec", vec![text("\u{1f600}")]).unwrap();
        assert_eq!(rt.get(&found, "0"), expected);
        assert_eq!(rt.get(&re, "lastIndex"), Value::Number(end));
    }
}

#[test]
fn captures_include_named_groups_indices_and_unmatched_undefined() {
    let (mut rt, re) = runtime("(?<letter>a)(b)?", "d");
    let found = invoke(&mut rt, &re, "exec", vec![text("\u{1f600}a")]).unwrap();
    assert_eq!(rt.get(&found, "2"), Value::Undefined);
    assert_eq!(rt.get(&rt.get(&found, "groups"), "letter"), text("a"));
    let indices = rt.get(&found, "indices");
    let named = rt.get(&rt.get(&indices, "groups"), "letter");
    assert_eq!(named, rt.get(&indices, "1"));
    assert_eq!(rt.to_json(&named).unwrap(), json!([2.0, 3.0]));
    assert_eq!(rt.get(&indices, "2"), Value::Undefined);
}

#[test]
fn input_coercion_precedes_last_index_coercion_and_reads_live_properties() {
    let (mut rt, re) = runtime("a", "g");
    let input = rt
        .eval("{toString=fn(x, begin(assoc_in(re, [\"lastIndex\"], 1), \"aa\"))}")
        .unwrap();
    let found = invoke(&mut rt, &re, "exec", vec![input]).unwrap();
    assert_eq!(rt.get(&found, "index"), Value::Number(1.0));
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(2.0));
}

#[test]
fn own_overrides_are_live_and_test_uses_exec_abstraction() {
    let (mut rt, re) = runtime("a", "");
    let exec = rt.eval("fn(x, null)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("a")]).unwrap(),
        Value::Bool(false)
    );
    let exec = rt.eval("fn(x, {})").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("b")]).unwrap(),
        Value::Bool(true)
    );
    let exec = rt.eval("fn(x, 1)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("a")])
            .unwrap_err()
            .kind,
        "TypeError"
    );
    rt.set(&re, "exec", Value::Null).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("a")]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        invoke(&mut rt, &re, "exec", vec![text("a")])
            .unwrap_err()
            .kind,
        "TypeError"
    );
    assert!(rt.delete(&re, "exec").unwrap());
    let hook = rt.eval("fn(x, \"custom\")").unwrap();
    rt.set(&re, "toString", hook).unwrap();
    assert_eq!(quote(&mut rt, &re).unwrap(), text("custom"));
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        text("custom")
    );
}

#[test]
fn json_serializes_only_enumerable_own_properties_and_honors_to_json() {
    let (mut rt, re) = runtime("a", "g");
    for expression in ["str(re)", "invoke(JSON, \"stringify\", re)"] {
        assert_eq!(rt.eval(expression).unwrap(), text("{}"));
    }
    rt.set(&re, "lastIndex", Value::Number(12.0)).unwrap();
    rt.set(&re, "tag", text("value")).unwrap();
    let hook = rt.eval("fn(x, false)").unwrap();
    rt.set(&re, "test", hook).unwrap();
    for expression in ["str(re)", "invoke(JSON, \"stringify\", re)"] {
        assert_eq!(rt.eval(expression).unwrap(), text("{\"tag\":\"value\"}"));
    }
    let hook = rt.eval("fn(k, \"custom\")").unwrap();
    rt.set(&re, "toJSON", hook).unwrap();
    assert_eq!(
        rt.eval("invoke(JSON, \"stringify\", re)").unwrap(),
        text("\"custom\"")
    );
    rt.delete(&re, "toJSON").unwrap();
    rt.set(&re, "cycle", re.clone()).unwrap();
    assert_eq!(
        rt.eval("invoke(JSON, \"stringify\", re)").unwrap_err().kind,
        "TypeError"
    );
    rt.delete(&re, "cycle").unwrap();
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn gc_traces_last_index_properties_and_bound_receivers_and_releases_cycles() {
    let mut rt = Runtime::new();
    rt.collect_garbage(&[]);
    let baseline = rt.live_allocations();
    let re = rt.regexp("a", "").unwrap();
    let payload = rt.object(IndexMap::from([("answer".into(), Value::Number(42.0))]));
    rt.set(&re, "lastIndex", payload.clone()).unwrap();
    rt.set(&payload, "regex", re.clone()).unwrap();
    rt.collect_garbage(std::slice::from_ref(&re));
    assert_eq!(
        rt.get(&rt.get(&re, "lastIndex"), "answer"),
        Value::Number(42.0)
    );
    rt.set(&re, "lastIndex", Value::Number(0.0)).unwrap();
    rt.set(&re, "payload", payload).unwrap();
    rt.set_global("re", re.clone());
    let bound = rt.eval("re ~> test").unwrap();
    rt.set_global("re", Value::Undefined);
    rt.collect_garbage(std::slice::from_ref(&bound));
    let env = rt.global_env();
    assert_eq!(
        block_on(rt.call_value(bound, vec![text("a")], env)).unwrap(),
        Value::Bool(true)
    );
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap_err().kind,
        "InvalidHandle"
    );
}

#[test]
fn callback_gc_keeps_receiver_and_arguments_alive() {
    let (mut rt, re) = runtime("a", "g");
    rt.register_sync_host("dropAndCollect", |rt, _| {
        rt.set_global("re", Value::Undefined);
        rt.collect_garbage(&[]);
        Ok(text("a"))
    });
    let hook = rt
        .lookup(
            rt.global_env(),
            "dropAndCollect",
            &EvalOptions::default(),
            true,
        )
        .unwrap();
    let input = rt.object(IndexMap::from([("toString".into(), hook)]));
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![input]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(1.0));
}

#[test]
fn host_callback_preserves_promises_while_ordinary_calls_still_await() {
    let mut rt = Runtime::new();
    rt.register_async("later", |_| async { Ok(Value::Number(7.0)) }.boxed_local());
    let env = rt.global_env();
    let callback = rt
        .lookup(env, "later", &EvalOptions::default(), true)
        .unwrap();
    let result =
        block_on(rt.call_host_callback(callback.clone(), vec![], env, &EvalOptions::default()))
            .unwrap();
    assert!(matches!(result, Value::Promise(_)));
    assert_eq!(
        block_on(rt.resolve_value(result)).unwrap(),
        Value::Number(7.0)
    );
    assert_eq!(
        block_on(rt.call_value(callback, vec![], env)).unwrap(),
        Value::Number(7.0)
    );
    let callback = rt.eval("fn(x, fn(y, y))").unwrap();
    assert_eq!(
        block_on(rt.call_host_callback(
            callback,
            vec![Value::Number(9.0)],
            env,
            &EvalOptions::default()
        ))
        .unwrap(),
        Value::Number(9.0)
    );
}

#[test]
fn test_does_not_await_a_promise_returned_by_custom_exec() {
    let (mut rt, re) = runtime("a", "");
    rt.register_async("pending", |_| futures::future::pending().boxed_local());
    let callback = rt
        .lookup(rt.global_env(), "pending", &EvalOptions::default(), true)
        .unwrap();
    rt.set(&re, "exec", callback).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("a")]).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn forbidden_properties_remain_blocked_on_host_regexes() {
    let (mut rt, re) = runtime("a", "");
    assert_eq!(
        rt.set(&re, "__proto__", Value::Null).unwrap_err().kind,
        "LPESecurityError"
    );
    assert_eq!(
        rt.eval("get_in(re, [\"constructor\"])").unwrap_err().kind,
        "LPESecurityError"
    );
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn host_callbacks_keep_regex_identity_methods_and_own_properties() {
    let (mut rt, re) = runtime("a", "g");
    let callback = rt.eval(
        "fn(pattern, begin(assoc_in(pattern, [\"extra\"], 7), [invoke(pattern, \"test\", \"a\"), invoke(pattern, \"toString\"), get_in(pattern, [\"source\"]), get_in(pattern, [\"lastIndex\"]), str(pattern)]))"
    ).unwrap();
    let env = rt.global_env();
    let result =
        block_on(rt.call_host_callback(callback, vec![re.clone()], env, &EvalOptions::default()))
            .unwrap();
    assert_eq!(
        rt.to_json(&result).unwrap(),
        json!([
            true, "/a/g", {"$lpe":"undefined"}, 1.0, "{\"extra\":7}"
        ])
    );
    assert_eq!(rt.get(&re, "extra"), Value::Number(7.0));
}

#[test]
fn raw_hook_throws_survive_regexp_dispatch_without_becoming_named_errors() {
    for method in ["exec", "valueOf", "toString"] {
        let (mut rt, re) = runtime("a", "g");
        let callback = rt.eval("fn(x, throw(\"regex hook\"))").unwrap();
        let result = if method == "exec" {
            rt.set(&re, method, callback).unwrap();
            invoke(&mut rt, &re, "test", vec![text("a")])
        } else if method == "valueOf" {
            let index = rt.object(IndexMap::from([("valueOf".into(), callback)]));
            rt.set(&re, "lastIndex", index).unwrap();
            invoke(&mut rt, &re, "test", vec![text("a")])
        } else {
            let input = rt.object(IndexMap::from([("toString".into(), callback)]));
            invoke(&mut rt, &re, "test", vec![input])
        };
        let error = result.unwrap_err();
        assert_eq!(error.value, Some(text("regex hook")));
        assert!(!error.is_async);
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn safe_source_and_flag_overrides_change_display_but_not_the_matcher() {
    let (mut rt, re) = runtime("a", "g");
    rt.set(&re, "source", text("changed")).unwrap();
    rt.set(&re, "global", Value::Bool(false)).unwrap();
    rt.set(&re, "sticky", Value::Bool(true)).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        text("/changed/y")
    );
    assert_eq!(
        invoke(&mut rt, &re, "test", vec![text("ba")]).unwrap(),
        Value::Bool(true)
    );
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(2.0));
    rt.set(&re, "flags", text("custom")).unwrap();
    assert_eq!(quote(&mut rt, &re).unwrap(), text("/changed/custom"));
    rt.delete(&re, "source").unwrap();
    rt.delete(&re, "flags").unwrap();
    rt.delete(&re, "global").unwrap();
    rt.delete(&re, "sticky").unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        text("/a/g")
    );
    assert_eq!(
        invoke(&mut rt, &re, "source", vec![]).unwrap_err().kind,
        "LPESecurityError"
    );
}

#[test]
fn source_conversion_precedes_live_flags_lookup() {
    let (mut rt, re) = runtime("a", "g");
    let source = rt
        .eval("{toString=fn(x, begin(assoc_in(re, [\"flags\"], \"live\"), \"source\"))}")
        .unwrap();
    rt.set(&re, "source", source).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        text("/source/live")
    );
    rt.set(&re, "source", Value::Utf16(vec![0xd800])).unwrap();
    assert_eq!(
        invoke(&mut rt, &re, "toString", vec![]).unwrap(),
        Value::Utf16(vec![47, 0xd800, 47, 108, 105, 118, 101])
    );
}

#[test]
fn relational_comparisons_use_lexical_regex_text_only_for_string_operands() {
    let (mut rt, _) = runtime("a", "");
    for (operator, less, equal, greater) in [
        ("<", true, false, false),
        ("<=", true, true, false),
        (">", false, false, true),
        (">=", false, true, true),
    ] {
        for (rhs, expected, reversed) in [
            ("z", less, greater),
            ("0", less, greater),
            ("/a/", equal, equal),
            ("!", greater, less),
        ] {
            let actual = rt
                .eval_ast(
                    &json!([operator, "re", ["q", rhs]]),
                    &EvalOptions::default(),
                )
                .unwrap();
            assert_eq!(actual, Value::Bool(expected), "re {operator} {rhs:?}");
            let actual = rt
                .eval_ast(
                    &json!([operator, ["q", rhs], "re"]),
                    &EvalOptions::default(),
                )
                .unwrap();
            assert_eq!(actual, Value::Bool(reversed), "{rhs:?} {operator} re");
        }
        // Numeric comparison converts the regex literal to NaN, not its pattern.
        for ast in [json!([operator, "re", 0]), json!([operator, 0, "re"])] {
            assert_eq!(
                rt.eval_ast(&ast, &EvalOptions::default()).unwrap(),
                Value::Bool(false),
                "{ast}"
            );
        }
    }
}
