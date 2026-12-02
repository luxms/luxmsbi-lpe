use futures::FutureExt;
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Runtime, RuntimeControls, RuntimeLimits, Value};
use serde_json::json;
use std::{cell::Cell, num::NonZeroUsize, rc::Rc, sync::atomic::Ordering};

fn runtime() -> Runtime {
    let mut rt = Runtime::new();
    rt.register_special("convert", |rt, args, env, options| {
        async move {
            let value = rt.eval_in(&args[0], env, &options).await?;
            rt.coerce_string_in(value, env, &options).await
        }
        .boxed_local()
    });
    rt
}

fn limits(rt: &mut Runtime, work: usize, bytes: usize) {
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: work,
        max_intermediate_bytes: bytes,
        ..RuntimeLimits::default()
    })))
    .unwrap();
}

fn assert_recovery(rt: &mut Runtime) {
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn wide_primitive_arrays_do_not_allocate_a_root_per_element() {
    let mut rt = runtime();
    let value = rt.array(vec![Value::Number(1.0); 10_000]);
    rt.set_global("payload", value);
    // Covers copied Values and UTF-16/UTF-8 output, not 10,000 TaskRoots.
    limits(&mut rt, 100_000, 600_000);
    let result = rt.eval("convert(payload)").unwrap();
    let Value::String(text) = result else {
        panic!("expected String");
    };
    assert_eq!(text.len(), 19_999);
    assert!(rt.control_usage().intermediate_bytes < 600_000);
    assert_recovery(&mut rt);
}

#[test]
fn copied_array_elements_are_reserved_before_large_payload_allocation() {
    for text in ["", &"x".repeat(8192)] {
        let mut rt = runtime();
        let value = rt.array(vec![Value::String(text.into()); 4]);
        rt.set_global("payload", value);
        limits(&mut rt, 100_000, 4096);
        let result = rt.eval("convert(payload)");
        if text.is_empty() {
            assert_eq!(result.unwrap(), Value::String(",,,".into()));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
            assert!(rt.control_usage().work < 100);
        }
        assert_recovery(&mut rt);
    }
}

#[test]
fn callbacks_and_repeated_conversions_share_cumulative_allocation_budget() {
    let mut rt = runtime();
    let callback = rt.eval("fn(x, \"a moderately sized result\")").unwrap();
    let value = rt.object(IndexMap::from([("toString".into(), callback)]));
    rt.set_global("payload", value);
    limits(&mut rt, 100_000, 1_000_000);
    rt.eval("convert(payload)").unwrap();
    let once = rt.control_usage().intermediate_bytes;
    limits(&mut rt, 100_000, once);
    rt.eval("convert(payload)").unwrap();
    let error = rt
        .eval("begin(convert(payload), convert(payload))")
        .unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Intermediate allocation budget exceeded");
    assert_recovery(&mut rt);
}

#[test]
fn noncallable_and_unused_hook_payloads_do_not_need_cloning() {
    let mut rt = runtime();
    let callback = rt.eval("fn(x, 7)").unwrap();
    let value = rt.object(IndexMap::from([
        ("toString".into(), Value::String("x".repeat(1_000_000))),
        ("valueOf".into(), callback),
    ]));
    rt.set(&value, "cycle", value.clone()).unwrap();
    rt.set_global("payload", value);
    limits(&mut rt, 1000, 4096);
    assert_eq!(
        rt.eval("convert(payload)").unwrap(),
        Value::String("7".into())
    );
    assert_recovery(&mut rt);
}

#[test]
fn joins_and_hooks_share_work_limits_and_recover() {
    for hook in [false, true] {
        let mut rt = runtime();
        let value = if hook {
            let callback = rt.eval("fn(x, begin(range(10000), \"never\"))").unwrap();
            rt.object(IndexMap::from([("toString".into(), callback)]))
        } else {
            rt.array(vec![Value::Null; 10_000])
        };
        rt.set_global("payload", value);
        limits(&mut rt, 100, 1_000_000);
        let error = rt.eval("convert(payload)").unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(error.message, "Evaluation work limit exceeded");
        assert_eq!(rt.control_usage().work, 100);
        assert_recovery(&mut rt);
    }
}

#[test]
fn cancellation_is_polled_during_join_and_callback_output_copy() {
    for hook in [false, true] {
        for atomic in [false, true] {
            let mut rt = runtime();
            let value = if hook {
                rt.set_global("text", Value::String("x".repeat(10_000)));
                let callback = rt.eval("fn(x, text)").unwrap();
                rt.object(IndexMap::from([("toString".into(), callback)]))
            } else {
                rt.array(vec![Value::Null; 10_000])
            };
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
                                return Err(Error::new("Cancelled", "String interrupt"));
                            }
                        }
                        Ok(())
                    },
                ),
            ))
            .unwrap();
            let error = rt.eval("convert(payload)").unwrap_err();
            assert_eq!(error.kind, "Cancelled");
            if !atomic {
                assert_eq!(error.message, "String interrupt");
            }
            assert_eq!(calls.get(), 100);
            rt.cancellation_token().store(false, Ordering::Relaxed);
            assert_recovery(&mut rt);
        }
    }
}

