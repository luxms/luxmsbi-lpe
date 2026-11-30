use futures::{executor::block_on, FutureExt};
use lpe::{Ast, EvalOptions, Result, Runtime, RuntimeControls, RuntimeLimits, Value};
use serde_json::json;
use std::task::Poll;

fn runtime() -> Runtime {
    let mut rt = Runtime::new();
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 100_000,
        max_intermediate_bytes: 4 * 1024 * 1024,
        max_depth: 32,
    })))
    .unwrap();
    rt.register_special("nativeEval", |rt, args, env, options| {
        Box::pin(async move {
            let value = rt.ast_value(&args[0])?;
            rt.eval_value_in(value, env, &options).await
        })
    });
    rt
}

fn evaluate(rt: &mut Runtime, expression: Value) -> Result<Value> {
    let literal = rt.ast_literal(expression);
    rt.eval_ast(&json!(["nativeEval", literal]), &EvalOptions::default())
}

#[test]
fn unused_cycles_and_callables_are_not_traversed() {
    for (head, prefix, expected) in [
        (
            "if",
            vec![Value::Bool(true), Value::Number(7.0)],
            Value::Number(7.0),
        ),
        ("and", vec![Value::Bool(false)], Value::Bool(false)),
        ("or", vec![Value::Bool(true)], Value::Bool(true)),
        ("q", vec![Value::Number(7.0)], Value::String("7".into())),
        ("\"", vec![Value::Number(7.0)], Value::String("7".into())),
    ] {
        let mut rt = runtime();
        let cycle = rt.array(vec![]);
        rt.set(&cycle, "0", cycle.clone()).unwrap();
        let mut items = vec![Value::String(head.into())];
        items.extend(prefix);
        items.push(cycle);
        let expression = rt.array(items);
        assert_eq!(evaluate(&mut rt, expression).unwrap(), expected, "{head}");
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
    let mut rt = runtime();
    let function = rt.eval("fn(x,x+2)").unwrap();
    let call = rt.array(vec![function, Value::Number(7.0)]);
    let expression = rt.array(vec![Value::String("if".into()), Value::Bool(true), call]);
    assert_eq!(evaluate(&mut rt, expression).unwrap(), Value::Number(9.0));
}

#[test]
fn quoted_runtime_arrays_retain_identity_and_cycles() {
    for head in ["$AST$", "`"] {
        let mut rt = runtime();
        let cycle = rt.array(vec![]);
        rt.set(&cycle, "0", cycle.clone()).unwrap();
        let expression = rt.array(vec![Value::String(head.into()), cycle.clone()]);
        assert_eq!(evaluate(&mut rt, expression).unwrap(), cycle);
    }
}

#[test]
fn native_syntax_reuses_static_special_form_semantics() {
    let cases = [
        json!(["let", [["x", ["+", 2, 3]]], ["+", "x", 4]]),
        json!(["let", {"x":["+",2,3]}, ["+","x",4]]),
        json!([
            "let*",
            ["[", ["[", "x", 2], ["[", "y", ["+", "x", 3]]],
            ["+", "x", "y"]
        ]),
        json!([".", 5, ["-", 2], ["*", 3]]),
        json!(["..", 5, ["-", 2]]),
        json!(["get_in",{"a":9},["q","a"]]),
        json!(["hash", ["=", "key", ["+", 1, 2]]]),
        json!(["get", ["list", ["=", "key", 3]], ["q", "key"]]),
        json!([["fn", "x", ["+", "x", 2]], 7]),
        json!([
            "begin",
            ["def", "obj", {}],
            ["assign", [".", "obj", "a"], 4],
            "obj"
        ]),
        json!(["<", 1, ["<", 2, 3]]),
        json!(["formatString", [], ["q", "a"], ["q", "b"]]),
        json!(["try", ["throw", ["q", "failure"]], "e", "e"]),
        json!(["begin", ["def", "f", ["fn", "x", ["+", "x", 2]]], ["f", 7]]),
    ];
    for ast in cases {
        let mut expected = runtime();
        let result = expected.eval_ast(&ast, &EvalOptions::default()).unwrap();
        let expected = expected.to_json(&result).unwrap();
        for builtin in [false, true] {
            let mut rt = runtime();
            let expression = rt.from_json(&ast);
            let actual = if builtin {
                let literal = rt.ast_literal(expression);
                rt.eval_ast(&json!(["eval_ast", literal]), &EvalOptions::default())
            } else {
                evaluate(&mut rt, expression)
            }
            .unwrap_or_else(|error| panic!("{ast}, builtin={builtin}: {error}"));
            assert_eq!(
                rt.to_json(&actual).unwrap(),
                expected,
                "{ast}, builtin={builtin}"
            );
        }
    }
}

#[test]
fn immediate_operands_are_snapshotted_but_descendants_are_read_when_evaluated() {
    for nested in [false, true] {
        let mut rt = runtime();
        let descendant = rt.array(vec![
            Value::String("+".into()),
            Value::Number(1.0),
            Value::Number(2.0),
        ]);
        let mutate = rt.array(vec![Value::String("mutate".into())]);
        let expression = rt.array(vec![
            Value::String("+".into()),
            mutate,
            if nested {
                descendant.clone()
            } else {
                Value::Number(2.0)
            },
        ]);
        let target = if nested {
            descendant
        } else {
            expression.clone()
        };
        rt.register_sync_host("mutate", move |rt, _| {
            rt.set(&target, "2", Value::Number(9.0))?;
            Ok(Value::Number(0.0))
        });
        assert_eq!(
            evaluate(&mut rt, expression).unwrap(),
            Value::Number(if nested { 10.0 } else { 2.0 })
        );
    }
}

#[test]
fn newly_expanded_host_syntax_survives_collection() {
    let mut rt = runtime();
    rt.register_special("inspect", |rt, args, env, options| {
        Box::pin(async move {
            let syntax = rt.ast_syntax(&args[0])?.into_owned();
            assert!(syntax.is_array());
            rt.collect_garbage(&[]);
            rt.eval_in(&syntax, env, &options).await
        })
    });
    let function = rt.eval("fn(x,x+2)").unwrap();
    let call = rt.array(vec![function, Value::Number(7.0)]);
    let expression = rt.array(vec![Value::String("inspect".into()), call]);
    assert_eq!(evaluate(&mut rt, expression).unwrap(), Value::Number(9.0));
    rt.collect_garbage(&[]);
    let baseline = rt.live_allocations();
    for _ in 0..20 {
        let expression = rt.from_json(&json!(["+", 1, 2]));
        assert_eq!(evaluate(&mut rt, expression).unwrap(), Value::Number(3.0));
        rt.collect_garbage(&[]);
        assert_eq!(rt.live_allocations(), baseline);
    }
}

#[test]
fn dropping_a_suspended_native_expression_releases_roots_and_controls() {
    let mut rt = runtime();
    rt.register_async("suspend", |_| futures::future::pending().boxed_local());
    let baseline = rt.live_allocations();
    let expression = rt.from_json(&json!(["begin", ["suspend"], 42]));
    let ast = rt.ast_expression(expression).unwrap();
    let options = EvalOptions::default();
    let mut future = Box::pin(rt.eval_async(&ast, &options));
    assert!(matches!(
        block_on(async { futures::poll!(&mut future) }),
        Poll::Pending
    ));
    drop(future);
    rt.collect_garbage(&[]);
    assert_eq!(rt.live_allocations(), baseline);
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn expired_deferred_handles_fail_explicitly() {
    let mut rt = runtime();
    let expression = rt.array(vec![Value::String("+".into()), Value::Number(1.0)]);
    let ast: Ast = rt.ast_expression(expression).unwrap();
    rt.collect_garbage(&[]);
    assert_eq!(
        rt.eval_ast(&ast, &EvalOptions::default()).unwrap_err().kind,
        "InvalidHandle"
    );
}

#[test]
fn native_closures_retain_live_bodies_and_allow_lexical_recursion() {
    let mut rt = runtime();
    let body = rt.from_json(&json!(["+", "x", 2]));
    let expression = rt.array(vec![
        Value::String("fn".into()),
        Value::String("x".into()),
        body.clone(),
    ]);
    let function = evaluate(&mut rt, expression).unwrap();
    rt.collect_garbage(std::slice::from_ref(&function));
    rt.set(&body, "2", Value::Number(3.0)).unwrap();
    let function = rt.ast_literal(function);
    assert_eq!(
        rt.eval_ast(&json!([function, 7]), &EvalOptions::default())
            .unwrap(),
        Value::Number(10.0)
    );
    let recursive = rt.from_json(&json!([
        "begin",
        [
            "def",
            "f",
            [
                "fn",
                "n",
                ["if", ["<", "n", 1], 0, ["+", 1, ["f", ["-", "n", 1]]]]
            ]
        ],
        ["f", 5]
    ]));
    assert_eq!(evaluate(&mut rt, recursive).unwrap(), Value::Number(5.0));
}

#[test]
fn deferred_stream_branches_survive_collection_and_see_later_mutation() {
    let mut rt = runtime();
    let source = rt.create_stream(Value::Bool(false));
    let selected = rt.from_json(&json!(["+", 1, 2]));
    let expression = rt.array(vec![
        Value::String("if".into()),
        source.clone(),
        selected.clone(),
        Value::Number(9.0),
    ]);
    let result = evaluate(&mut rt, expression).unwrap();
    assert_eq!(rt.stream_value(&result).unwrap(), Value::Number(9.0));
    rt.collect_garbage(std::slice::from_ref(&result));
    rt.set(&selected, "2", Value::Number(4.0)).unwrap();
    rt.stream_next(&source, Value::Bool(true)).unwrap();
    assert_eq!(rt.stream_value(&result).unwrap(), Value::Number(5.0));
    rt.stream_release(&result).unwrap();
    rt.collect_garbage(&[]);
    assert_eq!(rt.stream_value(&source).unwrap_err().kind, "InvalidHandle");
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn selected_native_expressions_share_limits_and_interrupts_with_the_caller() {
    for limits in [
        RuntimeLimits {
            max_work: 100,
            max_intermediate_bytes: 4 * 1024 * 1024,
            max_depth: 32,
        },
        RuntimeLimits {
            max_work: 100_000,
            max_intermediate_bytes: 4096,
            max_depth: 32,
        },
    ] {
        let mut rt = runtime();
        rt.set_controls(Some(RuntimeControls::new(limits))).unwrap();
        let mut items = vec![Value::String("list".into())];
        items.extend(vec![Value::Number(1.0); 1000]);
        let expression = rt.array(items);
        assert_eq!(
            evaluate(&mut rt, expression).unwrap_err().kind,
            "LimitError"
        );
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
    let mut rt = runtime();
    rt.set_controls(Some(
        RuntimeControls::new(RuntimeLimits::default())
            .with_interrupt_hook(std::num::NonZeroUsize::new(1).unwrap(), || {
                Err(lpe::Error::new("Cancelled", "native AST interrupt"))
            }),
    ))
    .unwrap();
    let expression = rt.from_json(&json!(["+", 1, 2]));
    let error = evaluate(&mut rt, expression).unwrap_err();
    assert_eq!(error.kind, "Cancelled");
    assert_eq!(error.message, "native AST interrupt");
    rt.set_controls(None).unwrap();
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}

#[test]
fn selected_cycles_cross_argument_tasks_but_shared_siblings_are_allowed() {
    let mut rt = runtime();
    let cycle = rt.array(vec![Value::String("identity".into())]);
    rt.set(&cycle, "1", cycle.clone()).unwrap();
    let error = evaluate(&mut rt, cycle).unwrap_err();
    assert_eq!(error.kind, "TypeError");
    assert_eq!(error.message, "Circular AST array");
    let shared = rt.from_json(&json!(["+", 1, 2]));
    let expression = rt.array(vec![Value::String("+".into()), shared.clone(), shared]);
    assert_eq!(evaluate(&mut rt, expression).unwrap(), Value::Number(6.0));
}

#[test]
fn raw_quotation_resolves_nested_references_on_immediate_and_general_paths() {
    for controlled in [false, true] {
        let mut rt = runtime();
        if !controlled {
            rt.set_controls(None).unwrap();
        }
        let child = rt.from_json(&json!(["+", 1, 2]));
        let marker = rt.ast_expression(child.clone()).unwrap();
        let actual = rt
            .eval_ast(&json!(["$AST$", [marker]]), &EvalOptions::default())
            .unwrap();
        assert_eq!(rt.get(&actual, "0"), child);
    }
}

#[test]
fn shallow_expansion_accounts_for_work_and_can_be_interrupted() {
    for interrupt in [false, true] {
        let mut rt = runtime();
        let limits = RuntimeLimits {
            max_work: if interrupt { 100_000 } else { 100 },
            max_intermediate_bytes: 4 * 1024 * 1024,
            max_depth: 32,
        };
        let mut controls = RuntimeControls::new(limits);
        if interrupt {
            let count = std::cell::Cell::new(0);
            controls =
                controls.with_interrupt_hook(std::num::NonZeroUsize::new(20).unwrap(), move || {
                    count.set(count.get() + 1);
                    if count.get() >= 5 {
                        Err(lpe::Error::new("Cancelled", "expansion interrupted"))
                    } else {
                        Ok(())
                    }
                });
        }
        rt.set_controls(Some(controls)).unwrap();
        let mut items = vec![Value::String("$AST$".into()), Value::Number(7.0)];
        items.extend(vec![Value::Number(1.0); 1000]);
        let expression = rt.array(items);
        let error = evaluate(&mut rt, expression).unwrap_err();
        assert_eq!(
            error.kind,
            if interrupt { "Cancelled" } else { "LimitError" }
        );
        if interrupt {
            assert_eq!(error.message, "expansion interrupted");
        }
        rt.set_controls(None).unwrap();
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
}

#[test]
fn skip_callbacks_remain_rooted_while_deferred_replacement_collects() {
    let mut rt = runtime();
    rt.register_sync_host("collect", |rt, _| {
        rt.collect_garbage(&[]);
        Ok(Value::Number(7.0))
    });
    rt.register_special("skipProbe", |rt, _, env, options| {
        Box::pin(async move {
            let expression = rt.from_json(&json!(["fn", "x", ["+", "x", 2]]));
            let callback = rt.eval_value_in(expression, env, &options).await?;
            let collect = rt.lookup(env, "collect", &options, true)?;
            let replacement = rt.array(vec![collect]);
            let ast = rt.ast_expression(replacement)?;
            Ok(rt.skip_form(callback, Some(ast)))
        })
    });
    assert_eq!(rt.eval("skipProbe()").unwrap(), Value::Number(9.0));
}

#[test]
fn native_binding_objects_do_not_impersonate_expression_or_literal_references() {
    for name in ["$lpeInternalLiteral", "$lpeInternalExpression"] {
        let mut rt = runtime();
        let bindings = rt.object(indexmap::IndexMap::from([(
            name.into(),
            Value::Number(7.0),
        )]));
        let expression = rt.array(vec![
            Value::String("let".into()),
            bindings,
            Value::String(name.into()),
        ]);
        assert_eq!(evaluate(&mut rt, expression).unwrap(), Value::Number(7.0));
    }
}

#[test]
fn host_expression_construction_does_not_use_a_finished_evaluation_budget() {
    let mut rt = Runtime::new();
    let options = EvalOptions {
        max_steps: 1,
        ..EvalOptions::default()
    };
    assert_eq!(
        rt.eval_ast(&json!(1), &options).unwrap(),
        Value::Number(1.0)
    );
    let ast = rt.ast_expression(Value::Number(2.0)).unwrap();
    assert_eq!(rt.eval_ast(&ast, &options).unwrap(), Value::Number(2.0));
}

#[test]
fn selected_cycle_ancestry_survives_a_deferred_promise_condition() {
    let mut rt = runtime();
    rt.create_stream(Value::Null);
    let condition = rt.promise(futures::future::ready(Ok(Value::Bool(true))));
    let expression = rt.array(vec![Value::String("if".into()), condition]);
    rt.set(&expression, "2", expression.clone()).unwrap();
    let error = evaluate(&mut rt, expression).unwrap_err();
    assert_eq!(error.kind, "TypeError");
    assert_eq!(error.message, "Circular AST array");
    assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
}
