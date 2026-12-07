use futures::{executor::block_on, FutureExt};
use indexmap::IndexMap;
use lpe::{EvalOptions, PrimitiveHint, Result, Runtime, Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn named(rt: &mut Runtime, name: &str) -> Value {
    rt.lookup(rt.global_env(), name, &EvalOptions::default(), true)
        .unwrap()
}

fn convert(rt: &mut Runtime, value: Value, hint: PrimitiveHint) -> Result<Value> {
    let env = rt.global_env();
    block_on(rt.coerce_primitive_in(value, hint, env, &EvalOptions::default()))
}

#[test]
fn primitives_keep_their_types_and_values() {
    let mut rt = Runtime::new();
    for value in [
        Value::Undefined,
        Value::Null,
        Value::Bool(false),
        Value::Number(7.0),
        text("x"),
        Value::Utf16(vec![0xd800]),
    ] {
        for hint in [
            PrimitiveHint::Default,
            PrimitiveHint::Number,
            PrimitiveHint::String,
        ] {
            assert_eq!(convert(&mut rt, value.clone(), hint).unwrap(), value);
        }
    }
}

#[test]
fn numeric_and_default_array_conversion_do_not_retry_value_of_after_join() {
    for (hint, expected) in [
        (PrimitiveHint::Number, "VJ"),
        (PrimitiveHint::Default, "VJ"),
        (PrimitiveHint::String, "JV"),
    ] {
        let mut rt = Runtime::new();
        let array = rt.array(vec![]);
        rt.set_global("array", array.clone());
        let trace = Rc::new(RefCell::new(String::new()));
        let calls = Rc::new(Cell::new(0));
        let (events, count) = (trace.clone(), calls.clone());
        rt.register_sync_host("value", move |rt, _| {
            events.borrow_mut().push('V');
            count.set(count.get() + 1);
            Ok(if count.get() == 1 {
                rt.object(IndexMap::new())
            } else {
                Value::Number(9.0)
            })
        });
        let events = trace.clone();
        rt.register_sync_host("join", move |rt, _| {
            events.borrow_mut().push('J');
            Ok(rt.object(IndexMap::new()))
        });
        let value = named(&mut rt, "value");
        let join = named(&mut rt, "join");
        rt.set(&array, "valueOf", value).unwrap();
        rt.set(&array, "join", join).unwrap();
        let error = convert(&mut rt, array, hint).unwrap_err();
        assert_eq!(error.kind, "TypeError");
        assert_eq!(error.message, "Cannot convert object to primitive value");
        assert_eq!(&*trace.borrow(), expected);
        assert_eq!(calls.get(), 1);
    }
}

#[test]
fn join_primitives_are_returned_without_forcing_a_string() {
    for result in [Value::Null, Value::Number(7.0), Value::Bool(true)] {
        let mut rt = Runtime::new();
        let array = rt.array(vec![]);
        let output = result.clone();
        rt.register_sync_host("join", move |_, _| Ok(output.clone()));
        let join = named(&mut rt, "join");
        rt.set(&array, "join", join).unwrap();
        assert_eq!(
            convert(&mut rt, array, PrimitiveHint::Number).unwrap(),
            result
        );
    }
}

#[test]
fn value_of_can_replace_later_join_live_and_gc_cannot_drop_receiver() {
    let mut rt = Runtime::new();
    let array = rt.array(vec![]);
    let receiver = array.clone();
    rt.register_sync_host("join", |_, _| Ok(text("live")));
    rt.register_sync_host("value", move |rt, _| {
        rt.collect_garbage(&[]);
        let join = named(rt, "join");
        rt.set(&receiver, "join", join)?;
        Ok(rt.object(IndexMap::new()))
    });
    let value = named(&mut rt, "value");
    rt.set(&array, "valueOf", value).unwrap();
    rt.set(&array, "join", Value::Number(0.0)).unwrap();
    assert_eq!(
        convert(&mut rt, array, PrimitiveHint::Number).unwrap(),
        text("live")
    );
}

#[test]
fn default_array_join_keeps_cycle_suppression_and_string_entry_point() {
    let mut rt = Runtime::new();
    let array = rt.array(vec![text("a"), Value::Null]);
    rt.set(&array, "2", array.clone()).unwrap();
    assert_eq!(
        convert(&mut rt, array.clone(), PrimitiveHint::Number).unwrap(),
        text("a,,")
    );
    let env = rt.global_env();
    assert_eq!(
        block_on(rt.coerce_string_in(array, env, &EvalOptions::default())).unwrap(),
        text("a,,")
    );
}

#[test]
fn ordinary_object_order_and_date_default_hint_remain_distinct() {
    let mut rt = Runtime::new();
    let object = rt
        .eval("{valueOf=fn(x, 7), toString=fn(x, \"seven\")}")
        .unwrap();
    assert_eq!(
        convert(&mut rt, object.clone(), PrimitiveHint::Default).unwrap(),
        Value::Number(7.0)
    );
    assert_eq!(
        convert(&mut rt, object, PrimitiveHint::String).unwrap(),
        text("seven")
    );
    assert_eq!(
        convert(&mut rt, Value::Date(0), PrimitiveHint::Number).unwrap(),
        Value::Number(0.0)
    );
    let default = convert(&mut rt, Value::Date(0), PrimitiveHint::Default).unwrap();
    assert!(matches!(default, Value::String(_) | Value::Utf16(_)));
    assert_eq!(
        default,
        convert(&mut rt, Value::Date(0), PrimitiveHint::String).unwrap()
    );
}

#[test]
fn primitive_hooks_preserve_raw_throw_and_do_not_await_promises() {
    let mut rt = Runtime::new();
    let polled = Rc::new(Cell::new(false));
    let seen = polled.clone();
    rt.register_sync_host("value", move |rt, _| {
        let seen = seen.clone();
        Ok(rt.promise(
            async move {
                seen.set(true);
                Ok(Value::Number(42.0))
            }
            .boxed_local(),
        ))
    });
    let value = named(&mut rt, "value");
    let object = rt.object(IndexMap::from([("valueOf".into(), value)]));
    assert_eq!(
        convert(&mut rt, object, PrimitiveHint::Number).unwrap(),
        text("[object Object]")
    );
    assert!(!polled.get());
    let object = rt
        .eval("{valueOf=fn(x, throw(\"raw primitive\"))}")
        .unwrap();
    assert_eq!(
        convert(&mut rt, object, PrimitiveHint::Number)
            .unwrap_err()
            .value,
        Some(text("raw primitive"))
    );
}

#[test]
fn noncallable_array_join_uses_default_object_tag_without_retry() {
    let mut rt = Runtime::new();
    let array = rt.array(vec![]);
    rt.set(&array, "join", Value::Number(0.0)).unwrap();
    assert_eq!(
        convert(&mut rt, array, PrimitiveHint::Number).unwrap(),
        text("[object Array]")
    );
}
