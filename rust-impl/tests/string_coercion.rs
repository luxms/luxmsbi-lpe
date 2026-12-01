use futures::{executor::block_on, FutureExt};
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, Value};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

const MODES: [&str; 4] = ["q", "\"", "'", "convert"];

fn runtime() -> (Runtime, Rc<RefCell<String>>) {
    let mut rt = Runtime::new();
    let trace = Rc::new(RefCell::new(String::new()));
    let seen = trace.clone();
    rt.register("mark", move |args| {
        let Value::String(text) = &args[0] else {
            panic!("expected trace text");
        };
        seen.borrow_mut().push_str(text);
        Ok(Value::Null)
    });
    rt.register_special("convert", |rt, args, env, options| {
        async move {
            let value = rt.eval_in(&args[0], env, &options).await?;
            rt.coerce_string_in(value, env, &options).await
        }
        .boxed_local()
    });
    (rt, trace)
}

fn convert(rt: &mut Runtime, value: Value, mode: &str) -> Result<Value> {
    let literal = rt.ast_literal(value);
    rt.eval_ast(&json!([mode, literal]), &EvalOptions::default())
}

fn hook(rt: &mut Runtime, source: &str) -> Value {
    rt.eval(source).unwrap()
}

#[test]
fn quote_aliases_and_runtime_api_use_string_hint_for_objects_and_arrays() {
    for mode in MODES {
        for array in [false, true] {
            let (mut rt, trace) = runtime();
            let to_string = hook(&mut rt, "fn(x, begin(mark(\"T\"), \"TEXT\"))");
            let value_of = hook(&mut rt, "fn(x, begin(mark(\"V\"), 17))");
            let value = if array {
                rt.array(vec![Value::Number(0.0)])
            } else {
                rt.object(IndexMap::new())
            };
            rt.set(&value, "toString", to_string).unwrap();
            rt.set(&value, "valueOf", value_of).unwrap();
            assert_eq!(
                convert(&mut rt, value, mode).unwrap(),
                Value::String("TEXT".into())
            );
            assert_eq!(&*trace.borrow(), "T", "{mode}, array={array}");
        }
    }
}

#[test]
fn fallback_reads_value_of_after_to_string_mutates_it() {
    for mode in MODES {
        let (mut rt, trace) = runtime();
        let value = rt.object(IndexMap::new());
        rt.set_global("item", value.clone());
        let old = hook(&mut rt, "fn(x, begin(mark(\"old\"), 1))");
        rt.set(&value, "valueOf", old).unwrap();
        let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), assoc_in(item, [\"valueOf\"], fn(y, begin(mark(\"V\"), 9))), item))");
        rt.set(&value, "toString", callback).unwrap();
        assert_eq!(
            convert(&mut rt, value, mode).unwrap(),
            Value::String("9".into())
        );
        assert_eq!(&*trace.borrow(), "TV");
    }
}

