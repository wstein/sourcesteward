//! Profile 1 uses only booleans, integers, byte/text strings, ordered arrays and numeric maps.
//! Validate the original map order before collecting entries and never allocate from
//! an unchecked length. The deepest known document fits within eight containers.
use super::Result;
use std::collections::BTreeMap;

pub(super) type Fields = BTreeMap<u64, Value>;

#[derive(Debug)]
pub(super) enum Value {
    Boolean(bool),
    Integer(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Fields),
}

fn prefix(out: &mut Vec<u8>, major: u8, n: u64) {
    if n < 24 {
        out.push(major | n as u8);
        return;
    }
    let order = match n {
        24..=255 => 0,
        256..=65535 => 1,
        65536..=4294967295 => 2,
        _ => 3,
    };
    out.push(major | (24 + order));
    out.extend_from_slice(&n.to_be_bytes()[8 - (1 << order)..]);
}

impl Value {
    pub(super) fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out);
        out
    }
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Boolean(value) => out.push(0xf4 + u8::from(*value)),
            Self::Integer(n) if *n < 0 => prefix(out, 32, (!n) as u64),
            Self::Integer(n) => prefix(out, 0, *n as u64),
            Self::Bytes(b) => {
                prefix(out, 64, b.len() as u64);
                out.extend(b);
            }
            Self::Text(t) => {
                prefix(out, 96, t.len() as u64);
                out.extend(t.as_bytes());
            }
            Self::Array(list) => {
                prefix(out, 128, list.len() as u64);
                for item in list {
                    item.write(out);
                }
            }
            Self::Map(fields) => {
                prefix(out, 160, fields.len() as u64);
                for (key, value) in fields {
                    prefix(out, 0, *key);
                    value.write(out);
                }
            }
        }
    }

    pub(super) fn read(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader(bytes);
        let value = input.item(0)?;
        if !input.0.is_empty() {
            return Err("trailing bytes");
        }
        Ok(value)
    }

    pub(super) fn fields(self) -> Result<Fields> {
        if let Self::Map(fields) = self {
            Ok(fields)
        } else {
            Err("expected map")
        }
    }
}

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(n).ok_or("truncated CBOR")?;
        self.0 = rest;
        Ok(bytes)
    }
    fn header(&mut self) -> Result<(u8, u64)> {
        let first = self.take(1)?[0];
        let low = first & 31;
        let size = match low {
            0..=23 => u64::from(low),
            24..=27 => {
                let len = 1 << (low - 24);
                let mut bytes = [0; 8];
                bytes[8 - len..].copy_from_slice(self.take(len)?);
                let n = u64::from_be_bytes(bytes);
                if n < [24, 256, 65536, 4294967296][usize::from(low - 24)] {
                    return Err("non-minimal CBOR argument");
                }
                n
            }
            _ => return Err("reserved or indefinite CBOR argument"),
        };
        Ok((first >> 5, size))
    }

    fn item(&mut self, depth: u8) -> Result<Value> {
        if depth > 8 {
            return Err("CBOR nesting limit");
        }
        let (major, n) = self.header()?;
        let size = || usize::try_from(n).map_err(|_| "length out of range");
        Ok(match major {
            7 if matches!(n, 20 | 21) => Value::Boolean(n == 21),
            0 => Value::Integer(n.into()),
            1 => Value::Integer(!i128::from(n)),
            2 => Value::Bytes(self.take(size()?)?.to_vec()),
            3 => Value::Text(
                std::str::from_utf8(self.take(size()?)?)
                    .map_err(|_| "invalid UTF-8")?
                    .into(),
            ),
            4 => {
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(self.item(depth + 1)?);
                }
                Value::Array(items)
            }
            5 => {
                let mut map = Fields::new();
                for _ in 0..n {
                    let (0, key) = self.header()? else {
                        return Err("expected unsigned key");
                    };
                    if map
                        .last_key_value()
                        .is_some_and(|(previous, _)| *previous >= key)
                    {
                        return Err("duplicate or unordered map key");
                    }
                    map.insert(key, self.item(depth + 1)?);
                }
                Value::Map(map)
            }
            _ => return Err("unsupported CBOR type"),
        })
    }
}

/// The three common header pairs precede every payload. Future schemas may carry
/// kinds of CBOR values this profile does not otherwise understand.
pub(super) fn registry(data: &[u8]) -> Result<[u64; 3]> {
    let mut input = Reader(data);
    let (5, 3..) = input.header()? else {
        return Err("expected object header");
    };
    let mut ids = [0; 3];
    for (key, id) in ids.iter_mut().enumerate() {
        if input.header()? != (0, key as u64) {
            return Err("invalid header key");
        }
        let (0, n @ 1..) = input.header()? else {
            return Err("expected positive header value");
        };
        *id = n;
    }
    Ok(ids)
}
