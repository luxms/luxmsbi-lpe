use futures::{executor::block_on, FutureExt};
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, Value};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn named(rt: &mut Runtime, name: &str) -> Value {
    rt.lookup(rt.global_env(), name, &EvalOptions::default(), true)
        .unwrap()
}

fn run(
    rt: &mut Runtime,
    input: Value,
    method: &str,
    regex: &Value,
    replacement: Value,
) -> Result<Value> {
    let env = rt.global_env();
    block_on(rt.call_host_callback(
        Value::Builtin("invoke".into()),
        vec![input, text(method), regex.clone(), replacement],
        env,
        &EvalOptions::default(),
    ))
}

fn global(
    rt: &mut Runtime,
    input: Value,
    method: &str,
    regex: &Value,
    replacement: Value,
) -> Result<Value> {
    let env = rt.global_env();
    block_on(rt.call_host_callback(
        Value::Builtin(method.into()),
        vec![input, regex.clone(), replacement],
        env,
        &EvalOptions::default(),
    ))
}

fn setup(pattern: &str, flags: &str) -> (Runtime, Value) {
    let mut rt = Runtime::new();
    let re = rt.regexp(pattern, flags).unwrap();
    rt.set_global("re", re.clone());
    (rt, re)
}

#[test]
fn match_native_preserves_captures_and_global_match_returns_strings() {
    let (mut rt, re) = setup("(?<letter>a)(z)?", "d");
    let result = run(&mut rt, text("ba"), "match", &re, Value::Undefined).unwrap();
    assert_eq!(rt.get(&result, "0"), text("a"));
    assert_eq!(rt.get(&result, "2"), Value::Undefined);
    assert_eq!(rt.get(&result, "index"), Value::Number(1.0));
    assert_eq!(rt.get(&rt.get(&result, "groups"), "letter"), text("a"));
    let re = rt.regexp("a", "g").unwrap();
    let result = run(&mut rt, text("aba"), "match", &re, Value::Undefined).unwrap();
    assert_eq!(rt.to_json(&result).unwrap(), json!(["a", "a"]));
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(0.0));
    assert_eq!(
        run(&mut rt, text("b"), "match", &re, Value::Undefined).unwrap(),
        Value::Null
    );
}

#[test]
fn replace_invocation_and_global_builtins_share_substitution() {
    for method in ["replace", "replaceAll"] {
        let (mut rt, re) = setup("(?<one>a)(z)?", "g");
        let template = "$$|$&|$`|$'|$1|$2|$01|$10|$99|$0|$<one>|$<missing>";
        let expected = text("$|a||b|a||a|a0|$99|$0|a|b");
        assert_eq!(
            run(&mut rt, text("ab"), method, &re, text(template)).unwrap(),
            expected
        );
        assert_eq!(
            global(&mut rt, text("ab"), method, &re, text(template)).unwrap(),
            expected
        );
    }
    let (mut rt, re) = setup("(a)", "");
    assert_eq!(
        run(
            &mut rt,
            text("a"),
            "replace",
            &re,
            text("$<none>/$00/$01/$12/$99/$")
        )
        .unwrap(),
        text("$<none>/$00/a/a2/$99/$")
    );
}

#[test]
fn utf16_input_and_empty_global_matches_use_live_flags_unicode_snapshot() {
    for (flags, count, expected) in [
        ("g", 3, Value::Utf16(vec![45, 0xd83d, 45, 0xde00, 45])),
        ("gu", 2, text("-\u{1f600}-")),
        ("gv", 2, text("-\u{1f600}-")),
    ] {
        let (mut rt, re) = setup("", flags);
        let input = Value::Utf16(vec![0xd83d, 0xde00]);
        let found = run(&mut rt, input.clone(), "match", &re, Value::Undefined).unwrap();
        assert_eq!(rt.get(&found, "length"), Value::Number(count as f64));
        assert_eq!(
            run(&mut rt, input, "replace", &re, text("-")).unwrap(),
            expected
        );
        assert_eq!(rt.get(&re, "lastIndex"), Value::Number(0.0));
    }
    let (mut rt, re) = setup(".", "g");
    let result = run(
        &mut rt,
        Value::Utf16(vec![0xd800, 97]),
        "match",
        &re,
        Value::Undefined,
    )
    .unwrap();
    assert_eq!(rt.get(&result, "0"), Value::Utf16(vec![0xd800]));
    assert_eq!(rt.get(&result, "1"), text("a"));
}

