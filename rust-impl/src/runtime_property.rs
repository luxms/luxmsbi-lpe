use super::*;

fn copy_payload(runtime: &Runtime, value: &Value) -> Result<Value> {
    match value {
        Value::String(text) | Value::Builtin(text) | Value::Special(text) => {
            runtime.charge_intermediate(text.len())?;
        }
        Value::Utf16(units) => runtime.charge_items::<u16>(units.len())?,
        _ => {}
    }
    Ok(value.clone())
}

fn string(runtime: &Runtime, text: &str) -> Result<Value> {
    runtime.charge_intermediate(text.len())?;
    Ok(Value::String(text.into()))
}

fn code_unit(runtime: &Runtime, unit: u16) -> Result<Value> {
    if let Some(character) = char::from_u32(u32::from(unit)) {
        string(runtime, character.encode_utf8(&mut [0; 4]))
    } else {
        runtime.charge_items::<u16>(1)?;
        Ok(Value::Utf16(vec![unit]))
    }
}

impl Runtime {
    /// Read the same values as `get`, but reject forbidden keys and share active
    /// evaluation controls. Owned payloads are charged before copying; handles
    /// remain shallow. Does not invoke hooks or start/reset a control scope.
    pub fn get_checked(&self, value: &Value, key: &str) -> Result<Value> {
        self.control_checkpoint()?;
        crate::security::key(key)?;
        if !self.controls_active() {
            return Ok(self.get(value, key));
        }
        // Account key hashing/parsing before borrowing any arena. Interrupt
        // callbacks must never execute while a data slot is borrowed.
        for _ in key.bytes() {
            self.control_checkpoint()?;
        }
        if let Value::RegExp(id) = value {
            return self
                .regexps
                .borrow(*id)
                .and_then(|regexp| {
                    if key == "lastIndex" {
                        Some(copy_payload(self, &regexp.last_index))
                    } else {
                        regexp
                            .properties
                            .get(key)
                            .map(|value| copy_payload(self, value))
                    }
                })
                .unwrap_or(Ok(Value::Undefined));
        }
        if self.is_json_object(value) {
            let name = match key {
                "parse" => "JSON.parse",
                "stringify" => "JSON.stringify",
                _ => return Ok(Value::Undefined),
            };
            self.charge_intermediate(name.len())?;
            return Ok(Value::Builtin(name.into()));
        }
        if let Value::Builtin(name) = value {
            if let Some(method) = name.strip_prefix("JSON.") {
                return match key {
                    "name" => string(self, method),
                    "length" => Ok(Value::Number(if method == "parse" { 2.0 } else { 3.0 })),
                    _ => Ok(Value::Undefined),
                };
            }
        }
        match value {
            Value::Object(id) => self
                .objects
                .borrow(*id)
                .and_then(|fields| fields.get(key).map(|value| copy_payload(self, value)))
                .unwrap_or(Ok(Value::Undefined)),
            Value::Array(id) => self
                .arrays
                .borrow(*id)
                .map(|values| {
                    if key == "length" {
                        Ok(Value::Number(values.len() as f64))
                    } else if let Some(index) = array_index(key) {
                        values
                            .get(index)
                            .map(|value| copy_payload(self, value))
                            .unwrap_or(Ok(Value::Undefined))
                    } else {
                        self.array_properties
                            .borrow()
                            .get(id)
                            .and_then(|fields| {
                                fields.get(key).map(|value| copy_payload(self, value))
                            })
                            .unwrap_or(Ok(Value::Undefined))
                    }
                })
                .unwrap_or(Ok(Value::Undefined)),
            Value::String(text) => {
                if key == "length" {
                    let mut length = 0usize;
                    for _ in text.encode_utf16() {
                        self.control_checkpoint()?;
                        length += 1;
                    }
                    Ok(Value::Number(length as f64))
                } else if let Some(index) = array_index(key) {
                    for (position, unit) in text.encode_utf16().enumerate() {
                        self.control_checkpoint()?;
                        if position == index {
                            return code_unit(self, unit);
                        }
                    }
                    Ok(Value::Undefined)
                } else {
                    Ok(Value::Undefined)
                }
            }
            Value::Utf16(units) => {
                if key == "length" {
                    Ok(Value::Number(units.len() as f64))
                } else {
                    array_index(key)
                        .and_then(|index| units.get(index))
                        .map(|&unit| code_unit(self, unit))
                        .unwrap_or(Ok(Value::Undefined))
                }
            }
            Value::Builtin(name) | Value::Special(name) if key == "lpeName" || key == "name" => {
                string(self, self.canonical_name(name))
            }
            _ => Ok(Value::Undefined),
        }
    }
}
