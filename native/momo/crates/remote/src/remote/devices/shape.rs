//! Field projection for the checked JSON shapes shared by paired machines.
use super::super::codec::scan;
use serde_json::Value;
use std::collections::HashMap;

use Shape::*;

pub(super) type Fields = &'static [(&'static str, Shape)];

pub(super) enum Shape {
    /// An arbitrary JSON member of a provider request body or launch profile patch.
    Json,
    Text(usize, usize),
    Bool,
    True,
    Number,
    Integer,
    NonnegativeInteger,
    Catch(&'static Shape, &'static [u8]),
    Choice(&'static [&'static str]),
    Nullable(&'static Shape),
    Array(&'static Shape, usize),
    Dictionary(&'static Shape),
    Optional(&'static Shape),
    Object(Fields),
    Extend(&'static Shape, &'static Shape),
    Tagged(&'static str, Fields),
}

impl Shape {
    /// Copy only declared members from the validated wire JSON. The link scanner sees the same
    /// last key and UTF-16 units as JSON.parse, without decoding discarded subtrees into Rust values.
    fn project(&self, raw: scan::Value<'_>, out: &mut Vec<u8>) -> Option<()> {
        let bytes = raw.raw();
        match self {
            Self::Json => {}
            Text(min, max) => {
                if bytes.first() != Some(&b'"') {
                    return None;
                }
                // Zod's string limits count Unicode code points. A lone surrogate counts once.
                if *min != 0 || *max != ANY {
                    let length = char::decode_utf16(raw.string()?)
                        .take(max.saturating_add(1))
                        .count();
                    if !(*min..=*max).contains(&length) {
                        return None;
                    }
                }
            }
            Bool if bytes == b"true" || bytes == b"false" => {}
            Self::True if bytes == b"true" => {}
            Number if raw.number()?.is_finite() => {}
            Integer | NonnegativeInteger => {
                let n = raw.number()?;
                if matches!(self, NonnegativeInteger) && n < 0.0 {
                    return None;
                }
                if n.fract() != 0.0 || n.abs() > 9_007_199_254_740_991.0 {
                    return None;
                }
            }
            Catch(shape, fallback) => {
                let offset = out.len();
                if shape.project(raw, out).is_none() {
                    out.truncate(offset);
                    out.extend_from_slice(fallback);
                }
                return Some(());
            }
            Choice(names) if names.iter().any(|name| string_is(raw, name)) => {}
            Nullable(_) if bytes == b"null" => {}
            Nullable(shape) | Optional(shape) => return shape.project(raw, out),
            Array(shape, max) if raw.is_array() => {
                out.push(b'[');
                for (idx, item) in raw.items().enumerate() {
                    if idx >= *max {
                        return None;
                    }
                    if idx > 0 {
                        out.push(b',');
                    }
                    shape.project(item, out)?;
                }
                out.push(b']');
                return Some(());
            }
            Dictionary(shape) if raw.is_object() => {
                out.push(b'{');
                // JSON.parse keeps the last value at a key's original insertion position.
                let mut positions = HashMap::new();
                let mut entries = Vec::new();
                for (key, value) in raw.entries().filter(|(k, _)| !scan::key_is(k, "__proto__")) {
                    let index = positions
                        .entry(scan::unescape(key))
                        .or_insert(entries.len());
                    if *index == entries.len() {
                        entries.push((key, value));
                    } else {
                        entries[*index] = (key, value);
                    }
                }
                for (key, value) in entries {
                    member(out, key);
                    shape.project(value, out)?;
                }
                out.push(b'}');
                return Some(());
            }
            Self::Object(_) | Self::Extend(..) | Tagged(..) if raw.is_object() => {
                out.push(b'{');
                self.members(raw, out)?;
                out.push(b'}');
                return Some(());
            }
            _ => return None,
        }
        out.extend_from_slice(bytes);
        Some(())
    }

    fn members(&self, raw: scan::Value<'_>, out: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Object(fields) => {
                // Skip each incoming subtree once, including large unknowns, then emit in schema order.
                let mut values = vec![None; fields.len()];
                for (key, value) in raw.entries() {
                    if let Some(index) = fields.iter().position(|(name, _)| scan::key_is(key, name))
                    {
                        values[index] = Some(value);
                    }
                }
                for ((key, shape), value) in fields.iter().zip(values) {
                    if let Some(value) = value {
                        member(out, key.as_bytes());
                        shape.project(value, out)?;
                    } else if let Catch(_, fallback) = shape {
                        member(out, key.as_bytes());
                        out.extend_from_slice(fallback);
                    } else if !matches!(shape, Optional(_)) {
                        return None;
                    }
                }
            }
            Self::Extend(base, extra) => {
                base.members(raw, out)?;
                extra.members(raw, out)?;
            }
            Tagged(tag, variants) => {
                let value = raw.get(tag)?;
                let (_, variant) = variants.iter().find(|(name, _)| string_is(value, name))?;
                member(out, tag.as_bytes());
                out.extend_from_slice(value.raw());
                variant.members(raw, out)?;
            }
            _ => return None,
        }
        Some(())
    }

    pub(super) fn bytes(&self, raw: scan::Value<'_>) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.project(raw, &mut out)?;
        Some(out)
    }

    pub(super) fn read(&self, raw: &Value) -> Option<Value> {
        let bytes = serde_json::to_vec(raw).ok()?;
        serde_json::from_slice(&self.bytes(scan::Value::root(&bytes)?)?).ok()
    }
}

/// A schema key is ASCII, a dictionary key is already escaped on the wire.
fn member(out: &mut Vec<u8>, key: &[u8]) {
    if out.last() != Some(&b'{') {
        out.push(b',');
    }
    out.push(b'"');
    out.extend_from_slice(key);
    out.extend_from_slice(b"\":");
}

fn string_is(raw: scan::Value<'_>, name: &str) -> bool {
    let token = raw.raw();
    token.len() >= 2 && token[0] == b'"' && scan::key_is(&token[1..token.len() - 1], name)
}

// Wire field names stay in the same spelling as the paired page's contract.
macro_rules! object {
    ($($name:ident: $shape:expr),* $(,)?) => {
        Shape::Object(&[$((stringify!($name), $shape)),*])
    };
}

pub(super) use object;

pub(super) const ANY: usize = usize::MAX;
pub(super) const STRING: Shape = Text(0, ANY);
