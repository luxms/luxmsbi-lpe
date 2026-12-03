use super::*;

pub(super) fn method_name(value: &Value) -> Option<&'static str> {
    ["match", "replace", "replaceAll"]
        .into_iter()
        .find(|name| match value {
            Value::String(value) => value.as_str() == *name,
            Value::Utf16(value) => value.iter().copied().eq(name.encode_utf16()),
            _ => false,
        })
}

struct ReplacementMatch {
    matched: Vec<u16>,
    position: usize,
    captures: Vec<Value>,
    groups: Value,
}

impl Runtime {
    // Selected-property reads must not clone unused exec-result metadata, or
    // copy a selected string before its allocation has been charged.
    fn regexp_result_field(&self, value: &Value, key: &str) -> Result<Value> {
        self.tick()?;
        let copy = |value: Option<&Value>| -> Result<Value> {
            match value {
                Some(value) => {
                    self.charge_value(value)?;
                    Ok(value.clone())
                }
                None => Ok(Value::Undefined),
            }
        };
        match value {
            Value::Object(_) => copy(self.borrow_object(value)?.get(key)),
            Value::RegExp(id) => {
                let regex = self
                    .regexps
                    .borrow(*id)
                    .ok_or_else(|| Error::new("InvalidHandle", "Expired RegExp"))?;
                copy(if key == "lastIndex" {
                    Some(&regex.last_index)
                } else {
                    regex.properties.get(key)
                })
            }
            Value::Array(id) => {
                let values = self.borrow_array(value)?;
                if key == "length" {
                    Ok(Value::Number(values.len() as f64))
                } else if let Some(index) = array_index(key) {
                    copy(values.get(index))
                } else {
                    copy(
                        self.array_properties
                            .borrow()
                            .get(id)
                            .and_then(|p| p.get(key)),
                    )
                }
            }
            Value::String(text) => {
                let index = array_index(key);
                if key != "length" && index.is_none() {
                    return Ok(Value::Undefined);
                }
                let mut length = 0;
                for unit in text.encode_utf16() {
                    self.control_checkpoint()?;
                    if index == Some(length) {
                        return self.copy_units_value(&[unit]);
                    }
                    length += 1;
                }
                Ok(if key == "length" {
                    Value::Number(length as f64)
                } else {
                    Value::Undefined
                })
            }
            Value::Utf16(units) => {
                if key == "length" {
                    Ok(Value::Number(units.len() as f64))
                } else if let Some(unit) = array_index(key).and_then(|index| units.get(index)) {
                    self.copy_units_value(std::slice::from_ref(unit))
                } else {
                    Ok(Value::Undefined)
                }
            }
            _ => {
                if let Value::Builtin(name) | Value::Special(name) = value {
                    self.charge_size(name.len().checked_add(256))?;
                }
                Ok(self.get(value, key))
            }
        }
    }

    async fn regexp_string_flags(
        &mut self,
        regex: &Value,
        require_global: bool,
        env: EnvId,
        options: &EvalOptions,
    ) -> Result<(bool, bool)> {
        let flags = self.regexp_display_field(regex, "flags")?;
        if require_global && flags.is_nullish() {
            return Err(Error::new(
                "TypeError",
                "String.prototype.replaceAll called on null or undefined",
            ));
        }
        let flags = self.coerce_string_in(flags, env, options).await?;
        let flags = self.checked_to_utf16(&flags)?;
        let global = flags.contains(&u16::from(b'g'));
        if require_global && !global {
            return Err(Error::new(
                "TypeError",
                "String.prototype.replaceAll called with a non-global RegExp argument",
            ));
        }
        Ok((
            global,
            flags.contains(&u16::from(b'u')) || flags.contains(&u16::from(b'v')),
        ))
    }

    async fn regexp_advance_empty(
        &mut self,
        regex: &Value,
        units: &[u16],
        unicode: bool,
        env: EnvId,
        options: &EvalOptions,
    ) -> Result<()> {
        let index = self.regexp_result_field(regex, "lastIndex")?;
        let index = self.regexp_length(index, env, options).await?;
        let pair = unicode && index < units.len().saturating_sub(1) as f64 && {
            let index = index as usize;
            (0xd800..=0xdbff).contains(&units[index])
                && (0xdc00..=0xdfff).contains(&units[index + 1])
        };
        self.set(
            regex,
            "lastIndex",
            Value::Number(index + if pair { 2.0 } else { 1.0 }),
        )?;
        Ok(())
    }