#[test]
fn missing_noncallable_and_nonprimitive_methods_follow_ordinary_order() {
    for mode in MODES {
        for first in [None, Some(Value::Null), Some(Value::Number(7.0))] {
            let (mut rt, trace) = runtime();
            let value = rt.object(IndexMap::new());
            if let Some(first) = &first {
                rt.set(&value, "toString", first.clone()).unwrap();
            }
            let callback = hook(&mut rt, "fn(x, begin(mark(\"V\"), 12))");
            rt.set(&value, "valueOf", callback).unwrap();
            let expected = if first.is_none() {
                "[object Object]"
            } else {
                "12"
            };
            assert_eq!(
                convert(&mut rt, value, mode).unwrap(),
                Value::String(expected.into())
            );
            assert_eq!(&*trace.borrow(), if first.is_none() { "" } else { "V" });
        }
        let (mut rt, trace) = runtime();
        let value = rt.object(IndexMap::new());
        rt.set_global("item", value.clone());
        for (method, source) in [
            ("toString", "fn(x, begin(mark(\"T\"), item))"),
            ("valueOf", "fn(x, begin(mark(\"V\"), item))"),
        ] {
            let callback = hook(&mut rt, source);
            rt.set(&value, method, callback).unwrap();
        }
        let error = convert(&mut rt, value, mode).unwrap_err();
        assert_eq!(error.kind, "TypeError");
        assert_eq!(error.message, "Cannot convert object to primitive value");
        assert_eq!(&*trace.borrow(), "TV");
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn arrays_use_own_join_and_fall_back_after_nonprimitive_results() {
    for mode in MODES {
        for (join, expected, expected_trace) in [
            ("fn(x, begin(mark(\"J\"), \"JOIN\"))", "JOIN", "J"),
            ("fn(x, begin(mark(\"J\"), item))", "23", "JV"),
            ("null", "[object Array]", ""),
        ] {
            let (mut rt, trace) = runtime();
            let value = rt.array(vec![Value::Number(0.0)]);
            rt.set_global("item", value.clone());
            let callback = hook(&mut rt, join);
            rt.set(&value, "join", callback).unwrap();
            let callback = hook(&mut rt, "fn(x, begin(mark(\"V\"), 23))");
            rt.set(&value, "valueOf", callback).unwrap();
            assert_eq!(
                convert(&mut rt, value, mode).unwrap(),
                Value::String(expected.into())
            );
            assert_eq!(&*trace.borrow(), expected_trace);
        }
    }
}

#[test]
fn default_join_reads_elements_live_but_snapshots_length() {
    for mode in MODES {
        for shrink in [false, true] {
            let (mut rt, trace) = runtime();
            let child = rt.object(IndexMap::new());
            let value = rt.array(vec![child.clone(), Value::Number(2.0), Value::Null]);
            rt.set_global("items", value.clone());
            let callback = hook(
                &mut rt,
                if shrink {
                    "fn(x, begin(mark(\"T\"), assoc_in(items, [\"length\"], 1), \"A\"))"
                } else {
                    "fn(x, begin(mark(\"T\"), assoc_in(items, [1], \"B\"), assoc_in(items, [3], \"C\"), \"A\"))"
                },
            );
            rt.set(&child, "toString", callback).unwrap();
            assert_eq!(
                convert(&mut rt, value, mode).unwrap(),
                Value::String(if shrink { "A,," } else { "A,B," }.into())
            );
            assert_eq!(&*trace.borrow(), "T");
        }
    }
}

#[test]
fn cycles_are_suppressed_only_by_default_join_and_references_repeat() {
    for mode in MODES {
        let (mut rt, trace) = runtime();
        let child = rt.object(IndexMap::new());
        let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), \"X\"))");
        rt.set(&child, "toString", callback).unwrap();
        let value = rt.array(vec![Value::Null, child.clone(), child]);
        rt.set(&value, "0", value.clone()).unwrap();
        assert_eq!(
            convert(&mut rt, value, mode).unwrap(),
            Value::String(",X,X".into())
        );
        assert_eq!(&*trace.borrow(), "TT");

        let cycle = rt.array(vec![]);
        rt.set(&cycle, "0", cycle.clone()).unwrap();
        let callback = hook(&mut rt, "fn(x, \"override\")");
        rt.set(&cycle, "toString", callback).unwrap();
        assert_eq!(
            convert(&mut rt, cycle, mode).unwrap(),
            Value::String("override".into())
        );
    }
}

#[test]
fn hooks_keep_returned_function_application_throws_and_utf16() {
    for mode in MODES {
        let (mut rt, trace) = runtime();
        let callback = hook(&mut rt, "fn(x, fn(y, begin(mark(\"F\"), \"nested\")))");
        let value = rt.object(IndexMap::from([("toString".into(), callback)]));
        assert_eq!(
            convert(&mut rt, value, mode).unwrap(),
            Value::String("nested".into())
        );
        assert_eq!(&*trace.borrow(), "F");
        let callback = hook(&mut rt, "fn(x, throw(\"coercion failed\"))");
        let value = rt.array(vec![]);
        rt.set(&value, "join", callback).unwrap();
        let error = convert(&mut rt, value, mode).unwrap_err();
        assert_eq!(error.value, Some(Value::String("coercion failed".into())));
        assert!(!error.is_async);
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
        rt.set_global("units", Value::Utf16(vec![0xd800]));
        let callback = hook(&mut rt, "fn(x, units)");
        let value = rt.object(IndexMap::from([("toString".into(), callback)]));
        assert_eq!(
            convert(&mut rt, value, mode).unwrap(),
            Value::Utf16(vec![0xd800])
        );
    }
}

#[test]
fn asynchronous_hook_results_are_objects_not_awaited_values() {
    let (mut rt, trace) = runtime();
    rt.register_async("pending", |_| futures::future::pending().boxed_local());
    let callback = rt
        .lookup(rt.global_env(), "pending", &EvalOptions::default(), true)
        .unwrap();
    let value_of = hook(&mut rt, "fn(x, begin(mark(\"V\"), 8))");
    let value = rt.object(IndexMap::from([
        ("toString".into(), callback),
        ("valueOf".into(), value_of),
    ]));
    assert_eq!(
        convert(&mut rt, value, "convert").unwrap(),
        Value::String("8".into())
    );
    assert_eq!(&*trace.borrow(), "V");
}

