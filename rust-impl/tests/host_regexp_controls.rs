use futures::FutureExt;
use indexmap::IndexMap;
use lpe::{Error, EvalOptions, Runtime, RuntimeControls, RuntimeLimits, Value};
use std::{cell::Cell, num::NonZeroUsize, rc::Rc};

fn runtime(pattern: &str, flags: &str) -> Runtime {
    let mut rt = Runtime::new();
    let regex = rt.regexp(pattern, flags).unwrap();
    rt.set_global("re", regex);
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

fn recovery(rt: &mut Runtime) {
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn factory_uses_the_existing_compiler_allocation_budget_and_recovers() {
    let mut rt = Runtime::new();
    rt.register_special("makeRegex", |rt, _, _, _| {
        async move { rt.regexp(&"a".repeat(1024), "") }.boxed_local()
    });
    limits(&mut rt, 100_000, 512);
    let error = rt.eval("makeRegex()").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Intermediate allocation budget exceeded");
    recovery(&mut rt);
}

#[test]
fn factory_polls_cancellation_inside_compiler_input() {
    let mut rt = Runtime::new();
    let armed = Rc::new(Cell::new(false));
    let calls = Rc::new(Cell::new(0));
    let active = armed.clone();
    let count = calls.clone();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits::default()).with_interrupt_hook(
            NonZeroUsize::new(1).unwrap(),
            move || {
                if active.get() {
                    count.set(count.get() + 1);
                    if count.get() == 50 {
                        return Err(Error::new("Cancelled", "Host regex compile"));
                    }
                }
                Ok(())
            },
        ),
    ))
    .unwrap();
    rt.register_special("makeRegex", move |rt, _, _, _| {
        armed.set(true);
        async move { rt.regexp(&"a".repeat(1024), "") }.boxed_local()
    });
    let error = rt.eval("makeRegex()").unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "Host regex compile");
    assert_eq!(calls.get(), 50);
    recovery(&mut rt);
}

#[test]
fn compiled_matcher_obeys_active_matching_work_budget() {
    let mut rt = runtime("(a+)+$", "");
    rt.set_global("input", Value::String(format!("{}!", "a".repeat(32))));
    limits(&mut rt, 1000, 1_000_000);
    let error = rt.eval("invoke(re, \"test\", input)").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Evaluation work limit exceeded");
    assert_eq!(rt.control_usage().work, 1000);
    recovery(&mut rt);
}

#[test]
fn compiled_matcher_polls_cancellation_without_recompiling() {
    let mut rt = runtime("(a+)+$", "");
    rt.set_global("input", Value::String(format!("{}!", "a".repeat(32))));
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits::default()).with_interrupt_hook(
            NonZeroUsize::new(1).unwrap(),
            move || {
                count.set(count.get() + 1);
                if count.get() == 500 {
                    return Err(Error::new("Cancelled", "Host regex match"));
                }
                Ok(())
            },
        ),
    ))
    .unwrap();
    let error = rt.eval("invoke(re, \"test\", input)").unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "Host regex match");
    assert_eq!(calls.get(), 500);
    recovery(&mut rt);
}

#[test]
fn input_and_match_output_use_the_same_intermediate_budget() {
    let mut rt = runtime("(?<word>a+)", "d");
    rt.set_global("input", Value::String("a".repeat(256)));
    limits(&mut rt, 100_000, 1_000_000);
    rt.eval("invoke(re, \"exec\", input)").unwrap();
    let once = rt.control_usage().intermediate_bytes;
    limits(&mut rt, 100_000, once);
    rt.eval("invoke(re, \"exec\", input)").unwrap();
    let error = rt
        .eval("begin(invoke(re, \"exec\", input), invoke(re, \"exec\", input))")
        .unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(error.message, "Intermediate allocation budget exceeded");
    recovery(&mut rt);
}

#[test]
fn unused_properties_and_noncallable_exec_are_not_copied() {
    let mut rt = runtime("a", "");
    let re = rt
        .lookup(rt.global_env(), "re", &EvalOptions::default(), false)
        .unwrap();
    rt.set(&re, "unused", Value::String("x".repeat(1_000_000)))
        .unwrap();
    rt.set(&re, "exec", Value::String("x".repeat(1_000_000)))
        .unwrap();
    rt.set(&re, "cycle", re.clone()).unwrap();
    limits(&mut rt, 1000, 16_384);
    assert_eq!(
        rt.eval("invoke(re, \"test\", \"a\")").unwrap(),
        Value::Bool(true)
    );
    assert_eq!(
        rt.eval("invoke(re, \"exec\", \"a\")").unwrap_err().kind,
        "TypeError"
    );
    recovery(&mut rt);
}

#[test]
fn last_index_skips_noncallable_hooks_without_copying_payloads() {
    let mut rt = runtime("a", "");
    let hook = rt.eval("fn(x, 0)").unwrap();
    let index = rt.object(IndexMap::from([
        ("valueOf".into(), Value::String("x".repeat(1_000_000))),
        ("toString".into(), hook),
    ]));
    let re = rt
        .lookup(rt.global_env(), "re", &EvalOptions::default(), false)
        .unwrap();
    rt.set(&re, "lastIndex", index).unwrap();
    limits(&mut rt, 1000, 16_384);
    assert_eq!(
        rt.eval("invoke(re, \"test\", \"a\")").unwrap(),
        Value::Bool(true)
    );
    recovery(&mut rt);
}

#[test]
fn callbacks_share_controls_and_cannot_clear_the_active_scope() {
    let mut rt = runtime("a", "");
    rt.register_sync_host("exhaust", |rt, _| {
        assert_eq!(rt.set_controls(None).unwrap_err().kind, "OptionsError");
        loop {
            rt.tick()?;
        }
    });
    let callback = rt
        .lookup(rt.global_env(), "exhaust", &EvalOptions::default(), true)
        .unwrap();
    let re = rt
        .lookup(rt.global_env(), "re", &EvalOptions::default(), false)
        .unwrap();
    rt.set(&re, "exec", callback).unwrap();
    limits(&mut rt, 200, 1_000_000);
    let error = rt.eval("invoke(re, \"test\", \"a\")").unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert_eq!(rt.control_usage().work, 200);
    recovery(&mut rt);
}

#[test]
fn recursive_string_hooks_obey_the_shared_depth_limit() {
    let mut rt = runtime("a", "");
    rt.register_special("convert", |rt, args, env, options| {
        async move {
            let value = rt.eval_in(&args[0], env, &options).await?;
            rt.coerce_string_in(value, env, &options).await
        }
        .boxed_local()
    });
    let callback = rt.eval("fn(x, convert(re))").unwrap();
    let re = rt
        .lookup(rt.global_env(), "re", &EvalOptions::default(), false)
        .unwrap();
    rt.set(&re, "toString", callback).unwrap();
    let error = rt
        .eval_with_options(
            "convert(re)",
            &EvalOptions {
                max_depth: 24,
                ..EvalOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, "LimitError");
    assert!(error.message.contains("nesting limit"));
    recovery(&mut rt);
}