    pub(super) fn regexp_string_builtin<'a>(
        &'a mut self,
        name: &'a str,
        args: Vec<Value>,
        env: EnvId,
        options: &'a EvalOptions,
    ) -> LocalBoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let _depth = self.enter_call(options)?;
            let roots = self.call_roots(&Value::Undefined, &args, env);
            let mut args = args.into_iter();
            let receiver = args.next().unwrap_or(Value::Undefined);
            let regex = args.next().expect("typed RegExp dispatch");
            let replacement = args.next().unwrap_or(Value::Undefined);
            if receiver.is_nullish() {
                return Err(Error::new(
                    "TypeError",
                    format!("String.prototype.{name} called on null or undefined"),
                ));
            }
            // String.replaceAll checks flags before @@replace converts the
            // receiver/replacement, and @@replace reads flags again afterwards.
            if name == "replaceAll" {
                self.regexp_string_flags(&regex, true, env, options).await?;
            }
            let text = self.coerce_string_in(receiver, env, options).await?;
            let units = self.checked_to_utf16(&text)?;
            let functional = replacement.is_callable();
            let template = if name != "match" && !functional {
                self.charge_value(&replacement)?;
                let value = self
                    .coerce_string_in(replacement.clone(), env, options)
                    .await?;
                Some(self.checked_to_utf16(&value)?)
            } else {
                None
            };
            let (global, unicode) = self
                .regexp_string_flags(&regex, false, env, options)
                .await?;
            if global {
                self.set(&regex, "lastIndex", Value::Number(0.0))?;
            }
            let mut results = Vec::new();
            loop {
                self.tick()?;
                let result = self
                    .regexp_exec_abstract(&regex, &text, &units, env, options)
                    .await?;
                if matches!(result, Value::Null) {
                    break;
                }
                if name == "match" && !global {
                    return Ok(result);
                }
                self.charge_items::<Value>(2)?;
                roots.retain_task_value(&result);
                if global {
                    let matched = self.regexp_result_field(&result, "0")?;
                    let matched = self.coerce_string_in(matched, env, options).await?;
                    let empty = match &matched {
                        Value::String(text) => text.is_empty(),
                        Value::Utf16(units) => units.is_empty(),
                        _ => unreachable!("coerced string"),
                    };
                    if name == "match" {
                        results.push(matched);
                    } else {
                        // Keep identity, not a snapshot: exec or an earlier
                        // replacement callback may mutate this same result.
                        results.push(result);
                    }
                    if empty {
                        self.regexp_advance_empty(&regex, &units, unicode, env, options)
                            .await?;
                    }
                } else {
                    results.push(result);
                    break;
                }
            }
            if name == "match" {
                return Ok(if results.is_empty() {
                    Value::Null
                } else {
                    self.array(results)
                });
            }
            let mut output = Vec::new();
            let mut cursor = 0usize;
            for result in results {
                self.tick()?;
                let length = self.regexp_result_field(&result, "length")?;
                let length = self.regexp_length(length, env, options).await? as u64;
                let matched = self.regexp_result_field(&result, "0")?;
                let matched = self.coerce_string_in(matched, env, options).await?;
                let matched = self.checked_to_utf16(&matched)?;
                let position = self.regexp_result_field(&result, "index")?;
                let position = self.regexp_number(position, env, options).await?;
                let position = if position.is_nan() || position <= 0.0 {
                    0
                } else {
                    position.min(units.len() as f64) as usize
                };
                let mut captures = Vec::new();
                // Custom lengths can exceed the address space. Grow only after
                // charging each element; never reserve from the advertised size.
                for index in 1..length {
                    self.tick()?;
                    self.charge_items::<Value>(2)?;
                    let value =
                        self.regexp_result_field(&result, itoa::Buffer::new().format(index))?;
                    let value = if matches!(value, Value::Undefined) {
                        value
                    } else {
                        self.coerce_string_in(value, env, options).await?
                    };
                    captures.push(value);
                }
                let groups = self.regexp_result_field(&result, "groups")?;
                self.charge_items::<Value>(1)?;
                roots.retain_task_value(&groups);
                let matched = ReplacementMatch {
                    matched,
                    position,
                    captures,
                    groups,
                };
                let replacement_units = if functional {
                    let mut args = Vec::new();
                    self.charge_items::<Value>(4)?;
                    args.push(self.copy_units_value(&matched.matched)?);
                    args.extend(matched.captures);
                    args.push(Value::Number(position as f64));
                    self.charge_value(&text)?;
                    args.push(text.clone());
                    if !matches!(matched.groups, Value::Undefined) {
                        args.push(matched.groups);
                    }
                    self.charge_value(&replacement)?;
                    let value = self
                        .call_host_callback(replacement.clone(), args, env, options)
                        .await?;
                    let value = self.coerce_string_in(value, env, options).await?;
                    self.checked_to_utf16(&value)?
                } else {
                    if matches!(matched.groups, Value::Null) {
                        return Err(Error::new(
                            "TypeError",
                            "Cannot convert undefined or null to object",
                        ));
                    }
                    self.regexp_substitution(
                        &units,
                        template.as_ref().expect("replacement template"),
                        &matched,
                        env,
                        options,
                    )
                    .await?
                };
                // Even backwards/overlapping custom results run all conversions
                // and callbacks, but do not append their replacement.
                if position >= cursor {
                    self.append_units(&mut output, &units[cursor..position])?;
                    self.append_units(&mut output, &replacement_units)?;
                    cursor = position.saturating_add(matched.matched.len());
                }
            }
            if cursor < units.len() {
                self.append_units(&mut output, &units[cursor..])?;
            }
            self.checked_string_from_utf16(output)
        })
    }

    async fn regexp_substitution(
        &mut self,
        input: &[u16],
        template: &[u16],
        matched: &ReplacementMatch,
        env: EnvId,
        options: &EvalOptions,
    ) -> Result<Vec<u16>> {
        let mut output = Vec::new();
        let mut index = 0;
        while index < template.len() {
            self.tick()?;
            let start = index;
            index += 1;
            if template[start] == u16::from(b'$') {
                match template.get(index).copied() {
                    Some(36) => {
                        // $$
                        self.append_units(&mut output, &[36])?;
                        index += 1;
                        continue;
                    }
                    Some(38) => {
                        // $&
                        self.append_units(&mut output, &matched.matched)?;
                        index += 1;
                        continue;
                    }
                    Some(96) => {
                        // $`
                        self.append_units(&mut output, &input[..matched.position])?;
                        index += 1;
                        continue;
                    }
                    Some(39) => {
                        // $'
                        let end = matched
                            .position
                            .saturating_add(matched.matched.len())
                            .min(input.len());
                        self.append_units(&mut output, &input[end..])?;
                        index += 1;
                        continue;
                    }
                    Some(digit @ 48..=57) => {
                        let mut capture = usize::from(digit - 48);
                        let mut count = 1;
                        if let Some(next @ 48..=57) = template.get(index + 1).copied() {
                            let two = capture * 10 + usize::from(next - 48);
                            if two > 0 && two <= matched.captures.len() {
                                capture = two;
                                count = 2;
                            }
                        }
                        if capture > 0 && capture <= matched.captures.len() {
                            let value = &matched.captures[capture - 1];
                            if !matches!(value, Value::Undefined) {
                                self.append_units(&mut output, &self.checked_to_utf16(value)?)?;
                            }
                            index += count;
                            continue;
                        }
                    }
                    Some(60) if !matches!(matched.groups, Value::Undefined) => {
                        let mut end = index + 1;
                        while end < template.len() && template[end] != 62 {
                            self.tick()?;
                            end += 1;
                        }
                        if end < template.len() {
                            let key = &template[index + 1..end];
                            self.charge_size(key.len().checked_mul(3))?;
                            // Native keys are UTF-8. An unpaired surrogate cannot
                            // name a stored property and must not alias U+FFFD.
                            let value = match String::from_utf16(key) {
                                Ok(key) => self.regexp_result_field(&matched.groups, &key)?,
                                Err(_) => Value::Undefined,
                            };
                            if !matches!(value, Value::Undefined) {
                                let value = self.coerce_string_in(value, env, options).await?;
                                self.append_units(&mut output, &self.checked_to_utf16(&value)?)?;
                            }
                            index = end + 1;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            self.append_units(&mut output, &template[start..start + 1])?;
        }
        Ok(output)
    }
}
