use futures::FutureExt;
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Runtime, RuntimeControls, RuntimeLimits, Value};

fn target(rt: &mut Runtime, kind: &str) -> Value {
    let value = match kind {
        "object" => rt.object(IndexMap::new()),
        "array" => rt.array(Vec::new()),
        "regexp" => rt.regexp("a", "").unwrap(),
        _ => unreachable!(),
    };
    rt.set_global("target", value.clone());
    value
}

fn limits(rt: &mut Runtime) {
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 10_000,
        max_intermediate_bytes: 4096,
        ..RuntimeLimits::default()
    })))
    .unwrap();
}

#[test]
fn large_noncallable_payloads_are_not_copied_or_charged() {
    for kind in ["object", "array", "regexp"] {
        for utf16 in [false, true] {
            let mut rt = Runtime::new();
            let receiver = target(&mut rt, kind);
            let payload = if utf16 {
                Value::Utf16(vec![0xd800; 1_000_000])
            } else {
                Value::String("x".repeat(1_000_000))
            };
            rt.set(&receiver, "match", payload).unwrap();
            rt.register_special("inspect", move |rt, _, _, _| {
                let receiver = receiver.clone();
                async move {
                    let before = rt.control_usage().intermediate_bytes;
                    assert_eq!(rt.own_callable(&receiver, "match")?, None);
                    assert!(rt.has_own(&receiver, "match"));
                    assert_eq!(rt.control_usage().intermediate_bytes, before);
                    Ok(Value::Bool(true))
                }
                .boxed_local()
            });
            limits(&mut rt);
            assert_eq!(rt.eval("inspect()").unwrap(), Value::Bool(true), "{kind}");
            assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
        }
    }
}

#[test]
fn callable_payload_copy_is_charged_exactly_once() {
    for kind in ["object", "array", "regexp"] {
        let mut rt = Runtime::new();
        let receiver = target(&mut rt, kind);
        rt.set(&receiver, "match", Value::Builtin("str".into()))
            .unwrap();
        rt.register_special("inspect", move |rt, _, _, _| {
            let receiver = receiver.clone();
            async move {
                let before = rt.control_usage().intermediate_bytes;
                assert_eq!(
                    rt.own_callable(&receiver, "match")?,
                    Some(Value::Builtin("str".into()))
                );
                assert_eq!(
                    rt.control_usage().intermediate_bytes - before,
                    std::mem::size_of::<Value>() + 3
                );
                Ok(Value::Bool(true))
            }
            .boxed_local()
        });
        limits(&mut rt);
        assert_eq!(rt.eval("inspect()").unwrap(), Value::Bool(true), "{kind}");
    }
}

