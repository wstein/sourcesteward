//! Hunks of the worktree for `stw record commit --list-hunks` and `--hunk`.
//!
//! The list and the hunk ids follow the spike `spikes/stw/hunk-select/` (sourcesteward#39). Git runs
//! only through `git_runner`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::exit;
use crate::git_runner::{self, GitError, Op, WorktreeOp};

const SCHEMA: u8 = 1;
const COMMAND: &str = "hunk-select";

pub struct Fail {
    pub code: &'static str,
    pub message: String,
    pub status: u8,
}

impl Fail {
    fn new(code: &'static str, message: impl Into<String>, status: u8) -> Fail {
        let status = if status == exit::FAILED
            && matches!(
                code,
                "bad-path"
                    | "detached-head"
                    | "symlink"
                    | "unknown-hunk"
                    | "intent-to-add"
                    | "unrelated-staged"
                    | "bad-plan"
                    | "stale-branch"
                    | "stale-worktree"
                    | "stale-index"
                    | "bad-index-action"
                    | "bad-ref"
                    | "plan-sum-required"
                    | "plan-sum-mismatch"
                    | "hunk-id-mismatch"
            ) {
            exit::USAGE
        } else {
            status
        };
        Fail {
            code,
            message: message.into(),
            status,
        }
    }
}

fn git(root: &Path, op: WorktreeOp) -> Result<Vec<u8>, Fail> {
    match git_runner::shared().run(root, Op::Worktree(op)) {
        Ok(out) => Ok(out.stdout),
        Err(GitError::Exit { stderr, .. }) => Err(Fail::new("git", stderr, 1)),
        Err(error) => Err(Fail::new("git", error.to_string(), 1)),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn unquote_token(token: &[u8]) -> Vec<u8> {
    if !(token.first() == Some(&b'"') && token.last() == Some(&b'"') && token.len() >= 2) {
        return token.to_vec();
    }
    let mut out = Vec::new();
    let mut i = 1;
    while i < token.len() - 1 {
        if token[i] == b'\\' && i + 1 < token.len() - 1 {
            let n = token[i + 1];
            let esc = match n {
                b'a' => Some(7),
                b'b' => Some(8),
                b't' => Some(9),
                b'n' => Some(10),
                b'v' => Some(11),
                b'f' => Some(12),
                b'r' => Some(13),
                b'"' => Some(34),
                b'\\' => Some(92),
                _ => None,
            };
            if let Some(value) = esc {
                out.push(value);
                i += 2;
                continue;
            }
            if i + 3 < token.len()
                && token[i + 1..i + 4]
                    .iter()
                    .all(|b| (b'0'..=b'7').contains(b))
            {
                let oct = std::str::from_utf8(&token[i + 1..i + 4]).unwrap_or("0");
                out.push(u8::from_str_radix(oct, 8).unwrap_or(0));
                i += 4;
                continue;
            }
        }
        out.push(token[i]);
        i += 1;
    }
    out
}

fn unquote_path(raw: &str) -> String {
    text(&unquote_token(raw.as_bytes()))
}

/// A path Git can name but this command will not list. The display form keeps two
/// non-UTF-8 names distinct: lossy UTF-8 would turn both into the same replacement.
fn path_fault(bytes: &[u8]) -> Option<&'static str> {
    if std::str::from_utf8(bytes).is_err() {
        return Some("non-utf8-path");
    }
    if bytes.contains(&b'\t') {
        return Some("tab-in-path");
    }
    None
}

fn display_path(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(path) if !path.contains('\t') => path.to_string(),
        _ => {
            let mut out = String::from("\"");
            for &byte in bytes {
                match byte {
                    b'\\' => out.push_str("\\\\"),
                    b'"' => out.push_str("\\\""),
                    b'\t' => out.push_str("\\t"),
                    0x20..=0x7e => out.push(byte as char),
                    _ => out.push_str(&format!("\\{byte:03o}")),
                }
            }
            out.push('"');
            out
        }
    }
}

fn classify_path(bytes: Vec<u8>) -> Result<String, (&'static str, String)> {
    if let Some(reason) = path_fault(&bytes) {
        let shown = display_path(&bytes);
        return Err((reason, shown));
    }
    Ok(String::from_utf8(bytes).unwrap_or_default())
}

fn path_message(reason: &str) -> &'static str {
    match reason {
        "non-utf8-path" => "path is not UTF-8",
        "tab-in-path" => "path contains a tab",
        "non-utf8-text" => "hunk text is not UTF-8",
        _ => "path refused",
    }
}

fn short_hash(body: &[u8]) -> String {
    crate::sha256::hex(body)[..8].to_string()
}

fn hunk_id(
    path: &str,
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    body: &[u8],
) -> String {
    format!(
        "{path}:{old_start}:{old_count}:{new_start}:{new_count}:{}",
        short_hash(body)
    )
}

fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    canon(value, &mut out);
    out
}

fn canon(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{8}' => out.push_str("\\b"),
                    '\u{c}' => out.push_str("\\f"),
                    c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('"');
                for c in key.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        c => out.push(c),
                    }
                }
                out.push_str("\":");
                canon(&map[key], out);
            }
            out.push('}');
        }
    }
}