#[test]
fn quote_flags_are_selected_before_coercion_and_unused_tails_stay_unused() {
    for mode in ["q", "\"", "'"] {
        let (mut rt, trace) = runtime();
        let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), \"text\"))");
        let value = rt.object(IndexMap::from([("toString".into(), callback)]));
        let flag = rt.object(IndexMap::new());
        let callback = hook(&mut rt, "fn(x, begin(mark(\"F\"), \"UP\"))");
        rt.set(&flag, "toString", callback).unwrap();
        let callback = hook(&mut rt, "fn(x, begin(mark(\"C\"), x))");
        rt.set_global("str>UP", callback);
        let unused = rt.array(vec![]);
        rt.set(&unused, "0", unused.clone()).unwrap();
        let callback = hook(&mut rt, "fn(x, throw(\"unused flag\"))");
        rt.set(&unused, "toString", callback).unwrap();
        let value = rt.ast_literal(value);
        let flag = rt.ast_literal(flag);
        let unused = rt.ast_literal(unused);
        assert_eq!(
            rt.eval_ast(&json!([mode, value, flag, unused]), &EvalOptions::default())
                .unwrap(),
            Value::String("text".into())
        );
        assert_eq!(&*trace.borrow(), "FFTC");
        rt.set_global("answer", Value::Number(42.0));
        assert_eq!(
            rt.eval_ast(
                &json!([mode, "answer", "missing", "_", ["throw", "unused"]]),
                &EvalOptions::default()
            )
            .unwrap(),
            Value::Number(42.0)
        );
    }
}

#[test]
fn unused_object_fields_do_not_invoke_json_or_traverse_cycles() {
    let (mut rt, trace) = runtime();
    let callback = hook(&mut rt, "fn(x, begin(mark(\"bad\"), throw(\"unused\")))");
    let value = rt.object(IndexMap::from([("toJSON".into(), callback)]));
    rt.set(&value, "cycle", value.clone()).unwrap();
    assert_eq!(
        convert(&mut rt, value, "convert").unwrap(),
        Value::String("[object Object]".into())
    );
    assert!(trace.borrow().is_empty());
}

#[test]
fn active_object_and_join_frames_survive_detachment_and_collection() {
    for array in [false, true] {
        let (mut rt, _) = runtime();
        rt.register_sync_host("detach", |rt, _| {
            let value = rt.lookup(rt.global_env(), "payload", &EvalOptions::default(), false)?;
            rt.undefine(rt.global_env(), "payload");
            if matches!(value, Value::Array(_)) {
                rt.delete(&value, "0")?;
            } else {
                rt.delete(&value, "toString")?;
            }
            rt.collect_garbage(&[]);
            Ok(rt.object(IndexMap::new()))
        });
        let to_string = hook(&mut rt, "fn(x, detach())");
        let value_of = hook(&mut rt, "fn(x, \"retained\")");
        let child = rt.object(IndexMap::from([
            ("toString".into(), to_string),
            ("valueOf".into(), value_of),
        ]));
        let value = if array {
            rt.array(vec![child, Value::String("tail".into())])
        } else {
            child
        };
        rt.set_global("payload", value);
        assert_eq!(
            rt.eval("convert(payload)").unwrap(),
            Value::String(if array { "retained,tail" } else { "retained" }.into())
        );
        rt.collect_garbage(&[]);
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn public_api_does_not_construct_a_new_runtime_or_reset_steps() {
    let (mut rt, _) = runtime();
    let value = rt.object(IndexMap::new());
    let callback = hook(&mut rt, "fn(x, \"same runtime\")");
    rt.set(&value, "toString", callback).unwrap();
    let env = rt.global_env();
    assert_eq!(
        block_on(rt.coerce_string_in(value, env, &EvalOptions::default())).unwrap(),
        Value::String("same runtime".into())
    );
    let Error { kind, .. } = block_on(rt.coerce_string_in(
        Value::Null,
        env,
        &EvalOptions {
            max_depth: 0,
            ..EvalOptions::default()
        },
    ))
    .unwrap_err();
    assert_eq!(kind, "LimitError");
}

#[test]
fn reentrant_default_join_is_suppressed_and_cleans_up_after_throw() {
    let (mut rt, trace) = runtime();
    let child = rt.object(IndexMap::new());
    let array = rt.array(vec![child.clone(), Value::String("tail".into())]);
    rt.set_global("items", array.clone());
    let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), convert(items)))");
    rt.set(&child, "toString", callback).unwrap();
    assert_eq!(
        convert(&mut rt, array.clone(), "convert").unwrap(),
        Value::String(",tail".into())
    );
    assert_eq!(&*trace.borrow(), "T");

    let callback = hook(&mut rt, "fn(x, throw(\"join failed\"))");
    rt.set(&child, "toString", callback).unwrap();
    let error = convert(&mut rt, array.clone(), "convert").unwrap_err();
    assert_eq!(error.value, Some(Value::String("join failed".into())));
    let callback = hook(&mut rt, "fn(x, \"recovered\")");
    rt.set(&child, "toString", callback).unwrap();
    assert_eq!(
        convert(&mut rt, array, "convert").unwrap(),
        Value::String("recovered,tail".into())
    );
}
