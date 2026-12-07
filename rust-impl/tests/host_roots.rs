use futures::executor::block_on;
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Result, Runtime, RuntimeControls, RuntimeLimits, Value, ValueRoot};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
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
            if allocated && size == observed.target {
                observed.copies += 1;
            }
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

// Keep the observer thread-local and nonallocating, as in host_checked_property.rs.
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

#[test]
fn detached_object_and_array_survive_separate_evaluations_and_gc() {
    for array_root in [false, true] {
        let mut rt = Runtime::new();
        let baseline = rt.live_allocations();
        let object = rt.object(IndexMap::from([("answer".into(), Value::Number(42.0))]));
        let array = rt.array(vec![object.clone()]);
        let value = if array_root {
            array.clone()
        } else {
            rt.object(IndexMap::from([("items".into(), array.clone())]))
        };
        rt.set_global("original", value.clone());
        let guard: ValueRoot = rt.root_value(&value).unwrap();
        assert_eq!(rt.undefine(rt.global_env(), "original"), value);
        for _ in 0..3 {
            assert_eq!(rt.eval("20+22").unwrap(), Value::Number(42.0));
            rt.collect_garbage(&[]);
            assert_eq!(rt.get(&array, "0"), object);
            assert_eq!(rt.get(&object, "answer"), Value::Number(42.0));
        }
        rt.set(&object, "answer", Value::Number(7.0)).unwrap();
        assert_eq!(rt.get(&rt.get(&array, "0"), "answer"), Value::Number(7.0));
        drop(guard);
        rt.collect_garbage(&[]);
        assert_eq!(rt.live_allocations(), baseline);
        assert_eq!(rt.root_value(&value).err().unwrap().kind, "InvalidHandle");
    }
}

#[test]
fn function_root_preserves_its_detached_environment_and_literals() {
    let mut rt = Runtime::new();
    let baseline = rt.live_allocations();
    let captured = rt.object(IndexMap::from([("answer".into(), Value::Number(42.0))]));
    let env = rt.new_env(
        IndexMap::from([("captured".into(), captured.clone())]),
        vec![rt.global_env()],
    );
    let literal = rt.array(vec![Value::Number(7.0)]);
    let ast = rt.ast_literal(literal.clone());
    let function = rt.closure(
        vec![],
        json!(["[", "captured", ast]),
        env,
        EvalOptions::default(),
    );
    rt.set_global("original", function.clone());
    let guard = rt.root_value(&function).unwrap();
    rt.undefine(rt.global_env(), "original");
    for _ in 0..3 {
        assert_eq!(rt.eval("1+1").unwrap(), Value::Number(2.0));
        rt.collect_garbage(&[]);
        let global = rt.global_env();
        let result = block_on(rt.call_value(function.clone(), vec![], global)).unwrap();
        assert_eq!(rt.get(&result, "0"), captured);
        assert_eq!(rt.get(&result, "1"), literal);
        assert_eq!(rt.get(&captured, "answer"), Value::Number(42.0));
    }
    drop(guard);
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
    assert_eq!(
        rt.root_value(&function).err().unwrap().kind,
        "InvalidHandle"
    );
}

#[test]
fn independent_guards_preserve_a_cycle_until_the_last_drop() {
    let mut rt = Runtime::new();
    let baseline = rt.live_allocations();
    let object = rt.object(IndexMap::new());
    let array = rt.array(vec![object.clone()]);
    rt.set(&object, "back", array.clone()).unwrap();
    rt.set_global("original", object.clone());
    let first = rt.root_value(&object).unwrap();
    let second = rt.root_value(&array).unwrap();
    rt.undefine(rt.global_env(), "original");
    rt.collect_garbage(&[]);
    assert_eq!(rt.get(&object, "back"), array);
    drop(first);
    rt.collect_garbage(&[]);
    assert_eq!(rt.get(&array, "0"), object);
    assert_eq!(rt.get(&object, "back"), array);
    drop(second);
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
}