#[test]
fn node26_uses_flags_conversion_not_the_global_shadow_alone() {
    for method in ["match", "replace", "replaceAll"] {
        for flags in ["", "g"] {
            let (mut rt, re) = setup("a", "g");
            let trace = Rc::new(RefCell::new(String::new()));
            let events = trace.clone();
            rt.register_sync_host("flags", move |_, _| {
                events.borrow_mut().push('F');
                Ok(text(flags))
            });
            let flags_hook = named(&mut rt, "flags");
            let flags_object = rt.object(IndexMap::from([("toString".into(), flags_hook)]));
            rt.set(&re, "flags", flags_object).unwrap();
            rt.set(&re, "global", Value::Bool(true)).unwrap();
            rt.set(&re, "lastIndex", Value::Number(7.0)).unwrap();
            let events = trace.clone();
            rt.register_sync_host("exec", move |_, _| {
                events.borrow_mut().push('E');
                Ok(Value::Null)
            });
            let exec = named(&mut rt, "exec");
            rt.set(&re, "exec", exec).unwrap();
            let result = run(&mut rt, text("a"), method, &re, text("x"));
            if method == "replaceAll" && flags.is_empty() {
                assert_eq!(
                    result.unwrap_err().message,
                    "String.prototype.replaceAll called with a non-global RegExp argument"
                );
                assert_eq!(&*trace.borrow(), "F");
            } else {
                assert_eq!(
                    result.unwrap(),
                    if method == "match" {
                        Value::Null
                    } else {
                        text("a")
                    }
                );
                assert_eq!(
                    &*trace.borrow(),
                    if method == "replaceAll" { "FFE" } else { "FE" }
                );
            }
            assert_eq!(
                rt.get(&re, "lastIndex"),
                Value::Number(if flags.is_empty() { 7.0 } else { 0.0 })
            );
        }
    }
}

#[test]
fn replace_all_order_is_flags_receiver_replacement_flags_exec() {
    let (mut rt, re) = setup("a", "g");
    let trace = Rc::new(RefCell::new(String::new()));
    for (name, marker, result) in [
        ("flags", 'F', text("g")),
        ("input", 'S', text("a")),
        ("replacement", 'R', text("x")),
        ("exec", 'E', Value::Null),
    ] {
        let events = trace.clone();
        rt.register_sync_host(name, move |_, _| {
            events.borrow_mut().push(marker);
            Ok(result.clone())
        });
    }
    let flags_hook = named(&mut rt, "flags");
    let input_hook = named(&mut rt, "input");
    let replacement_hook = named(&mut rt, "replacement");
    let flags = rt.object(IndexMap::from([("toString".into(), flags_hook)]));
    let input = rt.object(IndexMap::from([("toString".into(), input_hook)]));
    let replacement = rt.object(IndexMap::from([("toString".into(), replacement_hook)]));
    rt.set(&re, "flags", flags).unwrap();
    let exec = named(&mut rt, "exec");
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        global(&mut rt, input, "replaceAll", &re, replacement).unwrap(),
        text("a")
    );
    assert_eq!(&*trace.borrow(), "FSRFE");
}

#[test]
fn replace_all_second_flags_read_is_live_and_may_be_non_global() {
    let (mut rt, re) = setup("a", "g");
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.register_sync_host("flags", move |_, _| {
        let n = count.get();
        count.set(n + 1);
        Ok(text(if n == 0 { "g" } else { "" }))
    });
    let flags_hook = named(&mut rt, "flags");
    let flags = rt.object(IndexMap::from([("toString".into(), flags_hook)]));
    rt.set(&re, "flags", flags).unwrap();
    rt.set(&re, "lastIndex", Value::Number(1.0)).unwrap();
    assert_eq!(
        run(&mut rt, text("aa"), "replaceAll", &re, text("x")).unwrap(),
        text("ax")
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(2.0));
}

#[test]
fn replace_all_rejects_nullish_flags_before_input_coercion() {
    for flags in [Value::Undefined, Value::Null] {
        let (mut rt, re) = setup("a", "g");
        rt.set(&re, "flags", flags).unwrap();
        let input = rt
            .eval("{toString=fn(x, throw(\"input must not run\"))}")
            .unwrap();
        let error = global(&mut rt, input, "replaceAll", &re, text("x")).unwrap_err();
        assert_eq!(error.kind, "TypeError");
        assert_eq!(
            error.message,
            "String.prototype.replaceAll called on null or undefined"
        );
    }
    for input in [Value::Undefined, Value::Null] {
        let (mut rt, re) = setup("a", "g");
        assert_eq!(
            global(&mut rt, input, "replace", &re, text("x"))
                .unwrap_err()
                .message,
            "String.prototype.replace called on null or undefined"
        );
    }
}

