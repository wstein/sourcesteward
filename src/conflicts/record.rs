//! Serializable conflict records. The signed side formula is input; labels
//! and block coordinates are materialisation metadata only.
use gix::ObjectId;
use serde::{Deserialize, Serialize};

use super::Merge;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Text,
    Binary,
    ModifyDelete,
    AddAdd,
    Rename,
    SubmoduleConflict,
    Mode,
    FileDirectory,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Open,
    Resolved,
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OriginKind {
    Prepare,
    Rebase,
    ResolvePropagate,
}

/// Object-plus-mode identity; a missing side is `None`. Gitlinks point at a
/// submodule repository and need not exist in this object store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Side {
    #[serde(with = "oid")]
    pub oid: ObjectId,
    #[serde(with = "mode")]
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabeledSide {
    pub side: Option<Side>,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub op: String,
    #[serde(with = "oid")]
    pub onto: ObjectId,
    #[serde(with = "oid")]
    pub old_head: ObjectId,
    pub kind: OriginKind,
    pub at: u64,
}

/// The independently simplified symbolic sides for one open text gap.
/// `source_indices` maps each surviving side to the original signed formula.
/// The text materialisation package supplies block coordinates separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub index: usize,
    pub terms: Merge<LabeledSide>,
    pub source_indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocks {
    pub total: usize,
    pub open: Vec<usize>,
    pub marker_width: usize,
    pub terms: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRecord {
    /// Lossless percent-encoding of the raw Git path bytes.
    pub path: String,
    pub kind: Kind,
    pub terms: Merge<LabeledSide>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub blocks: Option<Blocks>,
}

impl PathRecord {
    pub fn formula(&self) -> Merge<Option<Side>> {
        self.terms.map(|term| term.side)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub change: String,
    #[serde(with = "oid")]
    pub commit: ObjectId,
    #[serde(with = "oid")]
    pub source: ObjectId,
    #[serde(with = "oid")]
    pub parent: ObjectId,
    pub origin: Origin,
    pub paths: Vec<PathRecord>,
    pub state: State,
    #[serde(with = "optional_oid")]
    pub resolved_by: Option<ObjectId>,
    pub resolved_at: Option<u64>,
    pub truncated: bool,
    pub total_paths: usize,
}

/// Path bytes are preserved even when they are not UTF-8. Percent itself,
/// controls and non-ASCII bytes are escaped; separators remain readable.
pub fn encode_path(path: &[u8]) -> String {
    let mut result = String::new();
    for &byte in path {
        if byte.is_ascii_alphanumeric() || b"/._-".contains(&byte) {
            result.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(result, "%{byte:02X}").expect("String formatting");
        }
    }
    result
}

pub fn decode_path(path: &str) -> Option<Vec<u8>> {
    let mut input = path.as_bytes();
    let mut output = Vec::new();
    while let Some((&first, rest)) = input.split_first() {
        if first == b'%' {
            let bytes = rest.get(..2)?;
            output.push(u8::from_str_radix(std::str::from_utf8(bytes).ok()?, 16).ok()?);
            input = &rest[2..];
        } else {
            output.push(first);
            input = rest;
        }
    }
    if output.is_empty()
        || output.contains(&0)
        || output
            .split(|b| *b == b'/')
            .any(|p| p.is_empty() || p == b"." || p == b"..")
        || encode_path(&output) != path
    {
        return None;
    }
    Some(output)
}

mod oid {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(value: &ObjectId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&value.to_string())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<ObjectId, D::Error> {
        let value = String::deserialize(d)?;
        let parsed = ObjectId::from_hex(value.as_bytes()).map_err(serde::de::Error::custom)?;
        if parsed.to_string() != value {
            return Err(serde::de::Error::custom("noncanonical object ID"));
        }
        Ok(parsed)
    }
}
mod optional_oid {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(value: &Option<ObjectId>, s: S) -> Result<S::Ok, S::Error> {
        value.map(|id| id.to_string()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<ObjectId>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|value| {
                let parsed =
                    ObjectId::from_hex(value.as_bytes()).map_err(serde::de::Error::custom)?;
                if parsed.to_string() != value {
                    return Err(serde::de::Error::custom("noncanonical object ID"));
                }
                Ok(parsed)
            })
            .transpose()
    }
}
mod mode {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(value: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{value:06o}"))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let value = String::deserialize(d)?;
        let mode = u32::from_str_radix(&value, 8).map_err(serde::de::Error::custom)?;
        if format!("{mode:06o}") != value {
            return Err(serde::de::Error::custom("noncanonical mode"));
        }
        Ok(mode)
    }
}