pub fn plan_sum_of(doc: &Value) -> String {
    let mut copy = doc.clone();
    if let Some(map) = copy.as_object_mut() {
        map.remove("plan_sum");
    }
    crate::sha256::hex(canonical_json(&copy).as_bytes())
}

fn effects() -> Value {
    json!({"writes": [], "network": false, "hooks": false, "prompts": false})
}

struct RawHunk {
    path: String,
    old_path: String,
    new_path: String,
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
    body: Vec<u8>,
    file_header: Vec<u8>,
    binary: bool,
    /// The `diff --git` line could not be parsed. The path is empty so a later hunk is not
    /// attributed to the previous file.
    unparsed: bool,
    /// Named refusal (`non-utf8-path`, `tab-in-path`). `path` is the distinct display form.
    fault: Option<&'static str>,
}

fn parse_diff_hunks(diff: &[u8]) -> Vec<RawHunk> {
    parse_diff_hunks_keep(diff)
}

fn parse_diff_hunks_keep(diff: &[u8]) -> Vec<RawHunk> {
    let mut lines = Vec::new();
    let mut rest = diff;
    while !rest.is_empty() {
        if let Some(pos) = rest.iter().position(|b| *b == b'\n') {
            lines.push(&rest[..=pos]);
            rest = &rest[pos + 1..];
        } else {
            lines.push(rest);
            break;
        }
    }
    let mut hunks = Vec::new();
    let mut i = 0;
    let mut path = String::new();
    let mut old_path = String::new();
    let mut new_path = String::new();
    let mut file_header: Vec<u8> = Vec::new();
    while i < lines.len() {
        let line = lines[i];
        let trimmed = trim_nl(line);
        if trimmed.starts_with(b"diff --git ") {
            // Drop the previous file before parsing. A header git quoted, or one we cannot
            // read, must not keep that file's path for the next hunk.
            path.clear();
            old_path.clear();
            new_path.clear();
            file_header.clear();
            file_header.extend_from_slice(line);
            i += 1;
            let mut preamble: Vec<&[u8]> = Vec::new();
            let mut binary = false;
            while i < lines.len()
                && !lines[i].starts_with(b"@@")
                && !trim_nl(lines[i]).starts_with(b"diff --git ")
            {
                if lines[i].starts_with(b"Binary files ")
                    || lines[i].starts_with(b"GIT binary patch")
                {
                    binary = true;
                }
                preamble.push(lines[i]);
                i += 1;
            }
            let parsed = decide_paths(trimmed, &preamble);
            let (old, new) = match parsed {
                PathChoice::Paths(old, new) => (old, new),
                PathChoice::Bad(reason, shown) => {
                    hunks.push(RawHunk {
                        path: shown,
                        old_path: String::new(),
                        new_path: String::new(),
                        old_start: 0,
                        old_count: 0,
                        new_start: 0,
                        new_count: 0,
                        body: Vec::new(),
                        file_header: std::mem::take(&mut file_header),
                        binary: false,
                        unparsed: false,
                        fault: Some(reason),
                    });
                    path.clear();
                    old_path.clear();
                    new_path.clear();
                    file_header = Vec::new();
                    continue;
                }
                PathChoice::Missing => {
                    // The running path stays empty, so a following @@ is not attributed to the
                    // previous file. The refusal still names this file when the preamble has one.
                    hunks.push(RawHunk {
                        path: path_hint_from_preamble(&preamble),
                        old_path: String::new(),
                        new_path: String::new(),
                        old_start: 0,
                        old_count: 0,
                        new_start: 0,
                        new_count: 0,
                        body: Vec::new(),
                        file_header: std::mem::take(&mut file_header),
                        binary: false,
                        unparsed: true,
                        fault: None,
                    });
                    continue;
                }
            };
            old_path = old;
            new_path = new;
            path = if new_path == "/dev/null" {
                old_path.clone()
            } else {
                new_path.clone()
            };
            for pre in &preamble {
                file_header.extend_from_slice(pre);
            }
            if binary {
                hunks.push(RawHunk {
                    path,
                    old_path,
                    new_path,
                    old_start: 0,
                    old_count: 0,
                    new_start: 0,
                    new_count: 0,
                    body: Vec::new(),
                    file_header,
                    binary: true,
                    unparsed: false,
                    fault: None,
                });
                path = String::new();
                old_path = String::new();
                new_path = String::new();
                file_header = Vec::new();
            }
            continue;
        }
        if let Some((old_start, old_count, new_start, new_count)) = parse_hunk_header(trimmed) {
            let mut body = vec![line.to_vec()];
            i += 1;
            while i < lines.len() {
                let next = lines[i];
                if next.starts_with(b"@@") || trim_nl(next).starts_with(b"diff --git ") {
                    break;
                }
                if next.starts_with(b"+")
                    || next.starts_with(b"-")
                    || next.starts_with(b" ")
                    || next.starts_with(b"\\")
                {
                    body.push(next.to_vec());
                    i += 1;
                    continue;
                }
                break;
            }
            if path.is_empty() {
                continue;
            }
            hunks.push(RawHunk {
                path: path.clone(),
                old_path: old_path.clone(),
                new_path: new_path.clone(),
                old_start,
                old_count,
                new_start,
                new_count,
                body: body.concat(),
                file_header: file_header.clone(),
                binary: false,
                unparsed: false,
                fault: None,
            });
            continue;
        }
        i += 1;
    }
    hunks
}