#[test]
fn custom_exec_null_noncallable_and_primitive_contracts() {
    for method in ["match", "replace", "replaceAll"] {
        let (mut rt, re) = setup("a", "g");
        let null = rt.eval("fn(x, null)").unwrap();
        rt.set(&re, "exec", null).unwrap();
        assert_eq!(
            run(&mut rt, text("a"), method, &re, text("x")).unwrap(),
            if method == "match" {
                Value::Null
            } else {
                text("a")
            }
        );
        for value in [Value::Null, Value::Number(42.0), text("not callable")] {
            rt.set(&re, "exec", value).unwrap();
            let result = run(&mut rt, text("a"), method, &re, text("x")).unwrap();
            if method == "match" {
                assert_eq!(rt.get(&result, "0"), text("a"));
            } else {
                assert_eq!(result, text("x"));
            }
        }
        let invalid = rt.eval("fn(x, 1)").unwrap();
        rt.set(&re, "exec", invalid).unwrap();
        let error = run(&mut rt, text("a"), method, &re, text("x")).unwrap_err();
        assert_eq!(error.kind, "TypeError");
        assert_eq!(
            error.message,
            "RegExp exec method returned something other than an Object or null"
        );
    }
}

#[test]
fn non_global_match_preserves_custom_result_identity_without_reading_fields() {
    let (mut rt, re) = setup("a", "");
    let result = rt
        .eval("{length=fn(x, throw(\"unused\")), extra=42}")
        .unwrap();
    rt.set_global("result", result.clone());
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(&mut rt, text("a"), "match", &re, Value::Undefined).unwrap(),
        result
    );
}

#[test]
fn reused_array_like_results_remain_live_and_callbacks_follow_all_exec_calls() {
    let (mut rt, re) = setup("a", "g");
    let result = rt.object(IndexMap::from([
        ("0".into(), text("a")),
        ("1".into(), text("initial")),
        ("length".into(), Value::Number(2.0)),
        ("index".into(), Value::Number(0.0)),
    ]));
    rt.set_global("result", result.clone());
    let trace = Rc::new(RefCell::new(String::new()));
    let n = Rc::new(Cell::new(0));
    let (events, calls, shared) = (trace.clone(), n.clone(), result.clone());
    rt.register_sync_host("exec", move |rt, _| {
        events.borrow_mut().push('E');
        let n = calls.get();
        calls.set(n + 1);
        if n == 2 {
            return Ok(Value::Null);
        }
        rt.set(&shared, "index", Value::Number(n as f64))?;
        rt.set(
            &shared,
            "1",
            text(if n == 0 { "capture1" } else { "capture2" }),
        )?;
        Ok(shared.clone())
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (events, observed, shared) = (trace.clone(), seen.clone(), result);
    rt.register_sync_host("replacement", move |rt, args| {
        events.borrow_mut().push('R');
        observed.borrow_mut().push(args.clone());
        rt.set(&shared, "1", text("mutated"))?;
        rt.collect_garbage(&[]);
        Ok(text("X"))
    });
    let exec = named(&mut rt, "exec");
    rt.set(&re, "exec", exec).unwrap();
    let replacement = named(&mut rt, "replacement");
    assert_eq!(
        run(&mut rt, text("ab"), "replace", &re, replacement).unwrap(),
        text("aX")
    );
    assert_eq!(&*trace.borrow(), "EEERR");
    assert_eq!(
        seen.borrow()[0],
        vec![text("a"), text("capture2"), Value::Number(1.0), text("ab")]
    );
    assert_eq!(seen.borrow()[1][1], text("mutated"));
}

#[test]
fn live_field_conversion_order_is_length_match_index_captures_groups() {
    let (mut rt, re) = setup("x", "");
    let trace = Rc::new(RefCell::new(String::new()));
    let mut values = IndexMap::new();
    for (name, tag, value, hook) in [
        ("length", 'L', Value::Number(2.0), "valueOf"),
        ("0", 'M', text("x"), "toString"),
        ("index", 'I', Value::Number(0.0), "valueOf"),
        ("1", 'C', text("cap"), "toString"),
        ("named", 'G', text("named"), "toString"),
    ] {
        let events = trace.clone();
        rt.register_sync_host(name, move |_, _| {
            events.borrow_mut().push(tag);
            Ok(value.clone())
        });
        let callback = named(&mut rt, name);
        let value = rt.object(IndexMap::from([(hook.into(), callback)]));
        values.insert(name.to_owned(), value);
    }
    let named_value = values.shift_remove("named").unwrap();
    let groups = rt.object(IndexMap::from([("a".into(), named_value)]));
    values.insert("groups".into(), groups);
    let result = rt.object(values);
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(&mut rt, text("x"), "replace", &re, text("$1:$<a>")).unwrap(),
        text("cap:named")
    );
    assert_eq!(&*trace.borrow(), "LMICG");
}

#[test]
fn length_match_and_index_hooks_observe_live_later_fields() {
    let (mut rt, re) = setup("a", "");
    let result = rt.eval("{length={valueOf=fn(x, begin(assoc_in(result, [\"0\"], \"b\"), 2))}, index={valueOf=fn(x, begin(assoc_in(result, [\"1\"], \"live\"), 1))}}").unwrap();
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(&mut rt, text("abc"), "replace", &re, text("$&:$1")).unwrap(),
        text("ab:livec")
    );
}

