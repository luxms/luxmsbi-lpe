use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Runtime, RuntimeControls, RuntimeLimits, Value};
use std::{cell::Cell, num::NonZeroUsize, rc::Rc};

fn setup(pattern: &str, flags: &str) -> Runtime {
    let mut rt = Runtime::new();
    let re = rt.regexp(pattern, flags).unwrap();
    rt.set_global("re", re);
    rt
}

fn named(rt: &mut Runtime, name: &str) -> Value {
    rt.lookup(rt.global_env(), name, &EvalOptions::default(), true)
        .unwrap()
}

fn limits(rt: &mut Runtime, work: usize, bytes: usize) {
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: work,
        max_intermediate_bytes: bytes,
        ..RuntimeLimits::default()
    })))
    .unwrap();
}

fn recover(rt: &mut Runtime) {
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn nonprogressing_custom_exec_obeys_shared_work_budget() {
    for expr in [
        "invoke(\"a\", \"match\", re)",
        "replace(\"a\", re, \"x\")",
        "replaceAll(\"a\", re, \"x\")",
    ] {
        let mut rt = setup("a", "g");
        let re = named(&mut rt, "re");
        let exec = rt.eval("fn(x, [\"a\"])").unwrap();
        rt.set(&re, "exec", exec).unwrap();
        limits(&mut rt, 1000, 10_000_000);
        let error = rt.eval(expr).unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(error.message, "Evaluation work limit exceeded");
        recover(&mut rt);
    }
}

#[test]
fn global_loop_cancellation_and_following_query_recovery() {
    let mut rt = setup("a", "g");
    let re = named(&mut rt, "re");
    let exec = rt.eval("fn(x, [\"a\"])").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits::default()).with_interrupt_hook(
            NonZeroUsize::new(1).unwrap(),
            move || {
                calls.set(calls.get() + 1);
                if calls.get() == 200 {
                    Err(Error::new("Cancelled", "regex string loop"))
                } else {
                    Ok(())
                }
            },
        ),
    ))
    .unwrap();
    let error = rt.eval("replace(\"a\", re, \"x\")").unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "regex string loop");
    assert_eq!(count.get(), 200);
    recover(&mut rt);
    rt.delete(&re, "exec").unwrap();
    assert_eq!(
        rt.eval("replace(\"a\", re, \"x\")").unwrap(),
        Value::String("x".into())
    );
}

#[test]
fn global_results_and_replacement_output_share_allocation_budget() {
    for expr in [
        "invoke(input, \"match\", re)",
        "replaceAll(input, re, \"$&$&$&\")",
    ] {
        let mut rt = setup("a", "g");
        rt.set_global("input", Value::String("a".repeat(32)));
        limits(&mut rt, 1_000_000, 10_000_000);
        rt.eval(expr).unwrap();
        let bytes = rt.control_usage().intermediate_bytes;
        limits(&mut rt, 1_000_000, bytes);
        rt.eval(expr).unwrap();
        let error = rt.eval(&format!("begin({expr}, {expr})")).unwrap_err();
        assert_eq!(error.kind, "LimitError");
        assert_eq!(error.message, "Intermediate allocation budget exceeded");
        recover(&mut rt);
    }
}

#[test]
fn custom_length_never_preallocates_an_attacker_supplied_capacity() {
    let mut rt = setup("a", "");
    let re = named(&mut rt, "re");
    let result = rt.object(IndexMap::from([
        ("0".into(), Value::String("a".into())),
        ("index".into(), Value::Number(0.0)),
        ("length".into(), Value::Number(f64::INFINITY)),
    ]));
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    limits(&mut rt, 100_000, 16_384);
    let error = rt.eval("replace(\"a\", re, \"x\")").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Intermediate allocation budget exceeded");
    recover(&mut rt);
}