#[test]
fn large_callable_payload_is_rejected_before_copy_and_evaluation_recovers() {
    for kind in ["object", "array", "regexp"] {
        let mut rt = Runtime::new();
        let receiver = target(&mut rt, kind);
        // A host-supplied builtin name is callable data even when not registered.
        // Reading it must account the owned name, without attempting invocation.
        rt.set(&receiver, "match", Value::Builtin("x".repeat(1_000_000)))
            .unwrap();
        rt.register_special("inspect", move |rt, _, _, _| {
            let receiver = receiver.clone();
            async move {
                rt.own_callable(&receiver, "match")?;
                Ok(Value::Bool(true))
            }
            .boxed_local()
        });
        limits(&mut rt);
        let error = rt.eval("inspect()").unwrap_err();
        assert_eq!(error.kind, "LimitError", "{kind}");
        assert_eq!(error.message, "Intermediate allocation budget exceeded");
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn function_handle_identity_is_preserved_without_invocation() {
    for kind in ["object", "array", "regexp"] {
        let mut rt = Runtime::new();
        let receiver = target(&mut rt, kind);
        rt.register_sync_host("callback", |_, _| {
            Err(Error::new("Unexpected", "must not invoke"))
        });
        let callback = rt
            .lookup(rt.global_env(), "callback", &EvalOptions::default(), true)
            .unwrap();
        rt.set(&receiver, "match", callback.clone()).unwrap();
        rt.register_special("inspect", move |rt, _, _, _| {
            let receiver = receiver.clone();
            let callback = callback.clone();
            async move {
                let before = rt.control_usage().intermediate_bytes;
                assert_eq!(rt.own_callable(&receiver, "match")?, Some(callback));
                assert_eq!(
                    rt.control_usage().intermediate_bytes - before,
                    std::mem::size_of::<Value>()
                );
                Ok(Value::Bool(true))
            }
            .boxed_local()
        });
        limits(&mut rt);
        assert_eq!(rt.eval("inspect()").unwrap(), Value::Bool(true), "{kind}");
    }
}

#[test]
fn has_own_distinguishes_live_noncallable_shadows_from_missing_properties() {
    for (kind, key) in [
        ("object", "toString"),
        ("array", "join"),
        ("regexp", "test"),
    ] {
        let mut rt = Runtime::new();
        let receiver = target(&mut rt, kind);
        assert_eq!(rt.own_callable(&receiver, key).unwrap(), None);
        assert!(!rt.has_own(&receiver, key));
        for shadow in [Value::Undefined, Value::Null, Value::Number(7.0)] {
            rt.set(&receiver, key, shadow).unwrap();
            assert_eq!(rt.own_callable(&receiver, key).unwrap(), None);
            assert!(rt.has_own(&receiver, key));
        }
        rt.set(&receiver, key, Value::Builtin("str".into()))
            .unwrap();
        assert_eq!(
            rt.own_callable(&receiver, key).unwrap(),
            Some(Value::Builtin("str".into()))
        );
        rt.delete(&receiver, key).unwrap();
        assert_eq!(rt.own_callable(&receiver, key).unwrap(), None);
        assert!(!rt.has_own(&receiver, key));
    }
}

#[test]
fn noncallable_objects_are_not_coerced_or_traversed() {
    let mut rt = Runtime::new();
    let receiver = target(&mut rt, "object");
    let payload = rt.eval("{toString=fn(x, throw(\"unused\"))}").unwrap();
    rt.set(&payload, "cycle", payload.clone()).unwrap();
    rt.set(&receiver, "match", payload).unwrap();
    assert_eq!(rt.own_callable(&receiver, "match").unwrap(), None);
    assert!(rt.has_own(&receiver, "match"));
}

#[test]
fn forbidden_keys_cannot_expose_host_supplied_callable_fields() {
    let mut rt = Runtime::new();
    for key in [
        "constructor",
        "prototype",
        "__proto__",
        "caller",
        "callee",
        "arguments",
        "__defineGetter__",
        "__defineSetter__",
        "__lookupGetter__",
        "__lookupSetter__",
    ] {
        let receiver = rt.object(IndexMap::from([(key.into(), Value::Builtin("str".into()))]));
        assert_eq!(
            rt.own_callable(&receiver, key).unwrap_err().kind,
            "LPESecurityError",
            "{key}"
        );
    }
}

#[test]
fn accessor_does_not_synthesize_inherited_or_host_methods() {
    let mut rt = Runtime::new();
    for receiver in [
        Value::String("x".into()),
        Value::Null,
        Value::Undefined,
        Value::Builtin("str".into()),
    ] {
        assert_eq!(rt.own_callable(&receiver, "toString").unwrap(), None);
    }
    let json = rt
        .lookup(rt.global_env(), "JSON", &EvalOptions::default(), true)
        .unwrap();
    assert_eq!(rt.own_callable(&json, "parse").unwrap(), None);
}

#[test]
fn array_slots_and_regexp_last_index_are_own_data_properties() {
    let mut rt = Runtime::new();
    let callback = Value::Builtin("str".into());
    let array = rt.array(vec![callback.clone()]);
    assert_eq!(
        rt.own_callable(&array, "0").unwrap(),
        Some(callback.clone())
    );
    assert_eq!(rt.own_callable(&array, "length").unwrap(), None);
    rt.delete(&array, "0").unwrap();
    assert_eq!(rt.own_callable(&array, "0").unwrap(), None);
    assert!(!rt.has_own(&array, "0"));
    let regex = rt.regexp("a", "").unwrap();
    rt.set(&regex, "lastIndex", callback.clone()).unwrap();
    assert_eq!(
        rt.own_callable(&regex, "lastIndex").unwrap(),
        Some(callback)
    );
}