#[test]
fn numeric_positions_are_truncated_clamped_and_nan_defaults_to_zero() {
    for (index, expected) in [
        (Value::Number(-1.0), "Xbc"),
        (Value::Number(f64::NAN), "Xbc"),
        (Value::Number(1.9), "aXc"),
        (Value::Number(f64::INFINITY), "abcX"),
        (text("0x10000000000000000"), "abcX"),
    ] {
        let (mut rt, re) = setup("a", "");
        let result = rt.object(IndexMap::from([
            ("0".into(), text("a")),
            ("length".into(), Value::Number(1.0)),
            ("index".into(), index),
        ]));
        rt.set_global("result", result);
        let exec = rt.eval("fn(x, result)").unwrap();
        rt.set(&re, "exec", exec).unwrap();
        assert_eq!(
            run(&mut rt, text("abc"), "replace", &re, text("X")).unwrap(),
            text(expected)
        );
    }
}

#[test]
fn callbacks_receive_undefined_optional_captures_and_named_groups() {
    let (mut rt, re) = setup("(?<a>a)(z)?", "");
    rt.register_sync_host("replacement", |rt, args| {
        assert_eq!(args.len(), 6);
        assert_eq!(
            &args[..5],
            &[
                text("a"),
                text("a"),
                Value::Undefined,
                Value::Number(1.0),
                text("ba")
            ]
        );
        rt.collect_garbage(&[]);
        assert_eq!(rt.get(&args[5], "a"), text("a"));
        Ok(text("X"))
    });
    let replacement = named(&mut rt, "replacement");
    assert_eq!(
        run(&mut rt, text("ba"), "replace", &re, replacement).unwrap(),
        text("bX")
    );
}

#[test]
fn null_groups_error_even_without_named_tokens_but_callback_receives_null() {
    let (mut rt, re) = setup("a", "");
    let result = rt.eval("{length=1, index=0, groups=null}").unwrap();
    rt.set(&result, "0", text("a")).unwrap();
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    let error = run(&mut rt, text("a"), "replace", &re, text("literal")).unwrap_err();
    assert_eq!(error.message, "Cannot convert undefined or null to object");
    rt.register_sync_host("replacement", |_, args| {
        assert_eq!(args.last(), Some(&Value::Null));
        Ok(text("X"))
    });
    let replacement = named(&mut rt, "replacement");
    assert_eq!(
        run(&mut rt, text("a"), "replace", &re, replacement).unwrap(),
        text("X")
    );
}

#[test]
fn named_substitutions_read_each_capture_live() {
    let (mut rt, re) = setup("a", "");
    let groups = rt
        .eval(
            "{a={toString=fn(x, begin(assoc_in(groups, [\"b\"], \"new\"), \"first\"))}, b=\"old\"}",
        )
        .unwrap();
    rt.set_global("groups", groups.clone());
    let result = rt.object(IndexMap::from([
        ("0".into(), text("a")),
        ("length".into(), Value::Number(1.0)),
        ("index".into(), Value::Number(0.0)),
        ("groups".into(), groups),
    ]));
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(
            &mut rt,
            text("a"),
            "replace",
            &re,
            text("$<a>/$<b>/$<a>/$<missing>/$<")
        )
        .unwrap(),
        text("first/new/first//$<")
    );
}