#[test]
fn callback_can_return_an_owning_guard_without_borrowing_the_runtime() {
    let mut rt = Runtime::new();
    let captured = rt.array(vec![Value::Number(42.0)]);
    let saved = Rc::new(RefCell::new(None::<ValueRoot>));
    let slot = saved.clone();
    let value = captured.clone();
    rt.set_global("original", captured.clone());
    rt.register_special("capture", move |rt, _, _, _| {
        let result = rt.root_value(&value).map(|guard| {
            *slot.borrow_mut() = Some(guard);
            Value::Null
        });
        Box::pin(async move { result })
    });
    assert_eq!(rt.eval("capture()").unwrap(), Value::Null);
    rt.undefine(rt.global_env(), "original");
    rt.undefine(rt.global_env(), "capture");
    rt.collect_garbage(&[]);
    assert_eq!(rt.eval("3+4").unwrap(), Value::Number(7.0));
    rt.collect_garbage(&[]);
    assert_eq!(rt.get(&captured, "0"), Value::Number(42.0));
    saved.borrow_mut().take();
    rt.collect_garbage(&[]);
    assert_eq!(
        rt.root_value(&captured).err().unwrap().kind,
        "InvalidHandle"
    );
}

#[test]
fn dropping_roots_releases_weak_registry_entries_without_gc() {
    let rt = Runtime::new();
    drop(rt.root_value(&Value::Null).unwrap());
    // Warm registry capacity first, then observe only root allocation/drop.
    let watch = Watch::start(0);
    for _ in 0..256 {
        drop(rt.root_value(&Value::Null).unwrap());
    }
    let retained = watch.allocations().live_bytes;
    drop(watch);
    assert_eq!(retained, 0);
}

#[test]
fn guard_does_not_keep_runtime_or_host_captures_alive() {
    let mut rt = Runtime::new();
    let captured = Rc::new(());
    let weak = Rc::downgrade(&captured);
    rt.register("anchor", move |_| {
        let _ = &captured;
        Ok(Value::Null)
    });
    let value = rt.array(vec![]);
    let guard = rt.root_value(&value).unwrap();
    drop(rt);
    assert!(weak.upgrade().is_none());
    drop(guard);
}

#[test]
fn every_arena_kind_checks_direct_handle_liveness() {
    let mut rt = Runtime::new();
    let baseline = rt.live_allocations();
    let values = [
        rt.array(vec![]),
        rt.object(IndexMap::new()),
        rt.regexp("a", "").unwrap(),
        rt.closure(vec![], json!(1), rt.global_env(), EvalOptions::default()),
        rt.promise(async { Ok(Value::Null) }),
        rt.create_stream(Value::Null),
    ];
    let guards: Vec<_> = values
        .iter()
        .map(|value| rt.root_value(value).unwrap())
        .collect();
    rt.collect_garbage(&[]);
    for value in &values {
        drop(rt.root_value(value).unwrap());
    }
    drop(guards);
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
    // Populate the freed slots again; stale generations must stay invalid.
    let replacements = [
        rt.array(vec![]),
        rt.object(IndexMap::new()),
        rt.regexp("b", "").unwrap(),
        rt.closure(vec![], json!(2), rt.global_env(), EvalOptions::default()),
        rt.promise(async { Ok(Value::Null) }),
        rt.create_stream(Value::Null),
    ];
    for (old, new) in values.iter().zip(&replacements) {
        assert_ne!(old, new);
        assert_eq!(rt.root_value(old).err().unwrap().kind, "InvalidHandle");
        drop(rt.root_value(new).unwrap());
    }
    for value in [
        Value::Array(usize::MAX),
        Value::Object(usize::MAX),
        Value::RegExp(usize::MAX),
        Value::Function(usize::MAX),
        Value::Promise(usize::MAX),
        Value::Stream(usize::MAX),
    ] {
        assert_eq!(rt.root_value(&value).err().unwrap().kind, "InvalidHandle");
    }
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
    recover(&mut rt);
}

