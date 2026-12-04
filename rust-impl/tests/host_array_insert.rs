use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, RuntimeControls, RuntimeLimits, Value};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    mem::size_of,
    num::NonZeroUsize,
    rc::Rc,
    sync::atomic::Ordering,
};

#[derive(Clone, Copy, Default)]
struct Allocations {
    target: usize,
    copies: usize,
    live_bytes: isize,
}

thread_local! {
    static WATCH: Cell<Option<Allocations>> = const { Cell::new(None) };
}

fn record(size: usize, allocated: bool) {
    let _ = WATCH.try_with(|watch| {
        if let Some(mut observed) = watch.get() {
            observed.copies += usize::from(allocated && size == observed.target);
            observed.live_bytes += if allocated {
                size as isize
            } else {
                -(size as isize)
            };
            watch.set(Some(observed));
        }
    });
}

struct ObservedAllocator;

// Observe only this thread's insertion, without allocating inside the observer.
unsafe impl GlobalAlloc for ObservedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size(), true);
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size(), true);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(layout.size(), false);
        record(size, true);
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record(layout.size(), false);
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: ObservedAllocator = ObservedAllocator;

struct Watch;

impl Watch {
    fn start(target: usize) -> Self {
        assert!(WATCH
            .replace(Some(Allocations {
                target,
                ..Allocations::default()
            }))
            .is_none());
        Self
    }
    fn allocations(&self) -> Allocations {
        WATCH.get().unwrap()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        WATCH.set(None);
    }
}

fn recover(rt: &mut Runtime) {
    rt.cancellation_token().store(false, Ordering::Relaxed);
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits::default())))
        .unwrap();
    assert_eq!(rt.eval("6*7").unwrap(), Value::Number(42.0));
}

fn numbers(values: &[i32]) -> Vec<Value> {
    values
        .iter()
        .map(|value| Value::Number(f64::from(*value)))
        .collect()
}

#[test]
fn empty_front_interior_end_and_clamped_insertions_preserve_identity() {
    for (input, index, expected) in [
        (vec![], 0, vec![7]),
        (vec![], usize::MAX, vec![7]),
        (vec![1, 2], 0, vec![7, 1, 2]),
        (vec![1, 2], 1, vec![1, 7, 2]),
        (vec![1, 2], 2, vec![1, 2, 7]),
        (vec![1, 2], usize::MAX, vec![1, 2, 7]),
    ] {
        let mut rt = Runtime::new();
        let array = rt.array(numbers(&input));
        let alias = array.clone();
        rt.insert_array(&array, index, Value::Number(7.0)).unwrap();
        assert_eq!(array, alias);
        assert_eq!(rt.array_values(&alias).unwrap(), numbers(&expected));
    }
}

fn sparse(rt: &mut Runtime) -> Value {
    let mut slots = Vec::with_capacity(8);
    slots.extend([
        Value::Number(10.0),
        Value::Undefined,
        Value::Undefined,
        Value::Undefined,
        Value::Number(40.0),
    ]);
    let array = rt.array(slots);
    rt.delete(&array, "1").unwrap();
    rt.delete(&array, "3").unwrap();
    rt.set(&array, "label", Value::String("kept".into()))
        .unwrap();
    rt.set(&array, "05", Value::Number(5.0)).unwrap();
    array
}

#[test]
fn sparse_holes_shift_but_present_undefined_and_named_properties_survive() {
    for index in [0, 1, 2, 3, 4, 5, usize::MAX] {
        let mut rt = Runtime::new();
        let array = sparse(&mut rt);
        let mut expected = rt.array_values(&array).unwrap();
        let inserted = index.min(expected.len());
        expected.insert(inserted, Value::Number(7.0));
        let holes = [1, 3].map(|hole| hole + usize::from(hole >= inserted));
        rt.insert_array(&array, index, Value::Number(7.0)).unwrap();
        assert_eq!(rt.array_values(&array).unwrap(), expected);
        for position in 0..expected.len() {
            assert_eq!(
                rt.has_own(&array, &position.to_string()),
                !holes.contains(&position)
            );
        }
        assert!(rt.has_own(&array, &inserted.to_string()));
        assert_eq!(rt.get(&array, "label"), Value::String("kept".into()));
        assert_eq!(rt.get(&array, "05"), Value::Number(5.0));
    }
}

