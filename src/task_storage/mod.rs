//! Native, storage-free Task objects. Profile 1 (DATA-07) and WI-0366 M5–M7.
//! No Git checkout, refs, CLI, legacy state or journal access. The caller supplies
//! the evidence for repository-specific checks such as the first-parent chain.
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
integer!(i64);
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
/// A name is a declaration, not a verified identity. Never derive an ID
/// from it. The actor-ID discriminator remains reserved for later revisions.
pub enum Actor {
    Unknown,
    Declared(String),
}
impl Wire for Actor {
    fn value(&self) -> Value {
        match self {
            Self::Unknown => Value::Map(Fields::from([(0, 0u64.value())])),
            Self::Declared(name) => {
                Value::Map(Fields::from([(0, 1u64.value()), (1, name.value())]))
            }
        }
    }
    fn parse(value: Value) -> Result<Self> {
        let mut m = value.fields()?;
        let actor = match u64::field(&mut m, 0)? {
            0 => Self::Unknown,
            1 => {
                let name = String::field(&mut m, 1)?;
                if name.trim().is_empty() {
                    return Err("blank declared name");
                }
                Self::Declared(name)
            }
            _ => return Err("unsupported actor kind"),
        };
        closed(m)?;
        Ok(actor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Native,
    Imported(Id),
}
impl Wire for Origin {
    fn value(&self) -> Value {
        match self {
            Self::Native => Value::Map(Fields::from([(0, 1u64.value())])),
            Self::Imported(id) => Value::Map(Fields::from([(0, 2u64.value()), (1, id.value())])),
        }
    }
    fn parse(value: Value) -> Result<Self> {
        let mut m = value.fields()?;
        let origin = match u64::field(&mut m, 0)? {
            1 => Self::Native,
            2 => Self::Imported(Wire::field(&mut m, 1)?),
            _ => return Err("unknown origin"),
        };
        closed(m)?;
        Ok(origin)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionRef {
    pub task: Id,
    pub digest: [u8; 32],
}
impl Wire for RevisionRef {
    fn value(&self) -> Value {
        Value::Map(Fields::from([
            (0, self.task.value()),
            (1, 2u64.value()),
            (2, self.digest.value()),
        ]))
    }
    fn parse(value: Value) -> Result<Self> {
        let mut m = value.fields()?;
        if u64::field(&mut m, 1)? != 2 {
            return Err("expected SHA-256");
        }
        let result = Self {
            task: Wire::field(&mut m, 0)?,
            digest: Wire::field(&mut m, 2)?,
        };
        closed(m)?;
        Ok(result)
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
embedded!(Actor, WorkItemRef, RevisionRef, Oid);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Lifecycle {
    Planned = 1,
    Active,
    Completed,
    Landed,
    Discarded,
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
            3 => Ok(Completed),
            4 => Ok(Landed),
            5 => Ok(Discarded),
            6 => Ok(Suspended),
            _ => Err("unknown lifecycle"),
        }
    }
}

fields!(Repository {
    3 id: Id,
    4 default_stream: Option<Id>,
    5 name: Option<String>,
    6 description: Option<String>,
});
fields!(Workspace {
    3 id: Id,
    4 name: String,
    5 primary: Option<Id>,
    6 description: Option<String>,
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
fields!(StreamRef {
    0 repository: Id,
    1 stream: Id,
});
fields!(Dependency {
    0 repository: Id,
    1 revision: RevisionRef,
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
    11 topic: Option<Id>,
    12 current: Option<Id>,
});
fields!(Manifest {
    3 repository: Id,
    4 task: Id,
    5 base: Oid,
    6 head: Oid,
    7 records: Vec<Oid>,
    8 dependencies: Vec<Dependency>,
    9 target: Id,
    10 authorship: Vec<Actor>,
    11 origin: Origin,
});
fields!(Provenance {
    0 kind: u64,
    1 evidence: Id,
});
fields!(Occurrence {
    3 id: Id,
    4 task: Id,
    5 revision: RevisionRef,
    6 previous: Option<Id>,
    7 provenance: Provenance,
    8 saved_at: Option<i64>,
    9 saved_by: Option<Actor>,
});
fields!(Member {
    0 task: TaskRef,
    1 occurrence: Id,
    2 revision: RevisionRef,
    3 landed: Vec<Oid>,
    4 decision: u64,
    5 evidence: Option<Vec<Id>>,
});
fields!(Integration {
    3 target: StreamRef,
    4 before: Oid,
    5 after: Oid,
    6 members: Vec<Member>,
    7 id: Id,
    8 operation: Id,
    9 actor: Actor,
    10 at: i64,
    11 origin: Origin,
});
fields!(Number {
    3 task: Id,
    4 number: u64,
    5 occurrence: Id,
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Repository(Repository),
    Workspace(Workspace),
    Stream(Stream),
    Task(Task),
    Manifest(Manifest),
    Occurrence(Occurrence),
    Integration(Integration),
    Number(Number),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Document<'a> {
    Known(Entry),
    /// Preserve the original blob for an unsupported profile, type or schema. No write API.
    Opaque(&'a [u8]),
}

impl<'a> Document<'a> {
    pub fn read(raw: &'a [u8]) -> Result<Self> {
        let [profile, kind, schema] = cbor::registry(raw)?;
        if profile != 1
            || !matches!(kind, 1 | 2 | 4..=7 | 18 | 19)
            || schema != if kind == 5 { 2 } else { 1 }
        {
            return Ok(Self::Opaque(raw));
        }
        let mut map = Value::read(raw)?.fields()?;
        for key in 0..=2 {
            map.remove(&key);
        }
        let body = Value::Map(map);
        let entry = match kind {
            1 => Entry::Repository(Repository::parse(body)?),
            2 => Entry::Workspace(Workspace::parse(body)?),
            4 => Entry::Stream(Stream::parse(body)?),
            5 => Entry::Task(Task::parse(body)?),
            6 => Entry::Manifest(Manifest::parse(body)?),
            7 => Entry::Occurrence(Occurrence::parse(body)?),
            18 => Entry::Integration(Integration::parse(body)?),
            19 => Entry::Number(Number::parse(body)?),
            _ => return Err("unsupported register entry"),
        };
        entry.validate()?;
        Ok(Self::Known(entry))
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

fn chain(base: Oid, records: &[Oid]) -> Result<Oid> {
    let mut seen = BTreeSet::from([base]);
    for record in records {
        if std::mem::discriminant(&base) != std::mem::discriminant(record) || !seen.insert(*record)
        {
            return Err("invalid or repeated Git record");
        }
    }
    Ok(records.last().copied().unwrap_or(base))
}

impl Entry {
    pub fn bytes(&self) -> Result<Vec<u8>> {
        let (kind, body) = match self {
            Self::Repository(x) => (1u64, x.value()),
            Self::Workspace(x) => (2, x.value()),
            Self::Stream(x) => (4, x.value()),
            Self::Task(x) => (5, x.value()),
            Self::Manifest(x) => (6, x.value()),
            Self::Occurrence(x) => (7, x.value()),
            Self::Integration(x) => (18, x.value()),
            Self::Number(x) => (19, x.value()),
        };
        let mut map = body.fields()?;
        map.insert(0, 1u64.value());
        map.insert(1, kind.value());
        map.insert(2, if kind == 5 { 2u64 } else { 1 }.value());
        // Writers normalize only sets. On read, reject noncanonical order on the original bytes.
        for key in match kind {
            5 => &[7][..],
            6 => &[8, 10][..],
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
            Self::Manifest(x) => {
                if chain(x.base, &x.records)? != x.head {
                    return Err("manifest head mismatch");
                }
                ordered(&x.dependencies)?;
                ordered(&x.authorship)?;
            }
            Self::Occurrence(x) => {
                if x.task != x.revision.task || x.previous == Some(x.id) {
                    return Err("invalid occurrence binding");
                }
                match x.provenance.kind {
                    1 if x.saved_at.is_some() && matches!(x.saved_by, Some(Actor::Declared(_))) => {
                    }
                    2 => {}
                    _ => return Err("missing native save evidence or invalid provenance"),
                }
            }
            Self::Number(x) if x.number == 0 => return Err("expected positive revision number"),
            Self::Integration(x) => {
                if matches!(x.origin, Origin::Native) && !matches!(x.actor, Actor::Declared(_)) {
                    return Err("a native integration requires a declared name");
                }
                if x.members.is_empty() {
                    return Err("empty integration");
                }
                let mut seen = BTreeSet::new();
                let mut tip = x.before;
                for member in &x.members {
                    if member.task.repository != x.target.repository
                        || member.task.task != member.revision.task
                        || !seen.insert(member.task.task)
                    {
                        return Err("invalid integration member");
                    }
                    match member.decision {
                        1 if member.evidence.as_ref().is_none_or(Vec::is_empty) => {}
                        2 if member.evidence.as_ref().is_some_and(|e| !e.is_empty()) => {}
                        3 if matches!(x.origin, Origin::Imported(_)) => {}
                        _ => return Err("invalid review evidence"),
                    }
                    tip = chain(tip, &member.landed)?;
                }
                if tip != x.after {
                    return Err("landing head mismatch");
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Manifest {
    /// Check the supplied repository's first-parent relation without loading or writing refs.
    pub fn check_parents(&self, mut parent: impl FnMut(Oid) -> Option<Oid>) -> Result<()> {
        let mut previous = self.base;
        for &oid in &self.records {
            if parent(oid) != Some(previous) {
                return Err("record parent does not match");
            }
            previous = oid;
        }
        if previous != self.head {
            return Err("manifest head mismatch");
        }
        Ok(())
    }

    pub fn revision(&self) -> Result<RevisionRef> {
        let bytes = Entry::Manifest(self.clone()).bytes()?;
        Ok(RevisionRef {
            task: self.task,
            digest: crate::sha256::digest(&bytes),
        })
    }
}
impl Occurrence {
    pub fn check_manifest(&self, raw: &[u8]) -> Result<()> {
        let Document::Known(Entry::Manifest(manifest)) = Document::read(raw)? else {
            return Err("expected stored manifest");
        };
        if self.task != manifest.task
            || self.revision.task != self.task
            || self.revision.digest != crate::sha256::digest(raw)
        {
            return Err("wrong manifest or digest");
        }
        Ok(())
    }
}
impl Number {
    pub fn check_replay(&self, other: &Self) -> Result<()> {
        if self.task == other.task
            && self.number == other.number
            && self.occurrence != other.occurrence
        {
            return Err("number already assigned to another occurrence");
        }
        Ok(())
    }
}
