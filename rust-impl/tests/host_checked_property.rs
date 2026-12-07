use futures::FutureExt;
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, RuntimeControls, RuntimeLimits, Value};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    num::NonZeroUsize,
    rc::Rc,
};

struct ObservedAllocator;

thread_local! {
    static WATCH: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

fn record(size: usize) {
    let _ = WATCH.try_with(|watch| {
        if let Some((target, count)) = watch.get() {
            if size == target {
                watch.set(Some((target, count + 1)));
            }
        }
    });
}

// Same thread-local, nonallocating observer as list_allocation_order.rs.
unsafe impl GlobalAlloc for ObservedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: ObservedAllocator = ObservedAllocator;

struct Watch;

impl Watch {
    fn start(size: usize) -> Self {
        assert!(WATCH.replace(Some((size, 0))).is_none());
        Self
    }
    fn count(&self) -> usize {
        WATCH.get().unwrap().1
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCH.set(None);
    }
}

const PAYLOAD_LEN: usize = 16_381;
const BYTE_LIMIT: usize = 128 * 1024;

fn payload(kind: &str) -> (Value, usize) {
    match kind {
        "string" => (Value::String("x".repeat(PAYLOAD_LEN)), PAYLOAD_LEN),
        "utf16" => (Value::Utf16(vec![0xd800; PAYLOAD_LEN]), PAYLOAD_LEN * 2),
        "builtin" => (Value::Builtin("x".repeat(PAYLOAD_LEN)), PAYLOAD_LEN),
        "special" => (Value::Special("x".repeat(PAYLOAD_LEN)), PAYLOAD_LEN),
        _ => unreachable!(),
    }
}

fn field(rt: &mut Runtime, kind: &str, payload: Value) -> (Value, &'static str) {
    let (value, key) = match kind {
        "object" => (rt.object(IndexMap::new()), "field"),
        "array-slot" => (rt.array(Vec::new()), "0"),
        "array-property" => (rt.array(Vec::new()), "field"),
        "regexp-index" => (rt.regexp("a", "").unwrap(), "lastIndex"),
        "regexp-property" => (rt.regexp("a", "").unwrap(), "field"),
        _ => unreachable!(),
    };
    rt.set(&value, key, payload).unwrap();
    rt.set_global("target", value.clone());
    (value, key)
}

#[derive(Clone, Copy, Debug)]
struct Measurement {
    copies: usize,
    bytes: usize,
    polls: usize,
}

fn read(
    rt: &mut Runtime,
    receiver: Value,
    key: &str,
    remaining: usize,
    watched_size: usize,
    interrupt_at: Option<usize>,
) -> (Result<Value>, Measurement) {
    let armed = Rc::new(Cell::new(false));
    let polls = Rc::new(Cell::new(0));
    let observation = Rc::new(Cell::new(None));
    let receiver = Rc::new(receiver);
    let key = Rc::new(key.to_owned());
    let armed_hook = armed.clone();
    let polls_hook = polls.clone();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits {
            max_work: 100_000,
            max_intermediate_bytes: BYTE_LIMIT,
            ..RuntimeLimits::default()
        })
        .with_interrupt_hook(NonZeroUsize::new(1).unwrap(), move || {
            if armed_hook.get() {
                let count = polls_hook.get() + 1;
                polls_hook.set(count);
                if interrupt_at == Some(count) {
                    return Err(Error::new("Cancelled", "checked property interrupt"));
                }
            }
            Ok(())
        }),
    ))
    .unwrap();
    let observed = observation.clone();
    let polled = polls.clone();
    rt.register_special("probe", move |rt, _, _, _| {
        let receiver = receiver.clone();
        let key = key.clone();
        let armed = armed.clone();
        let observed = observed.clone();
        let polled = polled.clone();
        async move {
            let used = rt.control_usage().intermediate_bytes;
            rt.charge_intermediate(BYTE_LIMIT.checked_sub(used + remaining).unwrap())?;
            let before = rt.control_usage().intermediate_bytes;
            let watch = Watch::start(watched_size);
            armed.set(true);
            let result = rt.get_checked(&receiver, &key);
            armed.set(false);
            observed.set(Some(Measurement {
                copies: watch.count(),
                bytes: rt.control_usage().intermediate_bytes - before,
                polls: polled.get(),
            }));
            drop(watch);
            result
        }
        .boxed_local()
    });
    let result = rt.eval("probe()");
    (result, observation.get().expect("probe completed"))
}

