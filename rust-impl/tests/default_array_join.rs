use futures::{executor::block_on, FutureExt};
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, RuntimeControls, RuntimeLimits, Value};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    num::NonZeroUsize,
    rc::Rc,
    sync::atomic::Ordering,
};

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
    rt.register_special("joinDefault", |rt, args, env, options| {
        async move {
            let value = rt.eval_in(&args[0], env, &options).await?;
            rt.coerce_default_array_join_in(value, env, &options).await
        }
        .boxed_local()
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

fn join(rt: &mut Runtime, value: Value) -> Result<Value> {
    let env = rt.global_env();
    block_on(rt.coerce_default_array_join_in(value, env, &EvalOptions::default()))
}

fn hook(rt: &mut Runtime, source: &str) -> Value {
    rt.eval(source).unwrap()
}

fn limits(rt: &mut Runtime, work: usize, bytes: usize) {
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: work,
        max_intermediate_bytes: bytes,
        ..RuntimeLimits::default()
    })))
    .unwrap();
}

#[test]
fn default_comma_join_preserves_primitives_nullish_slots_and_utf16() {
    let (mut rt, _) = runtime();
    for (values, expected) in [
        (vec![], Value::String(String::new())),
        (
            vec![Value::Null, Value::Undefined, Value::String(String::new())],
            Value::String(",,".into()),
        ),
        (
            vec![
                Value::Number(1.0),
                Value::Null,
                Value::Undefined,
                Value::Bool(true),
                Value::Bool(false),
                Value::Number(-0.0),
                Value::String("tail".into()),
            ],
            Value::String("1,,,true,false,0,tail".into()),
        ),
        (
            vec![Value::Utf16(vec![0xd800]), Value::Null, Value::Number(2.0)],
            Value::Utf16(vec![0xd800, 44, 44, 50]),
        ),
    ] {
        let value = rt.array(values);
        assert_eq!(join(&mut rt, value).unwrap(), expected);
    }
}

#[test]
fn receiver_hooks_are_ignored_without_reading_or_calling_them() {
    for callable in [false, true] {
        let (mut rt, trace) = runtime();
        let value = rt.array(vec![Value::Number(1.0), Value::Number(2.0)]);
        let callback = hook(
            &mut rt,
            "fn(x, begin(mark(\"bad\"), throw(\"receiver hook\")))",
        );
        for name in ["toString", "valueOf", "join"] {
            rt.set(
                &value,
                name,
                if callable {
                    callback.clone()
                } else {
                    value.clone()
                },
            )
            .unwrap();
        }
        rt.set_global("payload", value);
        limits(&mut rt, 1000, 4096);
        assert_eq!(
            rt.eval("joinDefault(payload)").unwrap(),
            Value::String("1,2".into())
        );
        assert!(trace.borrow().is_empty());
    }
}

#[test]
fn elements_use_live_ordinary_string_hooks_including_array_hooks() {
    let (mut rt, trace) = runtime();
    let object = rt.object(IndexMap::new());
    rt.set_global("child", object.clone());
    let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), child))");
    rt.set(&object, "toString", callback).unwrap();
    let callback = hook(&mut rt, "fn(x, begin(mark(\"V\"), 7))");
    rt.set(&object, "valueOf", callback).unwrap();
    let array_join = rt.array(vec![Value::Number(0.0)]);
    let callback = hook(&mut rt, "fn(x, begin(mark(\"J\"), \"nested\"))");
    rt.set(&array_join, "join", callback).unwrap();
    let array_string = rt.array(vec![Value::Number(0.0)]);
    let callback = hook(&mut rt, "fn(x, begin(mark(\"S\"), \"text\"))");
    rt.set(&array_string, "toString", callback).unwrap();
    let value = rt.array(vec![object, array_join, array_string]);
    assert_eq!(
        join(&mut rt, value).unwrap(),
        Value::String("7,nested,text".into())
    );
    assert_eq!(&*trace.borrow(), "TVJS");
}

#[test]
fn element_reads_are_live_but_receiver_length_is_captured_once() {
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
            join(&mut rt, value.clone()).unwrap(),
            Value::String(if shrink { "A,," } else { "A,B," }.into())
        );
        assert_eq!(&*trace.borrow(), "T");
        assert_eq!(
            rt.get(&value, "length"),
            Value::Number(if shrink { 1.0 } else { 4.0 })
        );
    }
}

