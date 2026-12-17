use super::*;

struct JoinFrame {
    value: Value,
    length: usize,
    next: usize,
    _roots: RootGuard,
    _depth: DepthGuard,
    _join: JoinGuard,
}

struct JoinGuard {
    active: Rc<RefCell<HashSet<usize>>>,
    id: usize,
}

impl Drop for JoinGuard {
    fn drop(&mut self) {
        self.active.borrow_mut().remove(&self.id);
    }
}

fn primitive(value: &Value) -> bool {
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
    /// Borrow-check an application object's own property and copy it only when
    /// callable. Missing and noncallable properties both return None; use
    /// has_own to distinguish a shadow from an inherited-method fallback.
    /// Does not invoke hooks, expose prototypes, or start a control scope.
    pub fn own_callable(&self, value: &Value, key: &str) -> Result<Option<Value>> {
        self.control_checkpoint()?;
        crate::security::key(key)?;
        self.string_hook(value, key)
    }

    // Non-callable own properties shadow the inherited methods without needing
    // an owned copy of an otherwise unused payload.
    pub(super) fn string_hook(&self, value: &Value, key: &str) -> Result<Option<Value>> {
        let callable = |value: &Value| {
            if value.is_callable() {
                self.charge_value(value)?;
                if let Value::Builtin(name) | Value::Special(name) = value {
                    self.charge_intermediate(name.len())?;
                }
                Ok(Some(value.clone()))
            } else {
                Ok(None)
            }
        };
        match value {
            Value::RegExp(id) => self
                .regexps
                .borrow(*id)
                .and_then(|value| {
                    if key == "lastIndex" {
                        Some(callable(&value.last_index))
                    } else {
                        value.properties.get(key).map(callable)
                    }
                })
                .unwrap_or(Ok(None)),
            Value::Object(id) => self
                .objects
                .borrow(*id)
                .and_then(|fields| fields.get(key).map(callable))
                .unwrap_or(Ok(None)),
            Value::Array(id) => {
                if let Some(index) = array_index(key) {
                    self.arrays
                        .borrow(*id)
                        .and_then(|values| values.get(index).map(callable))
                        .unwrap_or(Ok(None))
                } else {
                    self.array_properties
                        .borrow()
                        .get(id)
                        .and_then(|fields| fields.get(key).map(callable))
                        .unwrap_or(Ok(None))
                }
            }
            _ => Ok(None),
        }
    }

    /// Ordinary String conversion of application values, including live
    /// toString/valueOf hooks and array join. Returns String or Utf16 and shares
    /// the caller's evaluation controls; it does not start or reset a budget.
    pub fn coerce_string_in<'a>(
        &'a mut self,
        value: Value,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        self.coerce_string_impl(value, false, env, options)
    }

    /// Join an Array with ",", bypassing its own toString/valueOf/join hooks.
    /// Elements use ordinary String conversion; nullish elements become empty.
    /// Shares active joins, roots, and caller controls without starting a budget.
    /// Returns String or Utf16, or TypeError if the receiver is not an Array.
    pub fn coerce_default_array_join_in<'a>(
        &'a mut self,
        value: Value,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        if !matches!(value, Value::Array(_)) {
            return Box::pin(async {
                Err(Error::new(
                    "TypeError",
                    "Default array join requires an array",
                ))
            });
        }
        self.coerce_string_impl(value, true, env, options)
    }

    fn coerce_string_impl<'a>(
        &'a mut self,
        value: Value,
        mut default_array_join: bool,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let _depth = self.enter_call(options)?;
            self.validate_value(&value)?;
            let mut frames: Vec<JoinFrame> = Vec::new();
            let mut next = Some(value);
            let mut output = Vec::new();
            loop {
                if let Some(mut value) = next.take() {
                    self.tick()?;
                    let roots =
                        if matches!(value, Value::Object(_) | Value::Array(_) | Value::RegExp(_)) {
                            self.charge_items::<TaskRoots>(1)?;
                            self.charge_items::<Weak<RefCell<TaskRoots>>>(1)?;
                            let roots = self.roots(&Ast::Null, env);
                            roots.retain_task_value(&value);
                            Some(roots)
                        } else {
                            None
                        };
                    let mut join = std::mem::take(&mut default_array_join);
                    if !join
                        && matches!(value, Value::Object(_) | Value::Array(_) | Value::RegExp(_))
                    {
                        let mut converted = None;
                        for method in ["toString", "valueOf"] {
                            self.tick()?;
                            // Read each method only after the previous callback.
                            let result = if self.has_own(&value, method) {
                                let Some(hook) = self.string_hook(&value, method)? else {
                                    continue;
                                };
                                self.call_json_callback(hook, Vec::new(), env, options)
                                    .await?
                            } else if method == "valueOf" {
                                continue;
                            } else if matches!(value, Value::Array(_)) {
                                if self.has_own(&value, "join") {
                                    if let Some(hook) = self.string_hook(&value, "join")? {
                                        self.call_json_callback(hook, Vec::new(), env, options)
                                            .await?
                                    } else {
                                        Value::String("[object Array]".into())
                                    }
                                } else {
                                    join = true;
                                    break;
                                }
                            } else if matches!(value, Value::RegExp(_)) {
                                self.regexp_to_string(value.clone(), env, options).await?
                            } else {
                                Value::String("[object Object]".into())
                            };
                            if primitive(&result) {
                                converted = Some(result);
                                break;
                            }
                        }
                        if !join {
                            value = converted.ok_or_else(|| {
                                Error::new("TypeError", "Cannot convert object to primitive value")
                            })?;
                        }
                    }
                    if join {
                        // Only default join suppresses an active array cycle;
                        // custom hooks still run on repeated references.
                        let Value::Array(id) = value else {
                            unreachable!("default join requires an array");
                        };
                        if !self.string_joins.borrow().contains(&id) {
                            let depth = self.enter_call(options)?;
                            let length = self.borrow_array(&value)?.len();
                            self.charge_items::<JoinFrame>(1)?;
                            self.charge_items::<usize>(1)?;
                            self.string_joins.borrow_mut().insert(id);
                            let join = JoinGuard {
                                active: self.string_joins.clone(),
                                id,
                            };
                            frames.reserve_exact(1);
                            frames.push(JoinFrame {
                                value,
                                length,
                                next: 0,
                                _roots: roots.expect("array conversion is rooted"),
                                _depth: depth,
                                _join: join,
                            });
                        }
                    } else {
                        self.append_units(&mut output, &self.checked_to_utf16(&value)?)?;
                    }
                }
                let Some(frame) = frames.last_mut() else {
                    return self.checked_string_from_utf16(output);
                };
                self.tick()?;
                if frame.next == frame.length {
                    frames.pop();
                } else {
                    if frame.next != 0 {
                        self.append_units(&mut output, &[44])?;
                    }
                    // Reserve the copied element before get_index clones it.
                    // Length is snapshotted, but elements remain live reads.
                    if let Some(value) = self.borrow_array(&frame.value)?.get(frame.next) {
                        self.charge_value(value)?;
                    }
                    let value = self.get_index(&frame.value, frame.next);
                    frame.next += 1;
                    if !value.is_nullish() {
                        next = Some(value);
                    }
                }
            }
        })
    }
}
