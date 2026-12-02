use indexmap::IndexMap;
use lpe::{EvalOptions, Runtime, RuntimeControls, RuntimeLimits, Value};
use std::{cell::Cell, process::Command, rc::Rc};

fn controlled(bytes: usize) -> Runtime {
    let mut rt = Runtime::new();
    rt.set_controls(Some(RuntimeControls::new(RuntimeLimits {
        max_work: 1_000_000,
        max_intermediate_bytes: bytes,
        ..RuntimeLimits::default()
    })))
    .unwrap();
    rt
}

fn chain(rt: &mut Runtime, depth: usize, object: bool) -> Value {
    let mut value = Value::Number(1.0);
    for _ in 0..depth {
        value = if object {
            rt.object(IndexMap::from([("next".into(), value)]))
        } else {
            rt.array(vec![value])
        };
    }
    value
}

// Isolate stack-abort regressions from the rest of the test binary.
#[test]
#[ignore = "subprocess entry for nested_json_reaches_its_guard_without_stack_overflow"]
fn nested_json_child() {
    let depth: usize = std::env::var("LPE_JSON_TEST_DEPTH")
        .unwrap()
        .parse()
        .unwrap();
    let object = std::env::var("LPE_JSON_TEST_OBJECT").unwrap() == "true";
    let controls = std::env::var("LPE_JSON_TEST_CONTROLS").unwrap() == "true";
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let mut rt = if controls {
                controlled(16 * 1024 * 1024)
            } else {
                Runtime::new()
            };
            let value = chain(&mut rt, depth, object);
            rt.set_global("payload", value);
            let result = rt.eval("invoke(JSON,\"stringify\",payload)");
            if depth >= 256 {
                let error = result.unwrap_err();
                assert_eq!(error.kind, "RangeError");
                assert_eq!(error.message, "JSON nesting limit exceeded");
            } else {
                let expected = if object {
                    format!("{}1{}", "{\"next\":".repeat(depth), "}".repeat(depth))
                } else {
                    format!("{}1{}", "[".repeat(depth), "]".repeat(depth))
                };
                assert_eq!(result.unwrap(), Value::String(expected));
            }
            assert_eq!(rt.eval("6*7").unwrap(), Value::Number(42.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn nested_json_reaches_its_guard_without_stack_overflow() {
    for controls in [false, true] {
        for object in [false, true] {
            for depth in [32, 130, 255, 256, 257] {
                let result = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "nested_json_child", "--ignored", "--nocapture"])
                    .env("LPE_JSON_TEST_DEPTH", depth.to_string())
                    .env("LPE_JSON_TEST_OBJECT", object.to_string())
                    .env("LPE_JSON_TEST_CONTROLS", controls.to_string())
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "depth={depth}, object={object}, controls={controls}: {}\n{}",
                    String::from_utf8_lossy(&result.stdout),
                    String::from_utf8_lossy(&result.stderr)
                );
            }
        }
    }
}

fn object_with_late_key(rt: &mut Runtime, key: &str, calls: &Rc<Cell<usize>>) -> Value {
    let count = calls.clone();
    rt.register("mark", move |_| {
        count.set(count.get() + 1);
        Ok(Value::Number(9.0))
    });
    let callback = rt.eval("fn(k,mark())").unwrap();
    let child = rt.object(IndexMap::from([("toJSON".into(), callback)]));
    rt.object(IndexMap::from([
        ("first".into(), child),
        (key.into(), Value::Number(1.0)),
    ]))
}

#[test]
fn key_snapshot_is_charged_before_child_callbacks_and_skipped_after_root_replacement() {
    let key = "k".repeat(8192);
    for replacement in [false, true] {
        let mut rt = controlled(4096);
        let calls = Rc::new(Cell::new(0));
        let value = object_with_late_key(&mut rt, &key, &calls);
        if replacement {
            let callback = rt.eval("fn(k,7)").unwrap();
            rt.set(&value, "toJSON", callback).unwrap();
        }
        rt.set_global("payload", value);
        let result = rt.eval("invoke(JSON,\"stringify\",payload)");
        if replacement {
            assert_eq!(result.unwrap(), Value::String("7".into()));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
        }
        assert_eq!(
            calls.get(),
            0,
            "object keys must be checked before visiting children"
        );
        assert_eq!(rt.eval("42").unwrap(), Value::Number(42.0));
    }
    let mut rt = controlled(1_000_000);
    let calls = Rc::new(Cell::new(0));
    let value = object_with_late_key(&mut rt, &key, &calls);
    rt.set_global("payload", value);
    assert_eq!(
        rt.eval("invoke(JSON,\"stringify\",payload)").unwrap(),
        Value::String(format!("{{\"first\":9,\"{key}\":1}}"))
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn key_escaping_is_reserved_before_allocating_quoted_text() {
    for bytes in [4096, 1_000_000] {
        let mut rt = controlled(bytes);
        let key = "k".repeat(1024);
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        rt.register("mark", move |_| {
            count.set(count.get() + 1);
            Ok(Value::Number(9.0))
        });
        let callback = rt.eval("fn(k,mark())").unwrap();
        let child = rt.object(IndexMap::from([("toJSON".into(), callback)]));
        let value = rt.object(IndexMap::from([(key.clone(), child)]));
        rt.set_global("payload", value);
        let result = rt.eval("invoke(JSON,\"stringify\",payload)");
        if bytes == 4096 {
            let error = result.unwrap_err();
            assert_eq!(error.kind, "LimitError");
            assert_eq!(error.message, "Intermediate allocation budget exceeded");
            assert_eq!(calls.get(), 0);
        } else {
            assert_eq!(result.unwrap(), Value::String(format!("{{\"{key}\":9}}")));
            assert_eq!(calls.get(), 1);
        }
        assert_eq!(
            rt.eval_ast(&serde_json::json!(42), &EvalOptions::default())
                .unwrap(),
            Value::Number(42.0)
        );
    }
}