#[test]
fn inserted_handles_preserve_cycles_and_shared_identity_through_gc() {
    let mut rt = Runtime::new();
    let shared = rt.object(IndexMap::from([("answer".into(), Value::Number(1.0))]));
    let array = rt.array(vec![shared.clone()]);
    rt.insert_array(&array, 1, shared.clone()).unwrap();
    rt.insert_array(&array, 0, array.clone()).unwrap();
    rt.set_global("array", array.clone());
    rt.collect_garbage(&[]);
    assert_eq!(rt.get(&array, "0"), array);
    assert_eq!(rt.get(&array, "1"), shared);
    assert_eq!(rt.get(&array, "2"), shared);
    rt.set(&shared, "answer", Value::Number(42.0)).unwrap();
    assert_eq!(rt.get(&rt.get(&array, "2"), "answer"), Value::Number(42.0));
}

#[test]
fn host_insertion_does_not_dispatch_or_replace_an_own_splice() {
    let mut rt = Runtime::new();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.register("custom_splice", move |_| {
        count.set(count.get() + 1);
        Err(Error::new("UnexpectedCall", "splice must not run"))
    });
    let splice = rt
        .lookup(
            rt.global_env(),
            "custom_splice",
            &EvalOptions::default(),
            true,
        )
        .unwrap();
    let array = rt.array(numbers(&[1, 2]));
    rt.set(&array, "splice", splice.clone()).unwrap();
    rt.insert_array(&array, 1, Value::Number(7.0)).unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(rt.get(&array, "splice"), splice);
    assert_eq!(rt.array_values(&array).unwrap(), numbers(&[1, 7, 2]));
}

#[test]
fn invalid_receivers_and_stale_array_generations_are_rejected() {
    let mut rt = Runtime::new();
    for receiver in [
        Value::Null,
        Value::String("array".into()),
        rt.object(IndexMap::new()),
    ] {
        assert_eq!(
            rt.insert_array(&receiver, 0, Value::Null).unwrap_err().kind,
            "TypeError"
        );
    }
    let expired = rt.array(vec![]);
    rt.collect_garbage(&[]);
    let fresh = rt.array(numbers(&[1, 2]));
    for receiver in [expired, Value::Array(usize::MAX)] {
        assert_eq!(
            rt.insert_array(&receiver, 0, Value::Null).unwrap_err().kind,
            "InvalidHandle"
        );
    }
    assert_eq!(rt.array_values(&fresh).unwrap(), numbers(&[1, 2]));
    recover(&mut rt);
}

#[test]
fn invalid_inserted_handles_and_unsafe_values_do_not_mutate_the_array() {
    let mut rt = Runtime::new();
    let array = rt.array(numbers(&[1, 2]));
    rt.set_global("array", array.clone());
    let expired = [
        rt.array(vec![]),
        rt.object(IndexMap::new()),
        rt.regexp("a", "").unwrap(),
        rt.closure(vec![], json!(1), rt.global_env(), EvalOptions::default()),
        rt.promise(async { Ok(Value::Null) }),
        rt.create_stream(Value::Null),
    ];
    rt.collect_garbage(&[]);
    for value in expired.into_iter().chain([
        Value::Array(usize::MAX),
        Value::Object(usize::MAX),
        Value::RegExp(usize::MAX),
        Value::Function(usize::MAX),
        Value::Promise(usize::MAX),
        Value::Stream(usize::MAX),
    ]) {
        assert_eq!(
            rt.insert_array(&array, 1, value).unwrap_err().kind,
            "InvalidHandle"
        );
        assert_eq!(rt.array_values(&array).unwrap(), numbers(&[1, 2]));
    }
    let unsafe_value = rt.object(IndexMap::from([(
        "then".into(),
        Value::Special("if".into()),
    )]));
    assert_eq!(
        rt.insert_array(&array, 1, unsafe_value).unwrap_err().kind,
        "LPESecurityError"
    );
    assert_eq!(rt.array_values(&array).unwrap(), numbers(&[1, 2]));
    recover(&mut rt);
}

const BYTE_LIMIT: usize = 256 * 1024;
const WORK_LIMIT: usize = 4096;
const PAYLOAD_LEN: usize = 500_003;

#[derive(Clone, Copy)]
enum Interrupt {
    None,
    ErrorAt(usize),
    TokenAt(usize),
}

#[derive(Clone, Copy, Debug)]
struct Measurement {
    copies: usize,
    retained: isize,
    bytes: usize,
    work: usize,
}

struct Probe {
    index: usize,
    value: Value,
    bytes: usize,
    work: Option<usize>,
    watched_size: usize,
    interrupt: Interrupt,
}