#[test]
fn callback_return_conversion_and_raw_throws_are_not_awaited_or_wrapped() {
    let (mut rt, re) = setup("a", "");
    let polled = Rc::new(Cell::new(false));
    let seen = polled.clone();
    rt.register_sync_host("replacement", move |rt, _| {
        let seen = seen.clone();
        Ok(rt.promise(
            async move {
                seen.set(true);
                Ok(text("later"))
            }
            .boxed_local(),
        ))
    });
    let replacement = named(&mut rt, "replacement");
    assert_eq!(
        run(&mut rt, text("a"), "replace", &re, replacement).unwrap(),
        text("[object Promise]")
    );
    assert!(!polled.get());
    let throwing = rt.eval("fn(x, throw(\"raw replacement\"))").unwrap();
    let error = run(&mut rt, text("a"), "replace", &re, throwing).unwrap_err();
    assert_eq!(error.value, Some(text("raw replacement")));
    let throwing = rt.eval("fn(x, throw(\"raw exec\"))").unwrap();
    rt.set(&re, "exec", throwing).unwrap();
    let error = run(&mut rt, text("a"), "match", &re, Value::Undefined).unwrap_err();
    assert_eq!(error.value, Some(text("raw exec")));
}

#[test]
fn custom_exec_promises_are_objects_and_are_not_awaited() {
    let (mut rt, re) = setup("a", "");
    let promise =
        rt.promise(async { Err(Error::new("Unexpected", "must not poll")) }.boxed_local());
    rt.set_global("promise", promise.clone());
    let result = promise.clone();
    rt.register_sync_host("exec", move |_, _| Ok(result.clone()));
    let exec = named(&mut rt, "exec");
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(&mut rt, text("a"), "match", &re, Value::Undefined).unwrap(),
        promise
    );
    assert_eq!(
        run(&mut rt, text("a"), "replace", &re, text("X")).unwrap(),
        text("X")
    );
}

#[test]
fn live_global_exec_replacement_and_empty_last_index_coercion() {
    let (mut rt, re) = setup("", "g");
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.register_sync_host("index", move |_, _| {
        count.set(count.get() + 1);
        Ok(Value::Number(0.0))
    });
    let index_hook = named(&mut rt, "index");
    let index = rt.object(IndexMap::from([("valueOf".into(), index_hook)]));
    let result = rt.array(vec![text("")]);
    rt.set_global("empty", result.clone());
    let null = rt.eval("fn(x, null)").unwrap();
    let pattern = re.clone();
    rt.register_sync_host("exec", move |rt, _| {
        rt.set(&pattern, "lastIndex", index.clone())?;
        rt.set(&pattern, "exec", null.clone())?;
        Ok(result.clone())
    });
    let exec = named(&mut rt, "exec");
    rt.set(&re, "exec", exec).unwrap();
    let result = run(&mut rt, text("a"), "match", &re, Value::Undefined).unwrap();
    assert_eq!(rt.to_json(&result).unwrap(), json!([""]));
    assert_eq!(calls.get(), 1);
    assert_eq!(rt.get(&re, "lastIndex"), Value::Number(1.0));
}

#[test]
fn unicode_empty_advancement_uses_converted_flags_not_compiled_flags() {
    let (mut rt, re) = setup("", "g");
    rt.set(&re, "flags", text("gu")).unwrap();
    let result = run(&mut rt, text("\u{1f600}"), "match", &re, Value::Undefined).unwrap();
    assert_eq!(rt.to_json(&result).unwrap(), json!(["", ""]));
}

#[test]
fn bound_string_methods_and_utf16_method_names_use_typed_path() {
    let (mut rt, re) = setup("a", "g");
    let env = rt.global_env();
    let method = block_on(rt.call_host_callback(
        Value::Builtin("_get_obj_meth_".into()),
        vec![text("aa"), text("replace")],
        env,
        &EvalOptions::default(),
    ))
    .unwrap();
    let result = block_on(rt.call_host_callback(
        method,
        vec![re.clone(), text("x")],
        env,
        &EvalOptions::default(),
    ))
    .unwrap();
    assert_eq!(result, text("xx"));
    let result = block_on(rt.call_host_callback(
        Value::Builtin("invoke".into()),
        vec![
            text("aa"),
            Value::Utf16("replaceAll".encode_utf16().collect()),
            re,
            text("y"),
        ],
        env,
        &EvalOptions::default(),
    ))
    .unwrap();
    assert_eq!(result, text("yy"));
}