#[test]
fn rooting_does_not_bypass_existing_value_validation() {
    let mut rt = Runtime::new();
    let value = rt.object(IndexMap::from([(
        "then".into(),
        Value::Special("if".into()),
    )]));
    assert_eq!(
        rt.root_value(&value).err().unwrap().kind,
        "LPESecurityError"
    );
    rt.delete(&value, "then").unwrap();
    drop(rt.root_value(&value).unwrap());
    recover(&mut rt);
}

const PAYLOAD_LEN: usize = 16_381;
const BYTE_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug)]
struct Measurement {
    copies: usize,
    bytes: usize,
    work: usize,
}

fn measure(
    rt: &mut Runtime,
    value: Value,
    remaining: usize,
    watched_size: usize,
    interrupt: bool,
) -> (Result<Value>, Measurement) {
    let armed = Rc::new(Cell::new(false));
    let hook = armed.clone();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits {
            max_intermediate_bytes: BYTE_LIMIT,
            ..RuntimeLimits::default()
        })
        .with_interrupt_hook(NonZeroUsize::new(1).unwrap(), move || {
            if hook.get() && interrupt {
                Err(Error::new("Cancelled", "host root interrupt"))
            } else {
                Ok(())
            }
        }),
    ))
    .unwrap();
    let observed = Rc::new(Cell::new(None));
    let result_slot = observed.clone();
    rt.register_sync_host("probe", move |rt, _| {
        let used = rt.control_usage().intermediate_bytes;
        rt.charge_intermediate(BYTE_LIMIT.checked_sub(used + remaining).unwrap())?;
        let before = rt.control_usage();
        let watch = Watch::start(watched_size);
        armed.set(true);
        let result = rt.root_value(&value);
        armed.set(false);
        let after = rt.control_usage();
        result_slot.set(Some(Measurement {
            copies: watch.allocations().copies,
            bytes: after.intermediate_bytes - before.intermediate_bytes,
            work: after.work - before.work,
        }));
        drop(watch);
        drop(result?);
        assert_eq!(
            rt.control_usage(),
            after,
            "dropping a root does not refund its budget"
        );
        Ok(Value::Null)
    });
    let result = rt.eval("probe()");
    (result, observed.get().expect("probe completed"))
}

fn overhead() -> usize {
    let mut rt = Runtime::new();
    let (result, measurement) = measure(&mut rt, Value::Null, BYTE_LIMIT / 2, 0, false);
    assert_eq!(result.unwrap(), Value::Null);
    assert!(measurement.bytes > 0);
    assert_eq!(measurement.work, 1);
    measurement.bytes
}

#[test]
fn owned_payload_and_guard_allocations_are_charged_before_copy() {
    let overhead = overhead();
    for value in [
        Value::String("x".repeat(PAYLOAD_LEN)),
        Value::Utf16(vec![0xd800; PAYLOAD_LEN]),
        Value::Builtin("x".repeat(PAYLOAD_LEN)),
        Value::Special("x".repeat(PAYLOAD_LEN)),
    ] {
        let bytes = if matches!(value, Value::Utf16(_)) {
            PAYLOAD_LEN * 2
        } else {
            PAYLOAD_LEN
        };
        for sufficient in [false, true] {
            let mut rt = Runtime::new();
            let remaining = overhead + bytes - usize::from(!sufficient);
            let (result, measured) = measure(&mut rt, value.clone(), remaining, bytes, false);
            assert_eq!(measured.work, 1);
            if sufficient {
                assert_eq!(result.unwrap(), Value::Null);
                assert_eq!(measured.copies, 1);
                assert_eq!(measured.bytes, overhead + bytes);
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.kind, "LimitError");
                assert_eq!(error.message, "Intermediate allocation budget exceeded");
                assert_eq!(measured.copies, 0);
            }
            recover(&mut rt);
        }
    }
}

