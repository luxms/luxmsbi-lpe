use super::*;

pub(super) struct Compiled {
    engine: crate::regexp::RegExp,
    pub(super) display: String,
    source_end: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;

    #[test]
    fn compiled_identity_is_reused_and_released_by_gc() {
        let mut rt = Runtime::new();
        let value = rt.regexp("a", "g").unwrap();
        let Value::RegExp(id) = value else {
            panic!("typed RegExp")
        };
        let compiled = rt.regexps.borrow(id).unwrap().compiled.clone();
        let weak = Rc::downgrade(&compiled);
        let env = rt.global_env();
        for _ in 0..4 {
            rt.set(&value, "lastIndex", Value::Number(0.0)).unwrap();
            assert_eq!(
                block_on(rt.call_method(
                    value.clone(),
                    "test",
                    vec![Value::String("a".into())],
                    env,
                    &EvalOptions::default()
                ))
                .unwrap(),
                Value::Bool(true)
            );
            assert!(Rc::ptr_eq(
                &compiled,
                &rt.regexps.borrow(id).unwrap().compiled
            ));
        }
        drop(compiled);
        rt.collect_garbage(std::slice::from_ref(&value));
        assert!(weak.upgrade().is_some());
        rt.collect_garbage(&[]);
        assert!(weak.upgrade().is_none());
    }
}