fn measure(rt: &mut Runtime, array: &Value, probe: Probe) -> (Result<Value>, Measurement) {
    let armed = Rc::new(Cell::new(false));
    let hook = armed.clone();
    let calls = Cell::new(0);
    let token = rt.cancellation_token();
    let interrupt = probe.interrupt;
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits {
            max_work: WORK_LIMIT,
            max_intermediate_bytes: BYTE_LIMIT,
            ..RuntimeLimits::default()
        })
        .with_interrupt_hook(NonZeroUsize::new(1).unwrap(), move || {
            if hook.get() {
                calls.set(calls.get() + 1);
                match interrupt {
                    Interrupt::ErrorAt(at) if calls.get() == at => {
                        return Err(Error::new("Cancelled", "insertion interrupt"));
                    }
                    Interrupt::TokenAt(at) if calls.get() == at => {
                        token.store(true, Ordering::Relaxed)
                    }
                    _ => {}
                }
            }
            Ok(())
        }),
    ))
    .unwrap();
    let array = array.clone();
    let value = RefCell::new(Some(probe.value));
    let measured = Rc::new(Cell::new(None));
    let result_slot = measured.clone();
    rt.register_sync_host("probe", move |rt, _| {
        let used = rt.control_usage().intermediate_bytes;
        rt.charge_intermediate(BYTE_LIMIT.checked_sub(used + probe.bytes).unwrap())?;
        if let Some(remaining) = probe.work {
            while rt.control_usage().work < WORK_LIMIT - remaining {
                rt.tick()?;
            }
        }
        let value = value.borrow_mut().take().expect("one probe invocation");
        let before = rt.control_usage();
        let watch = Watch::start(probe.watched_size);
        armed.set(true);
        let result = rt.insert_array(&array, probe.index, value);
        armed.set(false);
        let after = rt.control_usage();
        let allocations = watch.allocations();
        result_slot.set(Some(Measurement {
            copies: allocations.copies,
            retained: allocations.live_bytes,
            bytes: after.intermediate_bytes - before.intermediate_bytes,
            work: after.work - before.work,
        }));
        drop(watch);
        if let Err(error) = &result {
            rt.cancellation_token().store(false, Ordering::Relaxed);
            let repeated = rt.insert_array(&array, 0, Value::Null).unwrap_err();
            assert_eq!(repeated.kind, error.kind);
            assert_eq!(repeated.message, error.message);
        }
        result.map(|()| Value::Null)
    });
    let result = rt.eval("probe()");
    (result, measured.get().expect("probe completed"))
}

fn probe(index: usize, value: Value, bytes: usize) -> Probe {
    Probe {
        index,
        value,
        bytes,
        work: None,
        watched_size: 0,
        interrupt: Interrupt::None,
    }
}

#[test]
fn dense_insertion_work_covers_the_shifted_suffix_or_backing_growth() {
    for growing in [false, true] {
        for index in [0, 1, 2, usize::MAX] {
            let mut rt = Runtime::new();
            let mut slots = Vec::with_capacity(if growing { 2 } else { 4 });
            slots.extend(numbers(&[1, 2]));
            let array = rt.array(slots);
            let growth = if growing { 2 * size_of::<Value>() } else { 0 };
            let (result, measured) = measure(&mut rt, &array, probe(index, Value::Null, growth));
            assert_eq!(result.unwrap(), Value::Null);
            assert_eq!(
                measured.work,
                1 + if growing { 2 } else { 2 - index.min(2) }
            );
            assert_eq!(measured.bytes, growth);
            assert_eq!(measured.retained, growth as isize);
        }
    }
}

#[test]
fn spare_capacity_moves_owned_payloads_without_copying_or_charging_them() {
    for utf16 in [false, true] {
        let mut rt = Runtime::new();
        let payload = || {
            if utf16 {
                Value::Utf16(vec![0xd800; PAYLOAD_LEN])
            } else {
                Value::String("x".repeat(PAYLOAD_LEN))
            }
        };
        let mut slots = Vec::with_capacity(4);
        slots.extend([Value::Number(1.0), payload()]);
        let array = rt.array(slots);
        let mut request = probe(1, payload(), 0);
        request.watched_size = PAYLOAD_LEN * if utf16 { 2 } else { 1 };
        let (result, measured) = measure(&mut rt, &array, request);
        assert_eq!(result.unwrap(), Value::Null);
        assert_eq!(measured.copies, 0);
        assert_eq!(measured.bytes, 0);
        assert_eq!(measured.retained, 0);
        assert_eq!(measured.work, 2);
        assert_eq!(rt.get(&array, "length"), Value::Number(3.0));
    }
}