#[test]
fn unused_large_exec_result_metadata_is_not_copied() {
    let mut rt = setup("a", "");
    let re = named(&mut rt, "re");
    let result = rt.object(IndexMap::from([
        ("0".into(), Value::String("a".into())),
        ("index".into(), Value::Number(0.0)),
        ("length".into(), Value::Number(1.0)),
        ("unused".into(), Value::String("x".repeat(1_000_000))),
    ]));
    rt.set(&result, "cycle", result.clone()).unwrap();
    rt.set_global("result", result);
    let exec = rt.eval("fn(x, result)").unwrap();
    rt.set(&re, "exec", exec).unwrap();
    limits(&mut rt, 10_000, 32_768);
    assert_eq!(
        rt.eval("replace(\"a\", re, \"x\")").unwrap(),
        Value::String("x".into())
    );
    recover(&mut rt);
}

#[test]
fn selected_large_exec_result_fields_are_charged_before_copy() {
    for key in ["0", "index", "length", "groups"] {
        let mut rt = setup("a", "");
        let re = named(&mut rt, "re");
        let result = rt.object(IndexMap::from([
            ("0".into(), Value::String("a".into())),
            ("index".into(), Value::Number(0.0)),
            ("length".into(), Value::Number(1.0)),
        ]));
        rt.set(&result, key, Value::String("x".repeat(1_000_000)))
            .unwrap();
        rt.set_global("result", result);
        let exec = rt.eval("fn(x, result)").unwrap();
        rt.set(&re, "exec", exec).unwrap();
        limits(&mut rt, 10_000, 32_768);
        let error = rt.eval("replace(\"a\", re, \"x\")").unwrap_err();
        assert_eq!(error.kind, "LimitError", "{key}");
        assert_eq!(error.message, "Intermediate allocation budget exceeded");
        recover(&mut rt);
    }
}

#[test]
fn noncallable_exec_payload_is_borrowed_not_copied() {
    let mut rt = setup("a", "g");
    let re = named(&mut rt, "re");
    rt.set(&re, "exec", Value::String("x".repeat(1_000_000)))
        .unwrap();
    limits(&mut rt, 10_000, 32_768);
    assert_eq!(
        rt.eval("replaceAll(\"aa\", re, \"x\")").unwrap(),
        Value::String("xx".into())
    );
    recover(&mut rt);
}

#[test]
fn callback_cannot_reset_active_control_scope() {
    let mut rt = setup("a", "");
    rt.register_sync_host("replacement", |rt, _| {
        assert_eq!(rt.set_controls(None).unwrap_err().kind, "OptionsError");
        loop {
            rt.tick()?;
        }
    });
    limits(&mut rt, 1000, 1_000_000);
    let error = rt.eval("replace(\"a\", re, replacement)").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Evaluation work limit exceeded");
    recover(&mut rt);
}

#[test]
fn staged_results_and_groups_survive_gc_between_execs_and_callbacks() {
    let mut rt = setup("a", "g");
    let re = named(&mut rt, "re");
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.register_sync_host("exec", move |rt, _| {
        rt.collect_garbage(&[]);
        let index = count.get();
        count.set(index + 1);
        if index == 2 {
            return Ok(Value::Null);
        }
        let groups = rt.object(IndexMap::from([("a".into(), Value::Number(index as f64))]));
        Ok(rt.object(IndexMap::from([
            ("0".into(), Value::String("a".into())),
            ("index".into(), Value::Number(index as f64)),
            ("length".into(), Value::Number(1.0)),
            ("groups".into(), groups),
        ])))
    });
    let exec = named(&mut rt, "exec");
    rt.set(&re, "exec", exec).unwrap();
    rt.register_sync_host("replacement", |rt, args| {
        rt.collect_garbage(&[]);
        assert_eq!(rt.get(&args[3], "a"), args[1]);
        Ok(Value::String("X".into()))
    });
    limits(&mut rt, 10_000, 100_000);
    assert_eq!(
        rt.eval("replace(\"aa\", re, replacement)").unwrap(),
        Value::String("XX".into())
    );
    assert_eq!(calls.get(), 3);
    recover(&mut rt);
}

#[test]
fn recursive_replacement_callback_obeys_depth_and_recovers() {
    let mut rt = setup("a", "");
    let callback = rt.eval("fn(x, replace(\"a\", re, recursive))").unwrap();
    rt.set_global("recursive", callback);
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_depth: 16,
        ..RuntimeLimits::default()
    })))
    .unwrap();
    let error = rt.eval("replace(\"a\", re, recursive)").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    recover(&mut rt);
}