#[test]
fn guard_storage_requires_budget_even_for_a_primitive() {
    let mut rt = Runtime::new();
    let (result, measurement) = measure(&mut rt, Value::Null, 0, 0, false);
    assert_eq!(result.unwrap_err().kind, "LimitError");
    assert_eq!(measurement.bytes, 0);
    recover(&mut rt);
}

#[test]
fn large_cyclic_graph_is_rooted_shallowly_without_copying_its_payload() {
    let overhead = overhead();
    let mut rt = Runtime::new();
    let object = rt.object(IndexMap::from([(
        "payload".into(),
        Value::String("x".repeat(PAYLOAD_LEN)),
    )]));
    let array = rt.array(vec![object.clone(); 1024]);
    rt.set(&object, "cycle", array.clone()).unwrap();
    let (result, measurement) = measure(&mut rt, object, overhead, PAYLOAD_LEN, false);
    assert_eq!(result.unwrap(), Value::Null);
    assert_eq!(measurement.copies, 0);
    assert_eq!(measurement.bytes, overhead);
    assert_eq!(measurement.work, 1);
    rt.collect_garbage(&[]);
    assert_eq!(rt.root_value(&array).err().unwrap().kind, "InvalidHandle");
    recover(&mut rt);
}

#[test]
fn cancellation_precedes_payload_copy_and_the_next_query_recovers() {
    let mut rt = Runtime::new();
    let (result, measurement) = measure(
        &mut rt,
        Value::String("x".repeat(PAYLOAD_LEN)),
        BYTE_LIMIT / 2,
        PAYLOAD_LEN,
        true,
    );
    let error = result.unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "host root interrupt");
    assert_eq!(measurement.copies, 0);
    assert_eq!(measurement.bytes, 0);
    assert_eq!(measurement.work, 1);
    recover(&mut rt);
    rt.cancellation_token().store(true, Ordering::Relaxed);
    assert_eq!(rt.root_value(&Value::Null).err().unwrap().kind, "Cancelled");
    recover(&mut rt);
}

#[test]
fn repeated_root_creation_shares_work_and_allocation_budgets() {
    for work_limited in [false, true] {
        let mut rt = Runtime::new();
        rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
            max_work: if work_limited { 64 } else { 100_000 },
            max_intermediate_bytes: if work_limited { BYTE_LIMIT } else { 4096 },
            ..RuntimeLimits::default()
        })))
        .unwrap();
        let successes = Rc::new(Cell::new(0));
        let count = successes.clone();
        rt.register_sync_host("probe", move |rt, _| {
            assert_eq!(rt.set_controls(None).unwrap_err().kind, "OptionsError");
            loop {
                match rt.root_value(&Value::Null) {
                    Ok(root) => {
                        count.set(count.get() + 1);
                        drop(root);
                    }
                    Err(error) => {
                        let repeated = rt.root_value(&Value::Null).err().unwrap();
                        assert_eq!(repeated.kind, error.kind);
                        assert_eq!(repeated.message, error.message);
                        return Err(error);
                    }
                }
            }
        });
        let error = rt.eval("probe()").unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(
            error.message,
            if work_limited {
                "Evaluation work limit exceeded"
            } else {
                "Intermediate allocation budget exceeded"
            }
        );
        assert!(successes.get() > 1);
        assert_eq!(rt.eval("6*7").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn rooting_outside_evaluation_does_not_start_a_budget_scope() {
    let mut rt = Runtime::new();
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 0,
        max_intermediate_bytes: 0,
        ..RuntimeLimits::default()
    })))
    .unwrap();
    let before = rt.control_usage();
    drop(rt.root_value(&Value::Null).unwrap());
    assert_eq!(rt.control_usage(), before);
    assert_eq!(rt.eval("1").unwrap_err().kind, "LimitError");
    recover(&mut rt);
}