fn recovery(rt: &mut Runtime) {
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits::default())))
        .unwrap();
    assert_eq!(rt.eval("2+3").unwrap(), Value::Number(5.0));
}

#[test]
fn insufficient_payload_budget_rejects_before_any_copy() {
    for container in [
        "object",
        "array-slot",
        "array-property",
        "regexp-index",
        "regexp-property",
    ] {
        for kind in ["string", "utf16", "builtin", "special"] {
            let mut rt = Runtime::new();
            let (value, bytes) = payload(kind);
            let (receiver, key) = field(&mut rt, container, value);
            let (result, measurement) = read(&mut rt, receiver, key, bytes - 1, bytes, None);
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError", "{container}/{kind}");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
            assert_eq!(measurement.copies, 0, "{container}/{kind}");
            assert_eq!(measurement.bytes, 0);
            recovery(&mut rt);
        }
    }
}

#[test]
fn successful_property_reads_copy_once_and_charge_actual_owned_bytes() {
    for container in [
        "object",
        "array-slot",
        "array-property",
        "regexp-index",
        "regexp-property",
    ] {
        for kind in ["string", "utf16", "builtin", "special"] {
            let mut rt = Runtime::new();
            let (value, bytes) = payload(kind);
            let expected = value.clone();
            let (receiver, key) = field(&mut rt, container, value);
            let (result, measurement) = read(&mut rt, receiver, key, bytes, bytes, None);
            assert_eq!(result.unwrap(), expected, "{container}/{kind}");
            assert_eq!(measurement.copies, 1, "{container}/{kind}");
            assert_eq!(measurement.bytes, bytes);
            assert!(measurement.polls > 0);
        }
    }
}

#[test]
fn cancellation_precedes_borrowed_payload_copy() {
    for container in [
        "object",
        "array-slot",
        "array-property",
        "regexp-index",
        "regexp-property",
    ] {
        let mut rt = Runtime::new();
        let (value, bytes) = payload("string");
        let (receiver, key) = field(&mut rt, container, value);
        let (result, measurement) = read(&mut rt, receiver, key, bytes, bytes, Some(1));
        let error = result.unwrap_err();
        assert_eq!(error.kind, "Cancelled", "{container}");
        assert_eq!(error.message, "checked property interrupt");
        assert_eq!(measurement.copies, 0);
        assert_eq!(measurement.bytes, 0);
        assert_eq!(measurement.polls, 1);
        recovery(&mut rt);
    }
}

#[test]
fn indexed_characters_charge_only_their_final_utf8_or_utf16_payload() {
    for receiver in [
        Value::String("A\u{e9}\u{20ac}\u{1f600}".into()),
        Value::Utf16(vec![0x41, 0xe9, 0x20ac, 0xd83d, 0xde00]),
    ] {
        for (index, bytes) in [1, 2, 3, 2, 2].into_iter().enumerate() {
            for sufficient in [false, true] {
                let mut rt = Runtime::new();
                let key = index.to_string();
                let expected = rt.get(&receiver, &key);
                let (result, measurement) = read(
                    &mut rt,
                    receiver.clone(),
                    &key,
                    if sufficient { bytes } else { bytes - 1 },
                    bytes,
                    None,
                );
                if sufficient {
                    assert_eq!(result.unwrap(), expected);
                    assert_eq!(measurement.bytes, bytes);
                    assert_eq!(measurement.copies, 1);
                } else {
                    assert_eq!(result.unwrap_err().kind, "LimitError");
                    assert_eq!(measurement.bytes, 0);
                    assert_eq!(measurement.copies, 0);
                }
            }
        }
    }
}

