use lpe::{
    parse, Error, EvalOptions, PrimitiveHint, Runtime, RuntimeControls, RuntimeLimits, Value,
};

fn main() -> lpe::Result<()> {
    let mut runtime = Runtime::new();
    runtime.set_global("input", Value::Number(41.0));
    runtime.register("increment", |args| match args.first() {
        Some(Value::Number(number)) => Ok(Value::Number(number + 1.0)),
        _ => Err(Error::new("TypeError", "increment expects a number")),
    });
    let ast = parse("mul(increment(input), 2)")?;
    let result = runtime.eval_ast(&ast, &EvalOptions::default())?;
    assert_eq!(result, Value::Number(84.0));
    println!("{}", runtime.to_json(&result)?);

    runtime.register_async("later", |args| {
        Box::pin(async move { Ok(args.first().cloned().unwrap_or(Value::Undefined)) })
    });
    let ast = parse("later(42)")?;
    let result = futures::executor::block_on(runtime.eval_async(&ast, &EvalOptions::default()))?;
    assert_eq!(result, Value::Number(42.0));

    let input = runtime.create_stream(Value::Number(21.0));
    runtime.set_global("liveInput", input.clone());
    let derived = runtime.eval("liveInput * 2")?;
    assert_eq!(runtime.stream_value(&derived)?, Value::Number(42.0));
    runtime.stream_next(&input, Value::Number(30.0))?;
    assert_eq!(runtime.stream_value(&derived)?, Value::Number(60.0));

    // Stream payloads preserve Promises; only the host explicitly awaits them.
    let mixed = runtime.eval("later(liveInput)")?;
    let payload = runtime.stream_value(&mixed)?;
    assert!(matches!(payload, Value::Promise(_)));
    assert_eq!(
        futures::executor::block_on(runtime.resolve_value(payload))?,
        Value::Number(30.0)
    );
    runtime.stream_release(&mixed)?;
    runtime.stream_release(&derived)?;
    assert_eq!(runtime.stream_stats(&input)?.references, 1);
    runtime.stream_release(&input)?;

    // Hosts supply typed regex values without exposing a global constructor.
    let pattern = runtime.regexp("(?<letter>a)", "dg")?;
    runtime.set_global("pattern", pattern.clone());
    assert_eq!(
        runtime.eval("invoke(pattern, \"test\", \"ba\")")?,
        Value::Bool(true)
    );
    assert_eq!(runtime.get(&pattern, "lastIndex"), Value::Number(2.0));
    let matched = runtime.eval("invoke(pattern, \"exec\", \"aba\")")?;
    assert_eq!(runtime.get(&matched, "index"), Value::Number(2.0));
    assert_eq!(runtime.get(&matched, "0"), Value::String("a".into()));
    let groups = runtime.get(&matched, "groups");
    assert_eq!(runtime.get(&groups, "letter"), Value::String("a".into()));
    let indices = runtime.get(&matched, "indices");
    assert_eq!(
        runtime.to_json(&runtime.get(&indices, "0"))?,
        serde_json::json!([2.0, 3.0])
    );
    runtime.set(&pattern, "extra", Value::Number(7.0))?;
    assert_eq!(
        runtime.eval("str(pattern)")?,
        Value::String("{\"extra\":7}".into())
    );
    runtime.set(&pattern, "lastIndex", Value::Number(0.0))?;
    let callback = runtime.eval("fn(value, invoke(value, \"test\", \"a\"))")?;
    let environment = runtime.global_env();
    assert_eq!(
        futures::executor::block_on(runtime.call_host_callback(
            callback,
            vec![pattern],
            environment,
            &EvalOptions::default()
        ))?,
        Value::Bool(true)
    );

    let matched = runtime.eval("invoke(\"aba\", \"match\", pattern)")?;
    assert_eq!(runtime.to_json(&matched)?, serde_json::json!(["a", "a"]));
    assert_eq!(
        runtime.eval("invoke(\"aba\", \"replaceAll\", pattern, \"$<letter>!\")")?,
        Value::String("a!ba!".into())
    );
    assert_eq!(
        runtime.eval("invoke(\"aba\", \"replace\", pattern, fn(match, \"X\"))")?,
        Value::String("XbX".into())
    );
    let array = runtime.array(Vec::new());
    let join = runtime.eval("fn(unused, 7)")?;
    runtime.set(&array, "join", join)?;
    assert!(runtime.own_callable(&array, "join")?.is_some());
    assert_eq!(
        futures::executor::block_on(runtime.coerce_primitive_in(
            array,
            PrimitiveHint::Default,
            environment,
            &EvalOptions::default()
        ))?,
        Value::Number(7.0)
    );

    runtime.set_controls(Some(RuntimeControls::new(RuntimeLimits::default())))?;
    runtime.register_sync_host("readIndex", |runtime, values| {
        runtime.get_checked(&values[0], "0")
    });
    assert_eq!(runtime.eval("readIndex([42])")?, Value::Number(42.0));
    runtime.set_controls(None)?;

    // Values kept by the host must be passed as roots at collection boundaries.
    runtime.collect_garbage(&[result]);
    Ok(())
}