#[test]
fn concurrent_root_growth_has_linear_charges_and_releases_storage() {
    let per_root = overhead();
    for count in [64, 2048] {
        let mut rt = Runtime::new();
        drop(rt.root_value(&Value::Null).unwrap());
        rt.set_controls(Some(RuntimeControls::new(RuntimeLimits::default())))
            .unwrap();
        rt.register_sync_host("probe", move |rt, _| {
            let mut guards = Vec::with_capacity(count);
            let before = rt.control_usage();
            let watch = Watch::start(0);
            for _ in 0..count {
                guards.push(rt.root_value(&Value::Null)?);
            }
            let after = rt.control_usage();
            assert_eq!(
                after.intermediate_bytes - before.intermediate_bytes,
                count * per_root
            );
            assert_eq!(after.work - before.work, count);
            for guard in guards.drain(..).rev() {
                drop(guard);
            }
            let retained = watch.allocations().live_bytes;
            drop(watch);
            assert_eq!(retained, 0, "root storage is released without explicit GC");
            assert_eq!(
                rt.control_usage(),
                after,
                "drop never refunds cumulative charges"
            );
            Ok(Value::Null)
        });
        assert_eq!(rt.eval("probe()").unwrap(), Value::Null);
        recover(&mut rt);
    }
}

#[test]
fn many_concurrent_roots_release_only_dropped_values_during_gc() {
    let mut rt = Runtime::new();
    let baseline = rt.live_allocations();
    let values: Vec<_> = (0..512)
        .map(|index| rt.array(vec![Value::Number(index as f64)]))
        .collect();
    let original = rt.array(values.clone());
    rt.set_global("original", original.clone());
    let mut guards: Vec<_> = values
        .iter()
        .map(|value| Some(rt.root_value(value).unwrap()))
        .collect();
    rt.undefine(rt.global_env(), "original");
    rt.collect_garbage(&[]);
    assert_eq!(
        rt.root_value(&original).err().unwrap().kind,
        "InvalidHandle"
    );
    for (index, value) in values.iter().enumerate() {
        assert_eq!(rt.get(value, "0"), Value::Number(index as f64));
    }
    for guard in guards.iter_mut().step_by(2) {
        drop(guard.take());
    }
    rt.collect_garbage(&[]);
    assert_eq!(rt.eval("6*7").unwrap(), Value::Number(42.0));
    rt.collect_garbage(&[]);
    for (index, value) in values.iter().enumerate() {
        if index % 2 == 0 {
            assert_eq!(rt.root_value(value).err().unwrap().kind, "InvalidHandle");
        } else {
            assert_eq!(rt.get(value, "0"), Value::Number(index as f64));
        }
    }
    drop(guards);
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
}

#[test]
fn post_hook_cancellation_stays_latched_after_catch_and_token_clear() {
    let mut rt = Runtime::new();
    let armed = Rc::new(Cell::new(false));
    let hook = armed.clone();
    let token = rt.cancellation_token();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits::default()).with_interrupt_hook(
            NonZeroUsize::new(1).unwrap(),
            move || {
                if hook.replace(false) {
                    token.store(true, Ordering::Relaxed);
                }
                Ok(())
            },
        ),
    ))
    .unwrap();
    rt.register_sync_host("probe", move |rt, _| {
        let before = rt.control_usage();
        armed.set(true);
        let error = rt.root_value(&Value::Null).err().unwrap();
        assert_eq!(error.kind, "Cancelled");
        assert_eq!(error.message, "Evaluation cancelled");
        let after = rt.control_usage();
        assert_eq!(after.work, before.work + 1);
        assert_eq!(after.intermediate_bytes, before.intermediate_bytes);
        rt.cancellation_token().store(false, Ordering::Relaxed);
        let repeated = rt.root_value(&Value::Null).err().unwrap();
        assert_eq!(repeated.kind, error.kind);
        assert_eq!(repeated.message, error.message);
        assert_eq!(rt.control_usage(), after);
        assert_eq!(rt.tick().unwrap_err().kind, "Cancelled");
        Ok(Value::Null)
    });
    let error = rt.eval("probe()").unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "Evaluation cancelled");
    recover(&mut rt);
}