#[test]
fn synthetic_json_methods_and_callable_names_have_exact_budgeted_results() {
    let mut rt = Runtime::new();
    let json = rt
        .lookup(rt.global_env(), "JSON", &EvalOptions::default(), true)
        .unwrap();
    for (value, key, bytes) in [
        (json.clone(), "parse", 10),
        (json, "stringify", 14),
        (Value::Builtin("JSON.parse".into()), "name", 5),
        (Value::Builtin("JSON.stringify".into()), "name", 9),
        (Value::Builtin("JSON.custom".into()), "name", 6),
        (Value::Builtin("+".into()), "name", 3),
        (Value::Special("let*".into()), "lpeName", 6),
    ] {
        let expected = rt.get(&value, key);
        let (result, measurement) = read(&mut rt, value.clone(), key, bytes - 1, bytes, None);
        assert_eq!(result.unwrap_err().kind, "LimitError");
        assert_eq!(measurement.copies, 0);
        assert_eq!(measurement.bytes, 0);
        let (result, measurement) = read(&mut rt, value, key, bytes, bytes, None);
        assert_eq!(result.unwrap(), expected);
        assert_eq!(measurement.copies, 1);
        assert_eq!(measurement.bytes, bytes);
    }
}

#[test]
fn sparse_indices_named_properties_and_special_shapes_match_get() {
    let mut rt = Runtime::new();
    let array = rt.array(vec![
        Value::Undefined,
        Value::Number(1.0),
        Value::String("x".into()),
    ]);
    rt.delete(&array, "0").unwrap();
    rt.set(&array, "4", Value::Bool(true)).unwrap();
    rt.set(&array, "01", Value::String("named".into())).unwrap();
    rt.set(&array, "4294967295", Value::String("not an index".into()))
        .unwrap();
    let object = rt.object(IndexMap::from([(
        "length".into(),
        Value::String("custom".into()),
    )]));
    let regex = rt.regexp("x", "g").unwrap();
    rt.set(&regex, "source", Value::String("own".into()))
        .unwrap();
    let json = rt
        .lookup(rt.global_env(), "JSON", &EvalOptions::default(), true)
        .unwrap();
    for value in [
        array,
        object,
        regex,
        json,
        Value::String("A\u{1f600}B".into()),
        Value::Utf16(vec![0xd800, 0x41, 0xdc00]),
        Value::Builtin("JSON.parse".into()),
        Value::Builtin("JSON.custom".into()),
        Value::Builtin("plus".into()),
        Value::Special("JSON.parse".into()),
        Value::Null,
        Value::Undefined,
        Value::Number(1.0),
        Value::Bool(true),
        Value::Date(0),
    ] {
        for key in [
            "0",
            "1",
            "2",
            "3",
            "4",
            "5",
            "01",
            "-1",
            "4294967295",
            "length",
            "source",
            "flags",
            "lastIndex",
            "parse",
            "stringify",
            "name",
            "lpeName",
            "missing",
        ] {
            let expected = rt.get(&value, key);
            let (result, _) = read(&mut rt, value.clone(), key, 4096, PAYLOAD_LEN, None);
            assert_eq!(result.unwrap(), expected, "{value:?}/{key}");
        }
    }
}