#[test]
fn active_cycles_are_empty_but_repeated_references_and_element_hooks_run() {
    let (mut rt, trace) = runtime();
    let child = rt.object(IndexMap::new());
    let callback = hook(&mut rt, "fn(x, begin(mark(\"T\"), \"X\"))");
    rt.set(&child, "toString", callback).unwrap();
    let value = rt.array(vec![Value::Null, child.clone(), child]);
    rt.set(&value, "0", value.clone()).unwrap();
    for _ in 0..2 {
        assert_eq!(
            join(&mut rt, value.clone()).unwrap(),
            Value::String(",X,X".into())
        );
    }
    assert_eq!(&*trace.borrow(), "TTTT");

    let value = rt.array(vec![Value::Null]);
    rt.set(&value, "0", value.clone()).unwrap();
    let callback = hook(&mut rt, "fn(x, begin(mark(\"S\"), \"element\"))");
    rt.set(&value, "toString", callback).unwrap();
    assert_eq!(
        join(&mut rt, value).unwrap(),
        Value::String("element".into())
    );
    assert_eq!(&*trace.borrow(), "TTTTS");
}

#[test]
fn reentrant_default_and_ordinary_conversions_share_active_joins_and_cleanup() {
    for (outer, inner) in [
        ("joinDefault", "convert"),
        ("convert", "joinDefault"),
        ("joinDefault", "joinDefault"),
    ] {
        let (mut rt, trace) = runtime();
        let child = rt.object(IndexMap::new());
        let value = rt.array(vec![child.clone(), Value::String("tail".into())]);
        rt.set_global("items", value);
        let callback = hook(
            &mut rt,
            &format!("fn(x, begin(mark(\"T\"), {inner}(items)))"),
        );
        rt.set(&child, "toString", callback).unwrap();
        let expression = format!("{outer}(items)");
        assert_eq!(rt.eval(&expression).unwrap(), Value::String(",tail".into()));
        assert_eq!(&*trace.borrow(), "T", "{outer} -> {inner}");

        let callback = hook(&mut rt, "fn(x, throw(\"join failed\"))");
        rt.set(&child, "toString", callback).unwrap();
        let error = rt.eval(&expression).unwrap_err();
        assert_eq!(error.value, Some(Value::String("join failed".into())));
        assert!(!error.is_async);
        let callback = hook(&mut rt, "fn(x, \"recovered\")");
        rt.set(&child, "toString", callback).unwrap();
        for mode in [outer, inner] {
            assert_eq!(
                rt.eval(&format!("{mode}(items)")).unwrap(),
                Value::String("recovered,tail".into())
            );
        }
    }
}

#[test]
fn nonarray_receivers_return_type_error_without_invoking_hooks() {
    let (mut rt, trace) = runtime();
    let object = rt.object(IndexMap::from([
        ("0".into(), Value::String("array-like".into())),
        ("length".into(), Value::Number(1.0)),
    ]));
    let callback = hook(
        &mut rt,
        "fn(x, begin(mark(\"bad\"), throw(\"nonarray hook\")))",
    );
    for name in ["toString", "valueOf", "join"] {
        rt.set(&object, name, callback.clone()).unwrap();
    }
    for value in [
        Value::Undefined,
        Value::Null,
        Value::Bool(true),
        Value::Number(7.0),
        Value::String("text".into()),
        Value::Utf16(vec![0xd800]),
        Value::Date(0),
        Value::Builtin("str".into()),
        Value::Special("q".into()),
        callback,
        object,
    ] {
        let error = join(&mut rt, value).unwrap_err();
        assert_eq!(error.kind, "TypeError");
        assert_eq!(error.message, "Default array join requires an array");
        let array = rt.array(vec![Value::Number(42.0)]);
        assert_eq!(join(&mut rt, array).unwrap(), Value::String("42".into()));
    }
    assert!(trace.borrow().is_empty());
}

