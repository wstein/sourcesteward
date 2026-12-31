//! Native, storage-free Task objects. Profile 1 (DATA-07) and WI-0366 M5–M7.
//! No Git checkout, refs, CLI, legacy state or journal access. The caller supplies
//! the evidence for repository-specific checks such as the exact single-parent chain.
mod cbor;
use cbor::{Fields, Value};
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, &'static str>;

trait Wire: Sized {
    fn value(&self) -> Value;
    fn parse(value: Value) -> Result<Self>;
    fn field(fields: &mut Fields, key: u64) -> Result<Self> {
        Self::parse(fields.remove(&key).ok_or("missing field")?)
    }
    fn add(&self, fields: &mut Fields, key: u64) {
        fields.insert(key, self.value());
    }
}

impl<T: Wire> Wire for Option<T> {
    fn field(fields: &mut Fields, key: u64) -> Result<Self> {
        fields.remove(&key).map(T::parse).transpose()
    }
    fn add(&self, fields: &mut Fields, key: u64) {
        if let Some(value) = self {
            value.add(fields, key)
        }
    }
    fn parse(value: Value) -> Result<Self> {
        T::parse(value).map(Some)
    }
    fn value(&self) -> Value {
        self.as_ref().expect("optional fields are omitted").value()
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn value(&self) -> Value {
        Value::Array(self.iter().map(Wire::value).collect())
    }
    fn parse(value: Value) -> Result<Self> {
        let Value::Array(values) = value else {
            return Err("expected array");
        };
        values.into_iter().map(T::parse).collect()
    }
}

impl Wire for String {
    fn value(&self) -> Value {
        Value::Text(self.clone())
    }
    fn parse(value: Value) -> Result<Self> {
        match value {
            Value::Text(text) => Ok(text),
            _ => Err("expected text"),
        }
    }
}

impl<const N: usize> Wire for [u8; N] {
    fn value(&self) -> Value {
        Value::Bytes(self.to_vec())
    }
    fn parse(value: Value) -> Result<Self> {
        let Value::Bytes(bytes) = value else {
            return Err("expected bytes");
        };
        bytes.try_into().map_err(|_| "wrong byte length")
    }
}

macro_rules! integer {
    ($t:ty) => {
        impl Wire for $t {
            fn value(&self) -> Value {
                Value::Integer((*self).into())
            }
            fn parse(value: Value) -> Result<Self> {
                let Value::Integer(n) = value else {
                    return Err("expected integer");
                };
                n.try_into().map_err(|_| "integer out of range")
            }
        }
    };
}
integer!(u64);

fn closed(fields: Fields) -> Result<()> {
    if fields.is_empty() {
        Ok(())
    } else {
        Err("unexpected field")
    }
}

// Numeric keys are the persistence register. Decode and encode from the same
// declaration rather than letting a field's Rust name or position define its key.
macro_rules! fields {
    ($name:ident { $($key:literal $field:ident : $ty:ty),+ $(,)? }) => {
        #[derive(Debug,Clone,PartialEq,Eq)]
        pub struct $name {$(pub $field:$ty),+}
        impl Wire for $name {
            fn value(&self)->Value{
                let mut map=Fields::new();
                $(self.$field.add(&mut map,$key);)+
                Value::Map(map)
            }
            fn parse(value:Value)->Result<Self>{
                let mut map=value.fields()?;
                let row=Self{$($field:Wire::field(&mut map,$key)?),+};
                closed(map)?;
                Ok(row)
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id(pub [u8; 13]);
impl Wire for Id {
    fn value(&self) -> Value {
        self.0.value()
    }
    fn parse(value: Value) -> Result<Self> {
        Ok(Self(Wire::parse(value)?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Oid {
    Sha1([u8; 20]),
    Sha256([u8; 32]),
}
impl Oid {
    pub fn hex(&self) -> String {
        let bytes: &[u8] = match self {
            Self::Sha1(b) => b,
            Self::Sha256(b) => b,
        };
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
impl Wire for Oid {
    fn value(&self) -> Value {
        let (kind, bytes) = match self {
            Self::Sha1(b) => (1u64, b.value()),
            Self::Sha256(b) => (2, b.value()),
        };
        Value::Map(Fields::from([(0, kind.value()), (1, bytes)]))
    }
    fn parse(value: Value) -> Result<Self> {
        let mut m = value.fields()?;
        let oid = match u64::field(&mut m, 0)? {
            1 => Self::Sha1(Wire::field(&mut m, 1)?),
            2 => Self::Sha256(Wire::field(&mut m, 1)?),
            _ => return Err("unknown Git hash"),
        };
        closed(m)?;
        Ok(oid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItemRef {
    pub scope: Scope,
    pub item: Id,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Repository(Id),
    Workspace(Id),
}
impl WorkItemRef {
    /// Dayboard numbers belong to a single workspace, irrespective of the project clone.
    pub fn dayboard(&self, workspace: Id) -> Result<Id> {
        if self.scope != Scope::Workspace(workspace) {
            return Err("wrong workspace for dayboard");
        }
        Ok(self.item)
    }
}
impl Wire for WorkItemRef {
    fn value(&self) -> Value {
        let (kind, id) = match self.scope {
            Scope::Repository(id) => (1u64, id),
            Scope::Workspace(id) => (2, id),
        };
        Value::Map(Fields::from([
            (0, kind.value()),
            (1, id.value()),
            (3, self.item.value()),
        ]))
    }
    fn parse(value: Value) -> Result<Self> {
        let mut map = value.fields()?;
        let id = Wire::field(&mut map, 1)?;
        let scope = match u64::field(&mut map, 0)? {
            1 => Scope::Repository(id),
            2 => Scope::Workspace(id),
            _ => return Err("unknown work-item scope"),
        };
        let item = Wire::field(&mut map, 3)?;
        closed(map)?;
        Ok(Self { scope, item })
    }
}

macro_rules! embedded {
    ($($kind:ty),+) => {$(
        impl $kind {
            pub fn read(bytes:&[u8])->Result<Self>{Self::parse(Value::read(bytes)?)}
            pub fn bytes(&self)->Vec<u8>{self.value().bytes()}
        }
    )+};
}
embedded!(WorkItemRef, Oid);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Lifecycle {
    Planned = 1,
    Active,
    Finished,
    Landed,
    Abandoned,
    Suspended,
}
impl Wire for Lifecycle {
    fn value(&self) -> Value {
        (*self as u64).value()
    }
    fn parse(value: Value) -> Result<Self> {
        use Lifecycle::*;
        match u64::parse(value)? {
            1 => Ok(Planned),
            2 => Ok(Active),
            3 => Ok(Finished),
            4 => Ok(Landed),
            5 => Ok(Abandoned),
            6 => Ok(Suspended),
            _ => Err("unknown lifecycle"),
        }
    }
}

fields!(Repository {
    3 id: Id,
    4 default_stream: Option<Id>,
});
fields!(Stream {
    3 id: Id,
    4 name: String,
    5 branch: String,
});
fields!(TaskRef {
    0 repository: Id,
    1 task: Id,
});
fields!(Task {
    3 id: Id,
    4 title: String,
    5 lifecycle: Lifecycle,
    6 target: Id,
    7 items: Vec<WorkItemRef>,
    8 base: Option<Oid>,
    9 records: Option<Vec<Oid>>,
    10 predecessor: Option<TaskRef>,
    12 current: Option<Id>,
});
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Repository(Repository),
    Stream(Stream),
    Task(Task),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Document<'a> {
    Known(Entry),
    /// Known values for reading only. Retain the complete original for historical reads.
    Extended {
        entry: Entry,
        original: &'a [u8],
    },
    /// Preserve the original blob for an unsupported profile, type or schema. No write API.
    Opaque(&'a [u8]),
}

impl<'a> Document<'a> {
    pub fn entry(&self) -> Result<&Entry> {
        match self {
            Self::Known(entry) | Self::Extended { entry, .. } => Ok(entry),
            Self::Opaque(_) => Err("unsupported object semantics"),
        }
    }

    pub fn original(&self) -> Option<&'a [u8]> {
        match self {
            Self::Known(_) => None,
            Self::Extended { original, .. } | Self::Opaque(original) => Some(original),
        }
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        match self {
            Self::Known(entry) => entry.bytes(),
            _ => Err("cannot rewrite unknown fields or schema"),
        }
    }

    pub fn read(raw: &'a [u8]) -> Result<Self> {
        let [profile, kind, schema] = cbor::registry(raw)?;
        if profile != 1 || !matches!(kind, 1 | 4..=5) || schema != if kind == 5 { 2 } else { 1 } {
            return Ok(Self::Opaque(raw));
        }
        let mut map = Value::read(raw)?.fields()?;
        for key in 0..=2 {
            map.remove(&key);
        }
        // Reserving top-level keys >= 128 for optional extensions keeps ordinary
        // field numbers compact and makes an unknown lower key fail closed.
        let extended = !map.split_off(&128).is_empty();
        let body = Value::Map(map);
        let entry = match kind {
            1 => Entry::Repository(Repository::parse(body)?),
            4 => Entry::Stream(Stream::parse(body)?),
            5 => Entry::Task(Task::parse(body)?),
            _ => return Err("unsupported register entry"),
        };
        entry.validate()?;
        Ok(if extended {
            Self::Extended {
                entry,
                original: raw,
            }
        } else {
            Self::Known(entry)
        })
    }
}

fn ordered<T: Wire>(items: &[T]) -> Result<()> {
    if items
        .iter()
        .map(|item| item.value().bytes())
        .is_sorted_by(|a, b| a < b)
    {
        Ok(())
    } else {
        Err("duplicate or unordered set")
    }
}

fn chain(base: Oid, records: &[Oid]) -> Result<()> {
    let mut seen = BTreeSet::from([base]);
    for record in records {
        if std::mem::discriminant(&base) != std::mem::discriminant(record) || !seen.insert(*record)
        {
            return Err("invalid or repeated Git record");
        }
    }
    Ok(())
}

impl Entry {
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let (kind, body) = match self {
            Self::Repository(x) => (1u64, x.value()),
            Self::Stream(x) => (4, x.value()),
            Self::Task(x) => (5, x.value()),
        };
        let mut map = body.fields()?;
        map.insert(0, 1u64.value());
        map.insert(1, kind.value());
        map.insert(2, if kind == 5 { 2u64 } else { 1 }.value());
        // Writers normalize only sets. On read, reject noncanonical order on the original bytes.
        for key in match kind {
            5 => &[7][..],

            _ => &[],
        } {
            if let Some(Value::Array(items)) = map.get_mut(key) {
                items.sort_by_cached_key(Value::bytes);
            }
        }
        let encoded = Value::Map(map).bytes();
        Document::read(&encoded)?;
        Ok(encoded)
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::Task(x) => {
                if x.title.trim().is_empty() {
                    return Err("missing task title");
                }
                ordered(&x.items)?;
                match (&x.base, &x.records) {
                    (Some(base), Some(records)) => {
                        chain(*base, records)?;
                    }
                    (None, None) => {}
                    _ => return Err("partial task working state"),
                }
            }
            _ => {}
        }
        Ok(())
    }
}
