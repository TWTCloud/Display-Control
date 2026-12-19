// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt;

use indexmap::IndexMap;
use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::{Number, Value, value::RawValue};

use super::{Fields, INVALID, ProtocolError};

// Bound nesting with the reference Python interpreter's default recursion limit.
const MAX_DEPTH: usize = 1_000;
const MAX_INTEGER_DIGITS: usize = 4_300;
const JSON_WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];

struct RawObject<'a>(IndexMap<String, &'a RawValue>);

impl<'de> Deserialize<'de> for RawObject<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = RawObject<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object with unique fields")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut fields = IndexMap::new();
                while let Some(key) = source.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(de::Error::custom("duplicate JSON field"));
                    }
                    fields.insert(key, source.next_value::<&'de RawValue>()?);
                }
                Ok(RawObject(fields))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

enum Read<'a> {
    Value(&'a str, usize),
    Object(Vec<String>),
    Array(usize),
}

/// Validate keys at every level, including fields that this version leaves opaque.
pub(super) fn parse(text: &str) -> Result<Value, ProtocolError> {
    let mut pending = vec![Read::Value(text, 0)];
    let mut parsed = Vec::new();
    while let Some(next) = pending.pop() {
        match next {
            Read::Value(raw, depth) => {
                let raw = raw.trim_start_matches(JSON_WHITESPACE);
                let first = *raw.as_bytes().first().ok_or(INVALID)?;
                if matches!(first, b'{' | b'[') && depth >= MAX_DEPTH {
                    return Err(INVALID);
                }
                match first {
                    b'{' => {
                        let object = serde_json::from_str::<RawObject<'_>>(raw)
                            .map_err(|_| INVALID)?
                            .0;
                        let (keys, values): (Vec<_>, Vec<_>) = object.into_iter().unzip();
                        pending.push(Read::Object(keys));
                        pending.extend(
                            values
                                .into_iter()
                                .rev()
                                .map(|value| Read::Value(value.get(), depth + 1)),
                        );
                    }
                    b'[' => {
                        let items =
                            serde_json::from_str::<Vec<&RawValue>>(raw).map_err(|_| INVALID)?;
                        pending.push(Read::Array(items.len()));
                        pending.extend(
                            items
                                .into_iter()
                                .rev()
                                .map(|value| Read::Value(value.get(), depth + 1)),
                        );
                    }
                    _ => {
                        let value: Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
                        if let Value::Number(number) = &value {
                            let text = number.to_string();
                            if !is_float(&text)
                                && text.trim_start_matches('-').len() > MAX_INTEGER_DIGITS
                            {
                                return Err(INVALID);
                            }
                        }
                        parsed.push(value);
                    }
                }
            }
            Read::Object(keys) => {
                let values = parsed.split_off(parsed.len() - keys.len());
                parsed.push(Value::Object(keys.into_iter().zip(values).collect()));
            }
            Read::Array(len) => {
                let items = parsed.split_off(parsed.len() - len);
                parsed.push(Value::Array(items));
            }
        }
    }
    parsed.pop().ok_or(INVALID)
}

enum Write<'a> {
    Value(&'a Value, usize),
    Key(&'a str),
    Byte(u8),
    Separator(u8),
}

fn serialized_bytes(value: &Value, spaces: bool) -> Result<Vec<u8>, ProtocolError> {
    let mut output = Vec::new();
    let mut pending = vec![Write::Value(value, 0)];
    while let Some(next) = pending.pop() {
        match next {
            Write::Value(value, depth) => match value {
                Value::Number(number) => write_number(&mut output, number)?,
                Value::Array(values) if depth < MAX_DEPTH => {
                    output.push(b'[');
                    pending.push(Write::Byte(b']'));
                    for (index, value) in values.iter().enumerate().rev() {
                        pending.push(Write::Value(value, depth + 1));
                        if index != 0 {
                            pending.push(Write::Separator(b','));
                        }
                    }
                }
                Value::Object(fields) if depth < MAX_DEPTH => {
                    output.push(b'{');
                    pending.push(Write::Byte(b'}'));
                    for (index, (key, value)) in fields.iter().enumerate().rev() {
                        pending.push(Write::Value(value, depth + 1));
                        pending.push(Write::Separator(b':'));
                        pending.push(Write::Key(key));
                        if index != 0 {
                            pending.push(Write::Separator(b','));
                        }
                    }
                }
                Value::Array(_) | Value::Object(_) => return Err(INVALID),
                _ => serde_json::to_writer(&mut output, value).map_err(|_| INVALID)?,
            },
            Write::Key(key) => serde_json::to_writer(&mut output, key).map_err(|_| INVALID)?,
            Write::Byte(byte) => output.push(byte),
            Write::Separator(byte) => {
                output.push(byte);
                if spaces {
                    output.push(b' ');
                }
            }
        }
    }
    Ok(output)
}

pub(super) fn compact(value: &Value) -> Result<String, ProtocolError> {
    String::from_utf8(serialized_bytes(value, false)?).map_err(|_| INVALID)
}

pub(super) fn size(value: &Value) -> Result<usize, ProtocolError> {
    Ok(serialized_bytes(value, false)?.len())
}

pub(super) fn sync_size(value: &Value) -> Result<usize, ProtocolError> {
    Ok(serialized_bytes(value, true)?.len())
}

pub(super) fn envelope_size(fields: &Fields, excluded: &[&str]) -> Result<usize, ProtocolError> {
    let mut size_bytes = 2;
    let mut entries = 0_usize;
    for (key, value) in fields {
        if excluded.contains(&key.as_str()) {
            continue;
        }
        size_bytes += serde_json::to_vec(key).map_err(|_| INVALID)?.len() + 1 + size(value)?;
        entries += 1;
    }
    Ok(size_bytes + entries.saturating_sub(1))
}

fn is_float(text: &str) -> bool {
    text.contains(['.', 'e', 'E'])
}

fn write_number(output: &mut Vec<u8>, number: &Number) -> Result<(), ProtocolError> {
    let text = number.to_string();
    if !is_float(&text) {
        let value = if text == "-0" { "0" } else { &text };
        let digits = value.strip_prefix('-').unwrap_or(value);
        if digits.is_empty()
            || digits.len() > MAX_INTEGER_DIGITS
            || !digits.bytes().all(|digit| digit.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(INVALID);
        }
        output.extend_from_slice(value.as_bytes());
        return Ok(());
    }
    let value = text.parse::<f64>().map_err(|_| INVALID)?;
    if !value.is_finite() {
        return Err(INVALID);
    }

    // Python uses decimal notation for exponents -4 through 15 and pads the
    // exponent in scientific notation. These spellings also decide the budgets.
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').ok_or(INVALID)?;
    let exponent = exponent.parse::<i32>().map_err(|_| INVALID)?;
    if (-4..16).contains(&exponent) {
        let decimal = value.to_string();
        output.extend_from_slice(decimal.as_bytes());
        if !decimal.contains('.') {
            output.extend_from_slice(b".0");
        }
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        let exponent = exponent.unsigned_abs();
        output.extend_from_slice(format!("{mantissa}e{sign}{exponent:02}").as_bytes());
    }
    Ok(())
}