#[test]
fn handles_are_shared_without_deep_traversal_or_callback_invocation() {
    let mut rt = Runtime::new();
    let child = rt.object(IndexMap::from([("large".into(), payload("string").0)]));
    rt.set(&child, "cycle", child.clone()).unwrap();
    rt.register_sync_host("never", |_, _| {
        Err(Error::new("Unexpected", "must not invoke"))
    });
    let callback = rt
        .lookup(rt.global_env(), "never", &EvalOptions::default(), true)
        .unwrap();
    rt.set(&child, "toString", callback.clone()).unwrap();
    let array = rt.array(vec![child.clone()]);
    let regex = rt.regexp("x", "").unwrap();
    rt.set(&regex, "child", child.clone()).unwrap();
    for value in [child, array, regex, callback] {
        let (receiver, key) = field(&mut rt, "object", value.clone());
        let (result, measurement) = read(&mut rt, receiver, key, 0, PAYLOAD_LEN, None);
        assert_eq!(result.unwrap(), value);
        assert_eq!(measurement.bytes, 0);
        assert_eq!(measurement.copies, 0);
    }
}

#[test]
fn forbidden_keys_are_rejected_without_changing_unchecked_get() {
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
        let value = rt.object(IndexMap::from([(key.into(), payload("string").0)]));
        assert_eq!(rt.get(&value, key), payload("string").0);
        assert_eq!(
            rt.get_checked(&value, key).unwrap_err().kind,
            "LPESecurityError"
        );
        let (result, measurement) = read(&mut rt, value, key, 0, PAYLOAD_LEN, None);
        assert_eq!(result.unwrap_err().kind, "LPESecurityError");
        assert_eq!(measurement.bytes, 0);
        assert_eq!(measurement.copies, 0);
    }
}

#[test]
fn utf8_scans_and_long_keys_poll_before_reaching_the_result() {
    for text in ["A", "\u{e9}", "\u{1f600}"] {
        for key in ["length", "16380"] {
            let mut rt = Runtime::new();
            let receiver = Value::String(text.repeat(PAYLOAD_LEN));
            let (result, measurement) = read(&mut rt, receiver, key, 8, 2, Some(32));
            assert_eq!(result.unwrap_err().kind, "Cancelled");
            assert_eq!(measurement.polls, 32);
            assert_eq!(measurement.bytes, 0);
            assert_eq!(measurement.copies, 0);
            recovery(&mut rt);
        }
    }
    for key in ["length", "16380"] {
        let mut rt = Runtime::new();
        let receiver = Value::Utf16(vec![0xd800; PAYLOAD_LEN]);
        let (result, measurement) = read(&mut rt, receiver, key, 8, 2, Some(1));
        assert_eq!(result.unwrap_err().kind, "Cancelled");
        assert_eq!(measurement.polls, 1);
        assert_eq!(measurement.bytes, 0);
        assert_eq!(measurement.copies, 0);
        recovery(&mut rt);
    }
    let mut rt = Runtime::new();
    let object = rt.object(IndexMap::new());
    let (result, measurement) = read(
        &mut rt,
        object,
        &"k".repeat(PAYLOAD_LEN),
        0,
        PAYLOAD_LEN,
        Some(32),
    );
    assert_eq!(result.unwrap_err().kind, "Cancelled");
    assert_eq!(measurement.polls, 32);
    assert_eq!(measurement.bytes, 0);
    assert_eq!(measurement.copies, 0);
}

#[test]
fn repeated_reads_share_the_active_work_budget_and_recover() {
    let mut rt = Runtime::new();
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 64,
        ..RuntimeLimits::default()
    })))
    .unwrap();
    let receiver = rt.object(IndexMap::from([("v".into(), Value::Number(7.0))]));
    let calls = Rc::new(Cell::new(0));
    let completed = calls.clone();
    rt.register_special("probe", move |rt, _, _, _| {
        let receiver = receiver.clone();
        let completed = completed.clone();
        async move {
            for _ in 0..100 {
                rt.get_checked(&receiver, "v")?;
                completed.set(completed.get() + 1);
            }
            Ok(Value::Bool(true))
        }
        .boxed_local()
    });
    let error = rt.eval("probe()").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Evaluation work limit exceeded");
    assert!(calls.get() > 0 && calls.get() < 100);
    recovery(&mut rt);
}