#[test]
fn backing_growth_is_precharged_and_failure_leaves_existing_slots_untouched() {
    for sufficient in [false, true] {
        let mut rt = Runtime::new();
        let array = rt.array(vec![
            Value::Number(1.0),
            Value::String("x".repeat(PAYLOAD_LEN)),
        ]);
        let before = rt.array_values(&array).unwrap();
        let growth = 2 * size_of::<Value>();
        let mut request = probe(1, Value::Number(7.0), growth - usize::from(!sufficient));
        request.watched_size = PAYLOAD_LEN;
        let (result, measured) = measure(&mut rt, &array, request);
        assert_eq!(measured.copies, 0);
        assert_eq!(measured.work, 3);
        if sufficient {
            assert_eq!(result.unwrap(), Value::Null);
            assert_eq!(measured.bytes, growth);
            assert_eq!(measured.retained, growth as isize);
            assert_eq!(rt.get(&array, "1"), Value::Number(7.0));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
            assert_eq!(rt.array_values(&array).unwrap(), before);
            assert_eq!(measured.bytes, 0);
        }
        recover(&mut rt);
    }
}

#[test]
fn sparse_bookkeeping_is_precharged_and_preserves_holes_on_failure() {
    for sufficient in [false, true] {
        let mut rt = Runtime::new();
        let array = sparse(&mut rt);
        let before = rt.array_values(&array).unwrap();
        let keys = rt.keys(&array);
        let bookkeeping = 2 * size_of::<usize>();
        let request = probe(1, Value::Null, bookkeeping - usize::from(!sufficient));
        let (result, measured) = measure(&mut rt, &array, request);
        if sufficient {
            assert_eq!(result.unwrap(), Value::Null);
            assert_eq!(measured.bytes, bookkeeping);
            assert_eq!(measured.retained, 0);
            assert!(rt.has_own(&array, "1"));
            assert!(!rt.has_own(&array, "2"));
            assert!(!rt.has_own(&array, "4"));
        } else {
            assert_eq!(result.unwrap_err().kind, "LimitError");
            assert_eq!(rt.array_values(&array).unwrap(), before);
            assert_eq!(rt.keys(&array), keys);
        }
        recover(&mut rt);
    }
}

#[test]
fn end_insertion_skips_sparse_offset_bookkeeping() {
    let mut rt = Runtime::new();
    let array = sparse(&mut rt);
    let (result, measured) = measure(&mut rt, &array, probe(usize::MAX, Value::Null, 0));
    assert_eq!(result.unwrap(), Value::Null);
    assert_eq!(measured.work, 1);
    assert_eq!(measured.bytes, 0);
    assert!(!rt.has_own(&array, "1"));
    assert!(!rt.has_own(&array, "3"));
    assert!(rt.has_own(&array, "5"));
}

#[test]
fn work_exhaustion_is_atomic_for_slots_and_sparse_holes() {
    for remaining in [0, 1, 4] {
        let mut rt = Runtime::new();
        let array = sparse(&mut rt);
        let before = rt.array_values(&array).unwrap();
        let keys = rt.keys(&array);
        let mut request = probe(1, Value::Null, 1024);
        request.work = Some(remaining);
        let (result, measured) = measure(&mut rt, &array, request);
        let error = result.unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(error.message, "Evaluation work limit exceeded");
        assert_eq!(measured.work, remaining);
        assert_eq!(measured.bytes, 0);
        assert_eq!(rt.array_values(&array).unwrap(), before);
        assert_eq!(rt.keys(&array), keys);
        recover(&mut rt);
    }
}

#[test]
fn interrupt_and_post_hook_token_cancellation_are_atomic_and_latched() {
    for interrupt in [
        Interrupt::ErrorAt(1),
        Interrupt::ErrorAt(2),
        Interrupt::TokenAt(2),
        Interrupt::ErrorAt(3),
        Interrupt::TokenAt(3),
    ] {
        let mut rt = Runtime::new();
        let array = rt.array(numbers(&[1, 2]));
        let before = rt.array_values(&array).unwrap();
        let mut request = probe(1, Value::Null, 1024);
        request.interrupt = interrupt;
        let (result, measured) = measure(&mut rt, &array, request);
        assert_eq!(result.unwrap_err().kind, "Cancelled");
        assert_eq!(measured.bytes, 0);
        assert_eq!(rt.array_values(&array).unwrap(), before);
        recover(&mut rt);
    }
    let mut rt = Runtime::new();
    let array = sparse(&mut rt);
    let before = rt.array_values(&array).unwrap();
    let keys = rt.keys(&array);
    let mut request = probe(1, Value::Null, 1024);
    request.interrupt = Interrupt::TokenAt(6);
    assert_eq!(
        measure(&mut rt, &array, request).0.unwrap_err().kind,
        "Cancelled"
    );
    assert_eq!(rt.array_values(&array).unwrap(), before);
    assert_eq!(rt.keys(&array), keys);
    recover(&mut rt);
    rt.cancellation_token().store(true, Ordering::Relaxed);
    assert_eq!(
        rt.insert_array(&array, 0, Value::Null).unwrap_err().kind,
        "Cancelled"
    );
    assert_eq!(rt.array_values(&array).unwrap(), before);
    recover(&mut rt);
}