#[test]
fn nested_arrays_use_existing_depth_limits_without_native_recursion() {
    for controlled in [false, true] {
        let mut rt = runtime();
        let mut value = Value::Number(1.0);
        for _ in 0..1024 {
            value = rt.array(vec![value]);
        }
        rt.set_global("payload", value);
        if controlled {
            limits(&mut rt, 100_000, 1_000_000);
        }
        let error = rt
            .eval_ast(
                &json!(["convert", "payload"]),
                &EvalOptions {
                    max_depth: 32,
                    ..EvalOptions::default()
                },
            )
            .unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert!(error.message.contains("nesting limit"));
        assert_recovery(&mut rt);
    }
}

#[test]
fn callback_cannot_clear_runtime_controls_and_coercion_does_not_reset_them() {
    let mut rt = runtime();
    rt.register_sync_host("checkControls", |rt, _| {
        assert_eq!(rt.set_controls(None).unwrap_err().kind, "OptionsError");
        for _ in 0..1000 {
            rt.tick()?;
        }
        Ok(Value::String("never".into()))
    });
    let callback = rt
        .lookup(
            rt.global_env(),
            "checkControls",
            &EvalOptions::default(),
            true,
        )
        .unwrap();
    let value = rt.object(IndexMap::from([("toString".into(), callback)]));
    rt.set_global("payload", value);
    limits(&mut rt, 100, 1_000_000);
    assert_eq!(rt.eval("convert(payload)").unwrap_err().kind, "LimitError");
    assert_eq!(rt.control_usage().work, 100);
    assert_recovery(&mut rt);
}

#[test]
fn unused_then_payload_does_not_change_coercion_budget() {
    for array in [false, true] {
        let mut usage = Vec::new();
        for text in ["", &"x".repeat(1_000_000)] {
            let mut rt = runtime();
            let value = if array {
                rt.array(vec![])
            } else {
                rt.object(IndexMap::new())
            };
            rt.set(&value, "then", Value::String(text.into())).unwrap();
            rt.set_global("payload", value);
            limits(&mut rt, 1000, 4096);
            assert_eq!(
                rt.eval("convert(payload)").unwrap(),
                Value::String(if array { "" } else { "[object Object]" }.into())
            );
            usage.push(rt.control_usage());
            assert_recovery(&mut rt);
        }
        assert_eq!(usage[0], usage[1]);
    }
}

#[test]
fn then_validation_still_rejects_special_callbacks() {
    for array in [false, true] {
        for native in [false, true] {
            let mut rt = runtime();
            let value = if array {
                rt.array(vec![])
            } else {
                rt.object(IndexMap::new())
            };
            let callback = if native {
                rt.lookup(rt.global_env(), "convert", &EvalOptions::default(), true)
                    .unwrap()
            } else {
                Value::Special("q".into())
            };
            rt.set(&value, "then", callback).unwrap();
            rt.set_global("payload", value);
            limits(&mut rt, 1000, 4096);
            let error = rt.eval("convert(payload)").unwrap_err();
            assert_eq!(error.kind, "LPESecurityError");
            assert_eq!(
                error.message,
                "LPE security: Special forms cannot be used as then callbacks"
            );
            assert_recovery(&mut rt);
        }
    }
}