#[derive(Clone)]
pub(super) struct RegExpValue {
    pub(super) compiled: Rc<Compiled>,
    pub(super) last_index: Value,
    pub(super) properties: IndexMap<String, Value>,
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
    /// Construct a typed native RegExp without installing a global constructor.
    /// Compilation and matching share active evaluation controls. Handles have
    /// identity and must be rooted across explicit garbage collection.
    pub fn regexp(&mut self, pattern: &str, flags: &str) -> Result<Value> {
        self.control_checkpoint()?;
        let engine = crate::regexp::RegExp::new(self, pattern, flags)?;
        self.charge_items::<RegExpValue>(1)?;
        self.charge_items::<Compiled>(1)?;
        self.charge_size(
            pattern
                .len()
                .checked_mul(6)
                .and_then(|n| n.checked_add(flags.len() + 6)),
        )?;
        let mut display = String::with_capacity(pattern.len() + flags.len() + 6);
        display.push('/');
        if pattern.is_empty() {
            display.push_str("(?:)");
        } else {
            let mut escaped = false;
            for ch in pattern.chars() {
                self.control_checkpoint()?;
                if escaped && matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                    display.pop();
                }
                match ch {
                    '/' if !escaped => display.push_str("\\/"),
                    '\n' => display.push_str("\\n"),
                    '\r' => display.push_str("\\r"),
                    '\u{2028}' => display.push_str("\\u2028"),
                    '\u{2029}' => display.push_str("\\u2029"),
                    _ => display.push(ch),
                }
                escaped = ch == '\\' && !escaped;
            }
        }
        let source_end = display.len();
        display.push('/');
        for flag in "dgimsuvy".chars() {
            if flags.contains(flag) {
                display.push(flag);
            }
        }
        let value = Value::RegExp(self.regexps.insert(RegExpValue {
            compiled: Rc::new(Compiled {
                engine,
                display,
                source_end,
            }),
            last_index: Value::Number(0.0),
            properties: IndexMap::new(),
        }));
        self.retain_task_value(&value);
        Ok(value)
    }

    pub(super) fn set_regexp_property(
        &mut self,
        id: usize,
        key: &str,
        new: Value,
    ) -> Result<Value> {
        self.control_checkpoint()?;
        self.charge_value(&new)?;
        self.charge_intermediate(key.len())?;
        self.charge_items::<(String, Value)>(usize::from(key != "lastIndex"))?;
        let mut value = self
            .regexps
            .get_mut(id)
            .ok_or_else(|| Error::new("InvalidHandle", "Expired RegExp"))?;
        if key == "lastIndex" {
            value.last_index = new.clone();
        } else {
            value.properties.insert(key.into(), new.clone());
        }
        Ok(new)
    }

    fn regexp_display_field(&self, receiver: &Value, name: &str) -> Result<Value> {
        let Value::RegExp(id) = receiver else {
            unreachable!("RegExp receiver")
        };
        let value = self
            .regexps
            .borrow(*id)
            .ok_or_else(|| Error::new("InvalidHandle", "Expired RegExp"))?;
        if let Some(value) = value.properties.get(name) {
            self.charge_value(value)?;
            return Ok(value.clone());
        }
        let compiled = &value.compiled;
        if name == "source" {
            let source = &compiled.display[1..compiled.source_end];
            self.charge_intermediate(source.len())?;
            return Ok(Value::String(source.into()));
        }
        self.charge_intermediate(8)?;
        let mut flags = String::with_capacity(8);
        for (property, flag) in [
            ("hasIndices", 'd'),
            ("global", 'g'),
            ("ignoreCase", 'i'),
            ("multiline", 'm'),
            ("dotAll", 's'),
            ("unicode", 'u'),
            ("unicodeSets", 'v'),
            ("sticky", 'y'),
        ] {
            self.control_checkpoint()?;
            let enabled = value
                .properties
                .get(property)
                .map(Value::truthy)
                .unwrap_or_else(|| compiled.display[compiled.source_end + 1..].contains(flag));
            if enabled {
                flags.push(flag);
            }
        }
        Ok(Value::String(flags))
    }

    pub(super) fn regexp_to_string<'a>(
        &'a mut self,
        receiver: Value,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let roots = self.call_roots(&receiver, &[], env);
            let source = self.regexp_display_field(&receiver, "source")?;
            let source = self.coerce_string_in(source, env, options).await?;
            roots.retain_task_value(&source);
            // Source conversion can mutate flags; read them only afterwards.
            let flags = self.regexp_display_field(&receiver, "flags")?;
            let flags = self.coerce_string_in(flags, env, options).await?;
            let mut output = Vec::new();
            self.append_units(&mut output, &[47])?;
            self.append_units(&mut output, &self.checked_to_utf16(&source)?)?;
            self.append_units(&mut output, &[47])?;
            self.append_units(&mut output, &self.checked_to_utf16(&flags)?)?;
            self.checked_string_from_utf16(output)
        })
    }

    async fn regexp_length(
        &mut self,
        mut value: Value,
        env: EnvId,
        options: &EvalOptions,
    ) -> Result<f64> {
        let roots = self.call_roots(&Value::Undefined, std::slice::from_ref(&value), env);
        if !primitive(&value) {
            let mut converted = None;
            for name in ["valueOf", "toString"] {
                self.tick()?;
                let result = if self.has_own(&value, name) {
                    let Some(method) = self.string_hook(&value, name)? else {
                        continue;
                    };
                    self.call_host_callback(method, Vec::new(), env, options)
                        .await?
                } else if name == "valueOf" {
                    if let Value::Date(ms) = value {
                        Value::Number(ms as f64)
                    } else {
                        continue;
                    }
                } else if matches!(value, Value::Array(_)) {
                    // No own toString: reuse the bounded default join, including live join hooks.
                    self.coerce_string_in(value.clone(), env, options).await?
                } else if matches!(value, Value::RegExp(_)) {
                    self.regexp_to_string(value.clone(), env, options).await?
                } else {
                    Value::String(self.to_string(&value))
                };
                roots.retain_task_value(&result);
                if primitive(&result) {
                    converted = Some(result);
                    break;
                }
            }
            value = converted.ok_or_else(|| {
                Error::new("TypeError", "Cannot convert object to primitive value")
            })?;
        }
        let number = match &value {
            Value::Utf16(units) => {
                self.charge_size(units.len().checked_mul(3))?;
                number::from_string(&String::from_utf16_lossy(units))
            }
            _ => self.to_number(&value),
        };
        Ok(if number.is_nan() || number <= 0.0 {
            0.0
        } else {
            number.floor().min(9_007_199_254_740_991.0)
        })
    }

    async fn regexp_exec(
        &mut self,
        receiver: &Value,
        text: &Value,
        env: EnvId,
        options: &EvalOptions,
    ) -> Result<Value> {
        let Value::RegExp(id) = receiver else {
            unreachable!("RegExp receiver")
        };
        // Copy only the compiled handle and lastIndex, never unrelated properties.
        let (compiled, last_index) = {
            let value = self
                .regexps
                .borrow(*id)
                .ok_or_else(|| Error::new("InvalidHandle", "Expired RegExp"))?;
            self.charge_value(&value.last_index)?;
            (value.compiled.clone(), value.last_index.clone())
        };
        // Even non-global expressions perform ToLength(lastIndex), then ignore it.
        let last_index = self.regexp_length(last_index, env, options).await?;
        let units = self.checked_to_utf16(text)?;
        let stateful = compiled.engine.global || compiled.engine.sticky;
        let offset = if stateful { last_index } else { 0.0 };
        let found = if offset > units.len() as f64 {
            None
        } else {
            compiled
                .engine
                .find_controlled(self, &units, offset as usize)?
        };
        if stateful {
            let last_index = found.as_ref().map_or(0, regress::Match::end);
            self.set(receiver, "lastIndex", Value::Number(last_index as f64))?;
        }
        match found {
            None => Ok(Value::Null),
            Some(found) => {
                crate::builtins::regexp_match_value(self, &units, &found, compiled.engine.indices)
            }
        }
    }

    pub(super) fn call_regexp_method<'a>(
        &'a mut self,
        receiver: Value,
        name: &'a str,
        args: Vec<Value>,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let _depth = self.enter_call(options)?;
            crate::security::key(name)?;
            let roots = self.call_roots(&receiver, &args, env);
            if self.has_own(&receiver, name) {
                let Some(method) = self.string_hook(&receiver, name)? else {
                    return Err(Error::new("TypeError", "LPE callable must be a function"));
                };
                return self.call_with_options(method, args, env, options).await;
            }
            match name {
                "toString" => self.regexp_to_string(receiver, env, options).await,
                "valueOf" => Ok(receiver),
                "test" | "exec" => {
                    if let Some(value) = args.first() {
                        self.charge_value(value)?;
                    }
                    let text = self
                        .coerce_string_in(
                            args.first().cloned().unwrap_or(Value::Undefined),
                            env,
                            options,
                        )
                        .await?;
                    roots.retain_task_value(&text);
                    let custom_exec = if name == "test" {
                        self.string_hook(&receiver, "exec")?
                    } else {
                        None
                    };
                    let result = if let Some(method) = custom_exec {
                        self.call_host_callback(method, vec![text], env, options)
                            .await?
                    } else {
                        self.regexp_exec(&receiver, &text, env, options).await?
                    };
                    if name == "exec" {
                        return Ok(result);
                    }
                    if matches!(result, Value::Null) {
                        return Ok(Value::Bool(false));
                    }
                    if primitive(&result) {
                        return Err(Error::new(
                            "TypeError",
                            "RegExp exec method returned something other than an Object or null",
                        ));
                    }
                    Ok(Value::Bool(true))
                }
                "source" | "flags" | "global" | "ignoreCase" | "multiline" | "dotAll"
                | "unicode" | "unicodeSets" | "sticky" | "hasIndices" => Err(
                    crate::security::error("Inherited data and accessors are forbidden"),
                ),
                _ => Err(Error::new("TypeError", "LPE callable must be a function")),
            }
        })
    }
}