#[test]
fn fifteen_thousand_short_children_fit_existing_work_limit_without_copying_shared_metadata() {
    let mut rt = Runtime::new();
    let marker = rt.object(IndexMap::from([(
        "payload".into(),
        Value::String("x".repeat(500_000)),
    )]));
    let children: Vec<_> = (0..15_000)
        .map(|_| rt.array(vec![Value::Number(1.0), marker.clone()]))
        .collect();
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 100_000,
        max_intermediate_bytes: 2 * 1024 * 1024,
        ..RuntimeLimits::default()
    })))
    .unwrap();
    rt.register_sync_host("probe", move |rt, _| {
        let before = rt.control_usage();
        let watch = Watch::start(500_000);
        for child in &children {
            rt.insert_array(child, 1, Value::Null)?;
        }
        let after = rt.control_usage();
        let copies = watch.allocations().copies;
        drop(watch);
        assert_eq!(copies, 0);
        assert_eq!(after.work - before.work, 45_000);
        assert_eq!(
            after.intermediate_bytes - before.intermediate_bytes,
            30_000 * size_of::<Value>()
        );
        for child in &children {
            assert_eq!(rt.get(child, "length"), Value::Number(3.0));
            assert_eq!(rt.get(child, "1"), Value::Null);
            assert_eq!(rt.get(child, "2"), marker);
        }
        Ok(Value::Null)
    });
    assert_eq!(rt.eval("probe()").unwrap(), Value::Null);
    assert!(rt.control_usage().work < 100_000);
    recover(&mut rt);
}

#[test]
fn host_special_syntax_children_survive_detachment_and_callback_gc_without_extra_roots() {
    for literal in [false, true] {
        let mut rt = Runtime::new();
        let child = rt.array(vec![Value::String("column".into()), Value::Number(42.0)]);
        let original = rt.array(vec![Value::String("container".into()), child.clone()]);
        rt.set_global("original", original.clone());
        rt.register_sync_host("collect", |rt, _| {
            rt.collect_garbage(&[]);
            Ok(Value::Null)
        });
        rt.register_special("inspect", |rt, args, env, options| {
            Box::pin(async move {
                let syntax = rt.ast_syntax(&args[0])?.into_owned();
                let reference = syntax.as_array().unwrap()[1].clone();
                assert!(reference.is_object(), "runtime-owned child reference");
                let child = rt.ast_value(&reference)?;
                let original = rt.lookup(env, "original", &options, true)?;
                rt.replace_array(&original, vec![Value::String("detached".into())])?;
                rt.undefine(env, "original");

                // No child argument, explicit GC root, or fresh ast_expression.
                let collect = json!(["collect"]);
                rt.eval_in(&collect, env, &options).await?;
                assert_eq!(rt.ast_value(&reference)?, child);
                assert_eq!(rt.get(&child, "0"), Value::String("column".into()));
                rt.insert_array(&child, 1, Value::Null)?;
                rt.eval_in(&collect, env, &options).await?;
                assert_eq!(rt.ast_value(&reference)?, child);
                assert_eq!(rt.get(&child, "1"), Value::Null);
                assert_eq!(rt.get(&child, "2"), Value::Number(42.0));
                Ok(Value::Number(42.0))
            })
        });
        let argument = if literal {
            json!(["container", rt.ast_literal(child.clone())])
        } else {
            rt.ast_expression(original).unwrap()
        };
        rt.set_controls(Some(RuntimeControls::new(RuntimeLimits::default())))
            .unwrap();
        let ast = json!(["inspect", argument]);
        assert_eq!(
            rt.eval_ast(&ast, &EvalOptions::default()).unwrap(),
            Value::Number(42.0)
        );
        rt.collect_garbage(&[]);
        assert_eq!(
            rt.insert_array(&child, 0, Value::Null).unwrap_err().kind,
            "InvalidHandle"
        );
        recover(&mut rt);
    }
}
