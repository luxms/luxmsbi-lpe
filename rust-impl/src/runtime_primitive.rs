use super::*;

/// Hint for ordinary primitive conversion. Default differs from Number for Date.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimitiveHint {
    Default,
    Number,
    String,
}

pub(super) fn is_primitive(value: &Value) -> bool {
    matches!(
        value,
        Value::Undefined
            | Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Utf16(_)
    )
}

impl Runtime {
    /// Convert using live ordinary valueOf/toString methods, without awaiting
    /// returned Promises or installing prototype/Symbol reflection. Does not
    /// stringify the resulting primitive or start a new control scope.
    pub fn coerce_primitive_in<'a>(
        &'a mut self,
        value: Value,
        hint: PrimitiveHint,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let _depth = self.enter_call(options)?;
            self.validate_value(&value)?;
            self.tick()?;
            if is_primitive(&value) {
                return Ok(value);
            }
            self.charge_items::<TaskRoots>(1)?;
            self.charge_items::<Weak<RefCell<TaskRoots>>>(1)?;
            let roots = self.call_roots(&Value::Undefined, std::slice::from_ref(&value), env);
            let string_first = hint == PrimitiveHint::String
                || (hint == PrimitiveHint::Default && matches!(value, Value::Date(_)));
            let methods = if string_first {
                ["toString", "valueOf"]
            } else {
                ["valueOf", "toString"]
            };
            for method in methods {
                self.tick()?;
                let result = if self.has_own(&value, method) {
                    let Some(hook) = self.string_hook(&value, method)? else {
                        continue;
                    };
                    self.call_host_callback(hook, Vec::new(), env, options)
                        .await?
                } else if method == "valueOf" {
                    if let Value::Date(ms) = value {
                        Value::Number(ms as f64)
                    } else {
                        continue;
                    }
                } else if matches!(value, Value::Array(_)) {
                    // Invoke Array.prototype.toString once. In particular a
                    // nonprimitive join result must NOT restart ToPrimitive.
                    if self.has_own(&value, "join") {
                        if let Some(hook) = self.string_hook(&value, "join")? {
                            self.call_host_callback(hook, Vec::new(), env, options)
                                .await?
                        } else {
                            self.charge_intermediate(14)?;
                            Value::String("[object Array]".into())
                        }
                    } else {
                        self.coerce_default_array_join_in(value.clone(), env, options)
                            .await?
                    }
                } else if matches!(value, Value::RegExp(_)) {
                    self.regexp_to_string(value.clone(), env, options).await?
                } else {
                    let units = self.checked_to_utf16(&value)?;
                    self.checked_string_from_utf16(units)?
                };
                self.charge_items::<Value>(1)?;
                roots.retain_task_value(&result);
                if is_primitive(&result) {
                    return Ok(result);
                }
            }
            Err(Error::new(
                "TypeError",
                "Cannot convert object to primitive value",
            ))
        })
    }
}