#[test]
fn join_walk_and_element_callbacks_share_work_limits_and_recover() {
    for callback in [false, true] {
        let (mut rt, _) = runtime();
        let (values, expected) = if callback {
            let callback = hook(&mut rt, "fn(x, begin(range(1000), \"hook\"))");
            let child = rt.object(IndexMap::from([("toString".into(), callback)]));
            (
                vec![child, Value::String("tail".into())],
                "hook,tail".into(),
            )
        } else {
            (vec![Value::Null; 512], ",".repeat(511))
        };
        let value = rt.array(values);
        rt.set_global("payload", value);
        limits(&mut rt, 100, 1_000_000);
        let error = rt.eval("joinDefault(payload)").unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(error.message, "Evaluation work limit exceeded");
        assert_eq!(rt.control_usage().work, 100);
        limits(&mut rt, 100_000, 1_000_000);
        assert_eq!(
            rt.eval("joinDefault(payload)").unwrap(),
            Value::String(expected)
        );
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn copied_elements_are_bounded_before_allocation_and_same_array_recovers() {
    for text in ["", &"x".repeat(8192)] {
        let (mut rt, _) = runtime();
        let value = rt.array(vec![Value::String(text.into()); 4]);
        rt.set_global("payload", value);
        limits(&mut rt, 100_000, 4096);
        let result = rt.eval("joinDefault(payload)");
        if text.is_empty() {
            assert_eq!(result.unwrap(), Value::String(",,,".into()));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
            assert!(rt.control_usage().work < 100);
        }
        limits(&mut rt, 1_000_000, 1_000_000);
        assert_eq!(
            rt.eval("joinDefault(payload)").unwrap(),
            Value::String([text; 4].join(","))
        );
    }
}

#[test]
fn repeated_joins_and_callbacks_keep_the_cumulative_allocation_budget() {
    let (mut rt, _) = runtime();
    let callback = hook(&mut rt, "fn(x, \"a moderately sized result\")");
    let child = rt.object(IndexMap::from([("toString".into(), callback)]));
    let value = rt.array(vec![child, Value::String("tail".into())]);
    rt.set_global("payload", value);
    let expected = Value::String("a moderately sized result,tail".into());
    limits(&mut rt, 100_000, 1_000_000);
    assert_eq!(rt.eval("joinDefault(payload)").unwrap(), expected);
    let once = rt.control_usage().intermediate_bytes;
    assert!(once > 0);
    limits(&mut rt, 100_000, once);
    assert_eq!(rt.eval("joinDefault(payload)").unwrap(), expected);
    let error = rt
        .eval("begin(joinDefault(payload), joinDefault(payload))")
        .unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Intermediate allocation budget exceeded");
    limits(&mut rt, 100_000, 1_000_000);
    assert_eq!(
        rt.eval("begin(joinDefault(payload), joinDefault(payload))")
            .unwrap(),
        expected
    );
}

#[test]
fn cancellation_during_join_and_element_output_copy_cleans_up_for_recovery() {
    for callback in [false, true] {
        for atomic in [false, true] {
            let (mut rt, _) = runtime();
            let (values, expected) = if callback {
                let text = "x".repeat(10_000);
                rt.set_global("text", Value::String(text.clone()));
                let callback = hook(&mut rt, "fn(x, text)");
                let child = rt.object(IndexMap::from([("toString".into(), callback)]));
                (vec![child], text)
            } else {
                (vec![Value::Null; 512], ",".repeat(511))
            };
            let value = rt.array(values);
            rt.set_global("payload", value);
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            let token = rt.cancellation_token();
            rt.set_controls(Some(
                RuntimeControls::new(RuntimeLimits::default()).with_interrupt_hook(
                    NonZeroUsize::new(1).unwrap(),
                    move || {
                        count.set(count.get() + 1);
                        if count.get() == 100 {
                            if atomic {
                                token.store(true, Ordering::Relaxed);
                            } else {
                                return Err(Error::new("Cancelled", "Default join interrupt"));
                            }
                        }
                        Ok(())
                    },
                ),
            ))
            .unwrap();
            let error = rt.eval("joinDefault(payload)").unwrap_err();
            assert_eq!(error.kind, "Cancelled");
            if !atomic {
                assert_eq!(error.message, "Default join interrupt");
            }
            assert_eq!(calls.get(), 100);
            rt.cancellation_token().store(false, Ordering::Relaxed);
            assert_eq!(
                rt.eval("joinDefault(payload)").unwrap(),
                Value::String(expected)
            );
            assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
        }
    }
}

#[test]
fn nested_default_joins_obey_depth_limits_and_release_active_frames() {
    let (mut rt, _) = runtime();
    let mut value = Value::Number(1.0);
    for _ in 0..64 {
        value = rt.array(vec![value]);
    }
    rt.set_global("payload", value);
    limits(&mut rt, 100_000, 1_000_000);
    let error = rt
        .eval_ast(
            &json!(["joinDefault", "payload"]),
            &EvalOptions {
                max_depth: 8,
                ..EvalOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert!(error.message.contains("nesting limit"));
    assert_eq!(
        rt.eval("joinDefault(payload)").unwrap(),
        Value::String("1".into())
    );
}

#[test]
fn detached_receiver_and_element_remain_rooted_across_callback_gc() {
    let (mut rt, _) = runtime();
    rt.register_sync_host("detach", |rt, _| {
        let array = rt.undefine(rt.global_env(), "payload");
        assert!(matches!(array, Value::Array(_)));
        let child = rt.get(&array, "0");
        rt.delete(&array, "0")?;
        rt.delete(&child, "toString")?;
        rt.collect_garbage(&[]);
        Ok(rt.object(IndexMap::new()))
    });
    let callback = hook(&mut rt, "fn(x, detach())");
    let fallback = hook(&mut rt, "fn(x, \"retained\")");
    let child = rt.object(IndexMap::from([
        ("toString".into(), callback),
        ("valueOf".into(), fallback),
    ]));
    let value = rt.array(vec![child.clone(), Value::String("tail".into())]);
    rt.set_global("payload", value.clone());
    assert_eq!(
        rt.eval("joinDefault(payload)").unwrap(),
        Value::String("retained,tail".into())
    );
    rt.collect_garbage(&[]);
    for value in [value, child] {
        assert_eq!(rt.root_value(&value).err().unwrap().kind, "InvalidHandle");
    }
    let value = rt.array(vec![Value::Number(42.0)]);
    assert_eq!(join(&mut rt, value).unwrap(), Value::String("42".into()));
}