fn trim_nl(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

enum PathChoice {
    Paths(String, String),
    Bad(&'static str, String),
    Missing,
}

/// Rename lines win over the equal-side split. `diff --git a/z b/z b/z b/z` has an
/// equal split at `z b/z`, which is not the rename `z` -> `z b/z b/z`.
fn decide_paths(header: &[u8], preamble: &[&[u8]]) -> PathChoice {
    if let Some(choice) = rename_choice(preamble) {
        return choice;
    }
    match parse_diff_header_paths(header) {
        PathChoice::Missing => paths_from_preamble(preamble)
            .map(|(old, new)| PathChoice::Paths(old, new))
            .unwrap_or(PathChoice::Missing),
        other => other,
    }
}

fn rename_choice(lines: &[&[u8]]) -> Option<PathChoice> {
    let mut from = None;
    let mut to = None;
    for line in lines {
        let trimmed = trim_nl(line);
        if let Some(rest) = trimmed.strip_prefix(b"rename from ") {
            from = Some(classify_path(unquote_token(rest)));
        } else if let Some(rest) = trimmed.strip_prefix(b"rename to ") {
            to = Some(classify_path(unquote_token(rest)));
        }
    }
    match (from, to) {
        (None, None) => None,
        (Some(Err((reason, shown))), _) | (_, Some(Err((reason, shown)))) => {
            Some(PathChoice::Bad(reason, shown))
        }
        (Some(Ok(old)), Some(Ok(new))) if !old.is_empty() && !new.is_empty() => {
            Some(PathChoice::Paths(old, new))
        }
        _ => None,
    }
}

/// The two paths of a `diff --git` line. Git quotes a non-ASCII path (`core.quotePath`),
/// so the line is `diff --git "a/caf\303\251" "b/caf\303\251"` rather than `diff --git a/...`.
/// A space is not quoted: `diff --git a/x y.txt b/x y.txt`. Without a rename both sides are
/// the same path, so the split is the one where `a/P` and `b/P` are equal.
fn parse_diff_header_paths(line: &[u8]) -> PathChoice {
    let Some(rest) = trim_nl(line).strip_prefix(b"diff --git ") else {
        return PathChoice::Missing;
    };
    if rest.contains(&b'"') {
        return parse_quoted_header_paths(rest);
    }
    split_where_sides_match(rest)
}

fn parse_quoted_header_paths(rest: &[u8]) -> PathChoice {
    let Some((old_token, rest)) = split_diff_token(rest) else {
        return PathChoice::Missing;
    };
    let Some(rest) = rest.strip_prefix(b" ") else {
        return PathChoice::Missing;
    };
    let Some((new_token, rest)) = split_diff_token(rest) else {
        return PathChoice::Missing;
    };
    if !rest.is_empty() {
        return PathChoice::Missing;
    }
    let old_path = match one_side(old_token, "a/") {
        Ok(Some(path)) => path,
        Ok(None) => return PathChoice::Missing,
        Err((reason, shown)) => return PathChoice::Bad(reason, shown),
    };
    let new_path = match one_side(new_token, "b/") {
        Ok(Some(path)) => path,
        Ok(None) => return PathChoice::Missing,
        Err((reason, shown)) => return PathChoice::Bad(reason, shown),
    };
    if old_path.is_empty() || new_path.is_empty() {
        return PathChoice::Missing;
    }
    PathChoice::Paths(old_path, new_path)
}

fn split_where_sides_match(rest: &[u8]) -> PathChoice {
    let marker = b" b/";
    let mut from = 0;
    while from + marker.len() <= rest.len() {
        let Some(rel) = rest[from..]
            .windows(marker.len())
            .position(|window| window == marker)
        else {
            break;
        };
        let at = from + rel;
        let left = &rest[..at];
        let right = &rest[at + 1..];
        let old = match one_side(left, "a/") {
            Ok(path) => path,
            Err((reason, shown)) => return PathChoice::Bad(reason, shown),
        };
        let new = match one_side(right, "b/") {
            Ok(path) => path,
            Err((reason, shown)) => return PathChoice::Bad(reason, shown),
        };
        if let (Some(old), Some(new)) = (old, new) {
            if !old.is_empty() && old == new {
                return PathChoice::Paths(old, new);
            }
        }
        from = at + 1;
    }
    PathChoice::Missing
}

/// A rename's `diff --git` line has two different paths, so the equal-side split does not
/// apply. `rename from` / `rename to` name them; `---` / `+++` do when those lines are absent.
fn paths_from_preamble(lines: &[&[u8]]) -> Option<(String, String)> {
    let (from, to, minus, plus) = preamble_names(lines);
    if let (Some(old), Some(new)) = (from, to) {
        if !old.is_empty() && !new.is_empty() {
            return Some((old, new));
        }
    }
    match (minus, plus) {
        (Some(old), Some(new)) if !old.is_empty() && !new.is_empty() => Some((old, new)),
        _ => None,
    }
}

fn path_hint_from_preamble(lines: &[&[u8]]) -> String {
    let (from, to, minus, plus) = preamble_names(lines);
    for candidate in [to, plus, from, minus].into_iter().flatten() {
        if !candidate.is_empty() && candidate != "/dev/null" {
            return candidate;
        }
    }
    String::new()
}

fn preamble_names(
    lines: &[&[u8]],
) -> (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
) {
    let mut from = None;
    let mut to = None;
    let mut minus = None;
    let mut plus = None;
    for line in lines {
        let trimmed = trim_nl(line);
        if let Some(rest) = trimmed.strip_prefix(b"rename from ") {
            from = Some(unquote_path(&text(rest)));
        } else if let Some(rest) = trimmed.strip_prefix(b"rename to ") {
            to = Some(unquote_path(&text(rest)));
        } else if let Some(rest) = trimmed.strip_prefix(b"--- ") {
            minus = decode_ab_path(rest);
        } else if let Some(rest) = trimmed.strip_prefix(b"+++ ") {
            plus = decode_ab_path(rest);
        }
    }
    (from, to, minus, plus)
}

fn decode_ab_path(rest: &[u8]) -> Option<String> {
    let token = if rest.first() == Some(&b'"') {
        split_diff_token(rest)
            .map(|(token, _)| token)
            .unwrap_or(rest)
    } else {
        match rest.iter().position(|byte| *byte == b'\t') {
            Some(at) => &rest[..at],
            None => rest,
        }
    };
    let decoded = classify_path(unquote_token(token)).ok()?;
    if decoded == "/dev/null" {
        return Some(decoded);
    }
    decoded
        .strip_prefix("a/")
        .or_else(|| decoded.strip_prefix("b/"))
        .filter(|path| !path.is_empty())
        .map(str::to_string)
}

fn split_diff_token(input: &[u8]) -> Option<(&[u8], &[u8])> {
    if input.first() == Some(&b'"') {
        let mut i = 1;
        while i < input.len() {
            if input[i] == b'\\' {
                i += 2;
                continue;
            }
            if input[i] == b'"' {
                return Some((&input[..=i], &input[i + 1..]));
            }
            i += 1;
        }
        return None;
    }
    let end = input.iter().position(|b| *b == b' ').unwrap_or(input.len());
    if end == 0 {
        return None;
    }
    Some((&input[..end], &input[end..]))
}

fn one_side(token: &[u8], prefix: &str) -> Result<Option<String>, (&'static str, String)> {
    let decoded = unquote_token(token);
    if decoded == b"/dev/null" {
        return Ok(Some("/dev/null".to_string()));
    }
    let Some(rest) = decoded.strip_prefix(prefix.as_bytes()) else {
        return Ok(None);
    };
    if rest.is_empty() {
        return Ok(None);
    }
    classify_path(rest.to_vec()).map(Some)
}

fn parse_hunk_header(line: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let line = std::str::from_utf8(line).ok()?;
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let (old_start, old_count) = split_count(old)?;
    let (new_start, new_count) = split_count(new)?;
    Some((old_start, old_count, new_start, new_count))
}

fn split_count(part: &str) -> Option<(u32, u32)> {
    if let Some((start, count)) = part.split_once(',') {
        Some((start.parse().ok()?, count.parse().ok()?))
    } else {
        Some((part.parse().ok()?, 1))
    }
}

/// Pure renames and mode changes have no `@@` hunk, so they are read from the header of the
/// same `-U0` diff that lists the hunks. The header names the paths exactly (`rename from`,
/// `rename to`), so a compact summary form (`d/{a => b}`) or a name with ` => ` is not parsed.
/// A path that is refused is already named by `parse_diff_hunks`; it is not listed twice.
fn diff_metas(diff: &[u8]) -> Vec<Value> {
    let mut metas = Vec::new();
    let mut lines = diff.split_inclusive(|b| *b == b'\n').peekable();
    while let Some(line) = lines.next() {
        let header = trim_nl(line);
        if !header.starts_with(b"diff --git ") {
            continue;
        }
        let mut preamble: Vec<&[u8]> = Vec::new();
        while let Some(next) = lines.peek() {
            if next.starts_with(b"@@") || trim_nl(next).starts_with(b"diff --git ") {
                break;
            }
            preamble.push(next);
            lines.next();
        }
        let PathChoice::Paths(old_path, new_path) = decide_paths(header, &preamble) else {
            continue;
        };
        let mut old_mode = None;
        let mut new_mode = None;
        let mut pct = None;
        let mut renamed = false;
        for pre in &preamble {
            let pre = trim_nl(pre);
            if let Some(rest) = pre.strip_prefix(b"old mode ") {
                old_mode = Some(text(rest));
            } else if let Some(rest) = pre.strip_prefix(b"new mode ") {
                new_mode = Some(text(rest));
            } else if let Some(rest) = pre.strip_prefix(b"similarity index ") {
                pct = text(rest).trim_end_matches('%').parse::<u32>().ok();
            } else if pre.starts_with(b"rename from ") || pre.starts_with(b"rename to ") {
                renamed = true;
            }
        }
        if renamed {
            let pct = pct.unwrap_or(100);
            let mut body = format!("rename {old_path} => {new_path} ({pct}%)\n");
            let mut entry = json!({
                "path": new_path,
                "old_path": old_path,
                "old_start": 0,
                "old_count": 0,
                "new_start": 0,
                "new_count": 0,
                "kind": "renamed",
                "similarity": pct,
            });
            if let (Some(old_mode), Some(new_mode)) = (old_mode, new_mode) {
                body.push_str(&format!("mode change {old_mode} => {new_mode}\n"));
                entry["old_mode"] = json!(old_mode);
                entry["new_mode"] = json!(new_mode);
            }
            entry["id"] = json!(hunk_id(&new_path, 0, 0, 0, 0, body.as_bytes()));
            entry["text"] = json!(body);
            metas.push(entry);
        } else if let (Some(old_mode), Some(new_mode)) = (old_mode, new_mode) {
            let body = format!("mode change {old_mode} => {new_mode} {new_path}\n");
            metas.push(json!({
                "id": hunk_id(&new_path, 0, 0, 0, 0, body.as_bytes()),
                "path": new_path,
                "old_start": 0,
                "old_count": 0,
                "new_start": 0,
                "new_count": 0,
                "text": body,
                "kind": "mode",
                "old_mode": old_mode,
                "new_mode": new_mode,
            }));
        }
    }
    metas
}

/// The hunks of the tracked files against HEAD. `index` is a private copy: `git diff` rewrites it.
pub fn list_hunks(root: &Path, index: PathBuf, only: &[String]) -> Result<Value, Fail> {
    let head = text(&git(root, WorktreeOp::RevParseHead)?)
        .trim()
        .to_string();
    let mut refused = Vec::new();
    let mut hunks = Vec::new();
    let diff = git(root, WorktreeOp::DiffWorktreeU0(index))?;
    for raw in parse_diff_hunks(&diff) {
        if let Some(reason) = raw.fault {
            refused.push(json!({
                "path": raw.path,
                "reason": reason,
                "message": path_message(reason),
            }));
            continue;
        }
        if raw.unparsed || raw.path.is_empty() {
            refused.push(json!({
                "path": raw.path,
                "reason": "unparsed-diff",
                "message": "diff header could not be parsed",
            }));
            continue;
        }
        if std::str::from_utf8(&raw.body).is_err() || std::str::from_utf8(&raw.file_header).is_err()
        {
            refused.push(json!({
                "path": raw.path,
                "reason": "non-utf8-text",
                "message": path_message("non-utf8-text"),
            }));
            continue;
        }
        if raw.binary {
            refused.push(
                json!({"path": raw.path, "reason": "binary", "message": "binary change refused"}),
            );
            continue;
        }
        let id = hunk_id(
            &raw.path,
            raw.old_start,
            raw.old_count,
            raw.new_start,
            raw.new_count,
            &raw.body,
        );
        let header = &raw.file_header;
        let kind = if header
            .windows(b"new file mode".len())
            .any(|w| w == b"new file mode")
            || raw.old_path == "/dev/null"
        {
            "added"
        } else if header
            .windows(b"deleted file mode".len())
            .any(|w| w == b"deleted file mode")
            || raw.new_path == "/dev/null"
        {
            "deleted"
        } else if !raw.old_path.is_empty()
            && !raw.new_path.is_empty()
            && raw.old_path != raw.new_path
            && raw.old_path != "/dev/null"
            && raw.new_path != "/dev/null"
        {
            "renamed"
        } else {
            "modified"
        };
        let mut entry = json!({
            "id": id,
            "path": raw.path,
            "old_start": raw.old_start,
            "old_count": raw.old_count,
            "new_start": raw.new_start,
            "new_count": raw.new_count,
            "text": text(&raw.body),
            "kind": kind,
        });
        if !header.is_empty() {
            entry["file_header"] = json!(text(header));
        }
        if kind == "renamed" {
            entry["old_path"] = json!(raw.old_path);
        }
        hunks.push(entry);
    }
    for meta in diff_metas(&diff) {
        let skip = meta["kind"] == "renamed"
            && hunks
                .iter()
                .any(|h| h["kind"] == "renamed" && h["path"] == meta["path"]);
        if !skip {
            hunks.push(meta);
        }
    }
    if !only.is_empty() {
        hunks.retain(|h| only.iter().any(|p| h["path"] == p.as_str()));
        refused.retain(|h| only.iter().any(|p| h["path"] == p.as_str()));
    }
    Ok(json!({
        "schema_version": SCHEMA,
        "command": format!("{COMMAND} list"),
        "head": head,
        "context": 0,
        "hunks": hunks,
        "refused": refused,
        "effects": effects(),
    }))
}

fn rewrite_header(
    body: &str,
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
) -> String {
    let mut lines: Vec<&str> = body.split_inclusive('\n').collect();
    if lines.is_empty() {
        return body.to_string();
    }
    let Some(rest) = lines[0].strip_prefix("@@ ") else {
        return body.to_string();
    };
    let Some((_, trail)) = rest.split_once(" @@") else {
        return body.to_string();
    };
    lines[0] = "";
    let owned = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@{trail}");
    let mut out = owned;
    for line in lines.into_iter().skip(1) {
        out.push_str(line);
    }
    out
}

pub fn renumber_selected_for_apply(selected: &[Value]) -> Vec<Value> {
    let mut order = Vec::new();
    let mut by_path: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for hunk in selected {
        let path = hunk["path"].as_str().unwrap_or("").to_string();
        if !by_path.contains_key(&path) {
            order.push(path.clone());
        }
        by_path.entry(path).or_default().push(hunk.clone());
    }
    let mut out = Vec::new();
    for path in order {
        let mut group = by_path.remove(&path).unwrap_or_default();
        group.sort_by(|a, b| {
            let key = |h: &Value| {
                (
                    h["old_start"].as_u64().unwrap_or(0),
                    h["new_start"].as_u64().unwrap_or(0),
                    h["id"].as_str().unwrap_or("").to_string(),
                )
            };
            key(a).cmp(&key(b))
        });
        let mut offset: i64 = 0;
        for hunk in group {
            let mut adj = hunk.clone();
            let old_start = hunk["old_start"].as_u64().unwrap_or(0) as i64;
            let old_count = hunk["old_count"].as_u64().unwrap_or(0) as i64;
            let new_count = hunk["new_count"].as_u64().unwrap_or(0) as i64;
            let kind = hunk["kind"].as_str().unwrap_or("modified");
            if matches!(kind, "mode" | "renamed") && old_count == 0 && new_count == 0 {
                out.push(adj);
                continue;
            }
            let new_start = if old_count == 0 {
                if old_start == 0 && new_count > 0 {
                    1 + offset
                } else if old_start > 0 || offset > 0 || new_count != 0 {
                    old_start + 1 + offset
                } else {
                    0
                }
            } else {
                old_start + offset
            };
            adj["new_start"] = json!(new_start);
            if let Some(text) = adj["text"].as_str() {
                if text.trim_start().starts_with("@@") {
                    adj["text"] = json!(rewrite_header(
                        text,
                        old_start as u32,
                        old_count as u32,
                        new_start as u32,
                        new_count as u32,
                    ));
                }
            }
            offset += new_count - old_count;
            out.push(adj);
        }
    }
    out
}

/// Git quotes a header path that holds `"`, `\\` or a control character.
fn git_quote(path: &str) -> String {
    if !path
        .chars()
        .any(|c| c == '"' || c == '\\' || c.is_control())
    {
        return path.to_string();
    }
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {
                let mut encoded = [0; 4];
                for byte in c.encode_utf8(&mut encoded).bytes() {
                    out.push_str(&format!("\\{byte:03o}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn build_patch(hunk: &Value) -> Vec<u8> {
    let path = hunk["path"].as_str().unwrap_or("");
    let kind = hunk["kind"].as_str().unwrap_or("modified");
    let body = hunk["text"].as_str().unwrap_or("").as_bytes();
    if kind == "mode" {
        let old_mode = hunk["old_mode"].as_str().unwrap_or("");
        let new_mode = hunk["new_mode"].as_str().unwrap_or("");
        let (a, b) = (
            git_quote(&format!("a/{path}")),
            git_quote(&format!("b/{path}")),
        );
        return format!("diff --git {a} {b}\nold mode {old_mode}\nnew mode {new_mode}\n")
            .into_bytes();
    }
    if kind == "untracked" || kind == "added" {
        if let Some(header) = hunk["file_header"].as_str() {
            let mut out = header.as_bytes().to_vec();
            out.extend_from_slice(body);
            return out;
        }
        let mut out = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n"
        )
        .into_bytes();
        out.extend_from_slice(body);
        return out;
    }
    if kind == "deleted" {
        let mut out = format!(
            "diff --git a/{path} b/{path}\ndeleted file mode 100644\n--- a/{path}\n+++ /dev/null\n"
        )
        .into_bytes();
        out.extend_from_slice(body);
        return out;
    }
    if kind == "renamed" {
        let old_path = hunk["old_path"].as_str().unwrap_or(path);
        let pct = hunk["similarity"].as_u64().unwrap_or(100);
        let modes = match (hunk["old_mode"].as_str(), hunk["new_mode"].as_str()) {
            (Some(old), Some(new)) => format!("old mode {old}\nnew mode {new}\n"),
            _ => String::new(),
        };
        let a = git_quote(&format!("a/{old_path}"));
        let b = git_quote(&format!("b/{path}"));
        let from = git_quote(old_path);
        let to = git_quote(path);
        let mut header = format!(
            "diff --git {a} {b}\n{modes}similarity index {pct}%\nrename from {from}\nrename to {to}\n"
        )
        .into_bytes();
        if hunk["old_count"].as_u64() == Some(0)
            && hunk["new_count"].as_u64() == Some(0)
            && !hunk["text"].as_str().unwrap_or("").starts_with("@@")
        {
            return header;
        }
        header.extend(format!("--- {a}\n+++ {b}\n").into_bytes());
        header.extend_from_slice(body);
        return header;
    }
    let mut out =
        format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n").into_bytes();
    out.extend_from_slice(body);
    out
}

/// The paths of the hunks `ids` and, in the order to apply them, one patch each.
pub fn patches(
    root: &Path,
    index: PathBuf,
    ids: &[String],
) -> Result<(Vec<String>, Vec<Vec<u8>>), Fail> {
    let listed = list_hunks(root, index, &[])?;
    let mut selected = Vec::new();
    for id in ids {
        let hunk = listed["hunks"]
            .as_array()
            .and_then(|hunks| hunks.iter().find(|hunk| hunk["id"] == id.as_str()));
        let Some(hunk) = hunk else {
            return Err(Fail::new(
                "unknown-hunk",
                format!("hunk id not in the current list: {id}"),
                1,
            ));
        };
        selected.push(hunk.clone());
    }
    let mut paths = std::collections::BTreeSet::new();
    for hunk in &selected {
        for key in ["path", "old_path"] {
            paths.extend(hunk[key].as_str().map(str::to_owned));
        }
    }
    // a link in the worktree would leave its replaced file committed as deleted
    if let Some(path) = paths.iter().find(|path| root.join(path).is_symlink()) {
        return Err(Fail::new("symlink", format!("refusing symlink {path}"), 1));
    }
    let patches = renumber_selected_for_apply(&selected)
        .iter()
        .map(build_patch)
        .collect();
    Ok((paths.into_iter().collect(), patches))
}

#[cfg(test)]
mod tests {
    use super::{diff_metas, display_path, parse_diff_hunks, path_fault};

    #[test]
    fn git_quote_round_trips_utf8_control_character_bytes() {
        let path = "a/name\u{85}.txt";
        let quoted = super::git_quote(path);
        assert_eq!(super::unquote_token(quoted.as_bytes()), path.as_bytes());
    }

    #[test]
    fn reconstructed_rename_headers_quote_paths() {
        let hunk = serde_json::json!({
            "path": "new\\name.txt",
            "old_path": "old\"name.txt",
            "kind": "renamed",
            "similarity": 80,
            "old_count": 1,
            "new_count": 1,
            "text": "@@ -1 +1 @@\n-old\n+new\n",
        });
        let patch = super::build_patch(&hunk);
        assert_eq!(
            patch,
            concat!(
                "diff --git \"a/old\\\"name.txt\" \"b/new\\\\name.txt\"\n",
                "similarity index 80%\n",
                "rename from \"old\\\"name.txt\"\n",
                "rename to \"new\\\\name.txt\"\n",
                "--- \"a/old\\\"name.txt\"\n",
                "+++ \"b/new\\\\name.txt\"\n",
                "@@ -1 +1 @@\n-old\n+new\n",
            )
            .as_bytes()
        );
    }

    #[test]
    fn a_quoted_header_names_its_file_and_a_broken_header_drops_the_previous_path() {
        let diff = concat!(
            "diff --git a/plain.txt b/plain.txt\n",
            "--- a/plain.txt\n",
            "+++ b/plain.txt\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n",
            "--- \"a/caf\\303\\251.txt\"\n",
            "+++ \"b/caf\\303\\251.txt\"\n",
            "@@ -1 +1 @@\n",
            "-alt\n",
            "+neu\n",
            "diff --git broken\n",
            "@@ -1 +1 @@\n",
            "-x\n",
            "+y\n",
        );
        let hunks = parse_diff_hunks(diff.as_bytes());
        let paths: Vec<(&str, bool)> = hunks
            .iter()
            .map(|hunk| (hunk.path.as_str(), hunk.unparsed))
            .collect();
        assert_eq!(
            paths,
            vec![("plain.txt", false), ("café.txt", false), ("", true)]
        );
        assert!(
            hunks
                .iter()
                .all(|hunk| hunk.path != "plain.txt" || !hunk.unparsed),
            "the broken header must not be committed into plain.txt"
        );
    }

    #[test]
    fn a_space_in_the_path_splits_where_both_sides_match() {
        let diff = concat!(
            "diff --git a/x y.txt b/x y.txt\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git a/tabbed y.txt b/tabbed y.txt\n",
            "--- a/tabbed y.txt\t\n",
            "+++ b/tabbed y.txt\t\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git a/x b/y.txt b/x b/y.txt\n",
            "--- a/x b/y.txt\t\n",
            "+++ b/x b/y.txt\t\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git a/old name.txt b/new name.txt\n",
            "similarity index 80%\n",
            "rename from old name.txt\n",
            "rename to new name.txt\n",
            "--- a/old name.txt\t\n",
            "+++ b/new name.txt\t\n",
            "@@ -1 +1 @@\n",
            "-old\n",
            "+new\n",
            "diff --git nonsense\n",
            "--- a/kept name.txt\t\n",
            "@@ -1 +1 @@\n",
            "-x\n",
            "+y\n",
        );
        let hunks = parse_diff_hunks(diff.as_bytes());
        let found: Vec<(&str, &str, bool)> = hunks
            .iter()
            .map(|hunk| (hunk.path.as_str(), hunk.old_path.as_str(), hunk.unparsed))
            .collect();
        assert_eq!(
            found,
            vec![
                ("x y.txt", "x y.txt", false),
                ("tabbed y.txt", "tabbed y.txt", false),
                ("x b/y.txt", "x b/y.txt", false),
                ("new name.txt", "old name.txt", false),
                ("kept name.txt", "", true),
            ]
        );
    }

    #[test]
    fn rename_lines_win_over_an_equal_split_and_a_mode_only_header_still_splits() {
        let diff = concat!(
            "diff --git a/z b/z b/z b/z\n",
            "similarity index 100%\n",
            "rename from z\n",
            "rename to z b/z b/z\n",
            "@@ -1 +1 @@\n",
            "-a\n",
            "+b\n",
            "diff --git a/old name.txt b/new name.txt\n",
            "similarity index 100%\n",
            "rename from old name.txt\n",
            "rename to new name.txt\n",
            "@@ -1 +1 @@\n",
            "-a\n",
            "+b\n",
            "diff --git a/x b/y.txt b/x b/y.txt\n",
            "old mode 100644\n",
            "new mode 100755\n",
            "@@ -1 +1 @@\n",
            "-a\n",
            "+b\n",
        );
        let hunks = parse_diff_hunks(diff.as_bytes());
        let found: Vec<(&str, &str)> = hunks
            .iter()
            .map(|hunk| (hunk.path.as_str(), hunk.old_path.as_str()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("z b/z b/z", "z"),
                ("new name.txt", "old name.txt"),
                ("x b/y.txt", "x b/y.txt"),
            ]
        );
    }

    #[test]
    fn path_fault_and_display_path_name_what_the_runner_cannot_create() {
        assert_eq!(path_fault(b"a\xffb"), Some("non-utf8-path"));
        assert_eq!(path_fault(b"a\tb"), Some("tab-in-path"));
        assert_eq!(path_fault("caf\u{e9}".as_bytes()), None);
        assert_eq!(display_path(b"a\xffb"), "\"a\\377b\"");
        assert_ne!(display_path(b"a\xffb"), display_path(b"a\xfeb"));
        assert_eq!(display_path(b"a\tb"), "\"a\\tb\"");
        assert_eq!(display_path(b"plain"), "plain");
    }

    #[test]
    fn non_utf8_headers_give_one_named_refusal_each_with_distinct_paths() {
        let diff = concat!(
            "diff --git \"a/a\\377b\" \"b/a\\377b\"\n",
            "old mode 100644\n",
            "new mode 100755\n",
            "diff --git \"a/a\\376b\" \"b/a\\376b\"\n",
            "old mode 100644\n",
            "new mode 100755\n",
        );
        let hunks = parse_diff_hunks(diff.as_bytes());
        let found: Vec<(&str, Option<&str>)> = hunks
            .iter()
            .map(|hunk| (hunk.path.as_str(), hunk.fault))
            .collect();
        assert_eq!(
            found,
            vec![
                ("\"a\\377b\"", Some("non-utf8-path")),
                ("\"a\\376b\"", Some("non-utf8-path")),
            ]
        );
        assert!(
            diff_metas(diff.as_bytes()).is_empty(),
            "a refused path is not listed a second time"
        );
    }

    #[test]
    fn metas_take_renames_and_modes_from_the_diff_header() {
        let diff = concat!(
            "diff --git a/d/a.txt b/d/b.txt\n",
            "similarity index 100%\n",
            "rename from d/a.txt\n",
            "rename to d/b.txt\n",
            "diff --git a/p => q.txt b/r => s.txt\n",
            "similarity index 100%\n",
            "rename from p => q.txt\n",
            "rename to r => s.txt\n",
            "diff --git a/rr.sh b/rr2.sh\n",
            "old mode 100644\n",
            "new mode 100755\n",
            "similarity index 100%\n",
            "rename from rr.sh\n",
            "rename to rr2.sh\n",
            "diff --git \"a/we\\\"ird.txt\" \"b/we\\\"ird.txt\"\n",
            "old mode 100644\n",
            "new mode 100755\n",
        );
        let metas = diff_metas(diff.as_bytes());
        let found: Vec<(&str, &str, &str)> = metas
            .iter()
            .map(|meta| {
                (
                    meta["kind"].as_str().unwrap(),
                    meta["old_path"].as_str().unwrap_or(""),
                    meta["path"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                ("renamed", "d/a.txt", "d/b.txt"),
                ("renamed", "p => q.txt", "r => s.txt"),
                ("renamed", "rr.sh", "rr2.sh"),
                ("mode", "", "we\"ird.txt"),
            ]
        );
        assert_eq!(metas[2]["new_mode"], "100755");
    }
}