#[test]
fn named_groups_primitive_boxing_and_unknown_tokens() {
    let (mut rt, re) = setup("a", "");
    let result = rt.object(IndexMap::from([
        ("0".into(), text("a")),
        ("length".into(), Value::Number(1.0)),
        ("index".into(), Value::Number(0.0)),
        ("groups".into(), text("az")),
    ]));
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    assert_eq!(
        run(
            &mut rt,
            text("a"),
            "replace",
            &re,
            text("$<0>:$<1>:$<length>:$<2>:$x")
        )
        .unwrap(),
        text("a:z:2::$x")
    );
}

#[test]
fn lone_surrogate_named_tokens_do_not_alias_replacement_character_keys() {
    let (mut rt, re) = setup("a", "");
    let groups = rt.object(IndexMap::from([("\u{fffd}".into(), text("replacement"))]));
    let result = rt.object(IndexMap::from([
        ("0".into(), text("a")),
        ("length".into(), Value::Number(1.0)),
        ("index".into(), Value::Number(0.0)),
        ("groups".into(), groups),
    ]));
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    for unit in [0xd800, 0xdc00] {
        let template = Value::Utf16(vec![36, 60, unit, 62]);
        assert_eq!(
            run(&mut rt, text("ab"), "replace", &re, template.clone()).unwrap(),
            text("b")
        );
        assert_eq!(
            global(&mut rt, text("ab"), "replace", &re, template).unwrap(),
            text("b")
        );
    }
    assert_eq!(
        run(&mut rt, text("ab"), "replace", &re, text("$<\u{fffd}>")).unwrap(),
        text("replacementb")
    );
}

#[test]
fn paired_surrogate_named_tokens_resolve_the_exact_utf8_key() {
    let (mut rt, re) = setup("a", "");
    let groups = rt.object(IndexMap::from([
        ("\u{1f600}".into(), text("pair")),
        ("\u{fffd}\u{fffd}".into(), text("wrong")),
    ]));
    let result = rt.object(IndexMap::from([
        ("0".into(), text("a")),
        ("length".into(), Value::Number(1.0)),
        ("index".into(), Value::Number(0.0)),
        ("groups".into(), groups),
    ]));
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    let template = Value::Utf16(vec![36, 60, 0xd83d, 0xde00, 62]);
    assert_eq!(
        run(&mut rt, text("ab"), "replace", &re, template.clone()).unwrap(),
        text("pairb")
    );
    assert_eq!(
        global(&mut rt, text("ab"), "replace", &re, template).unwrap(),
        text("pairb")
    );
}

#[test]
fn replacement_return_object_conversion_is_gc_rooted() {
    let (mut rt, re) = setup("a", "");
    rt.register_sync_host("render", |rt, _| {
        rt.collect_garbage(&[]);
        Ok(text("rendered"))
    });
    rt.register_sync_host("replacement", |rt, _| {
        let render = named(rt, "render");
        Ok(rt.object(IndexMap::from([("toString".into(), render)])))
    });
    let replacement = named(&mut rt, "replacement");
    assert_eq!(
        run(&mut rt, text("a"), "replace", &re, replacement).unwrap(),
        text("rendered")
    );
}

#[test]
fn numeric_match_fields_do_not_retry_array_value_of_after_nonprimitive_join() {
    for field in ["length", "index", "lastIndex"] {
        let (mut rt, re) = setup("a", "");
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        rt.register_sync_host("value", move |rt, _| {
            count.set(count.get() + 1);
            Ok(if count.get() == 1 {
                rt.object(IndexMap::new())
            } else {
                Value::Number(1.0)
            })
        });
        let array = rt.array(vec![]);
        let value = named(&mut rt, "value");
        rt.set(&array, "valueOf", value).unwrap();
        let join = rt.eval("fn(x, {})").unwrap();
        rt.set(&array, "join", join).unwrap();
        if field == "lastIndex" {
            rt.set(&re, field, array).unwrap();
        } else {
            let result = rt.object(IndexMap::from([
                ("0".into(), text("a")),
                ("length".into(), Value::Number(1.0)),
                ("index".into(), Value::Number(0.0)),
            ]));
            rt.set(&result, field, array).unwrap();
            rt.set_global("result", result);
            let exec = rt.eval("fn(x, result)").unwrap();
            rt.set(&re, "exec", exec).unwrap();
        }
        let error = run(&mut rt, text("a"), "replace", &re, text("X")).unwrap_err();
        assert_eq!(
            error.message, "Cannot convert object to primitive value",
            "{field}"
        );
        assert_eq!(calls.get(), 1, "{field}");
    }
}
