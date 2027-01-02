//! Read-only comparisons shared with the Task and Record views.
use crate::error::{Error, Result};
use crate::task::changes::{self, Content, Disk, Entry, New};
use gix::bstr::ByteSlice;
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Compare a Task's base with its current recorded stand.
    #[arg(long, conflicts_with_all = ["records", "revisions"])]
    task: Option<String>,
    /// Compare with the Task's changing worktree instead.
    #[arg(long, requires = "task")]
    worktree: bool,
    /// Compare two saved Revisions, named TASK/NUMBER.
    #[arg(long, num_args = 2, value_names = ["TASK/N", "TASK/M"], conflicts_with_all = ["task", "records"], action = clap::ArgAction::Set)]
    revisions: Vec<String>,
    /// Compare two Record OIDs or unique OID prefixes.
    #[arg(long, num_args = 2, value_names = ["FROM", "TO"], conflicts_with_all = ["task", "revisions"], action = clap::ArgAction::Set)]
    records: Vec<String>,
    /// Print an exact patch for git apply: no heading, full binary contents, and an error instead of a partial patch.
    #[arg(long)]
    patch: bool,
}

struct Comparison {
    repo: gix::Repository,
    from: ObjectId,
    to: ObjectId,
    top: Option<PathBuf>,
    label: String,
}

fn open(dir: &Path) -> Result<gix::Repository> {
    let found = crate::repo::discover::discover(dir)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    crate::repo::open(found.workdir().unwrap_or_else(|| found.git_dir()))
}

fn oid(repo: &gix::Repository, text: &str) -> Result<ObjectId> {
    let prefix = gix::hash::Prefix::from_hex(text).map_err(|_| {
        Error::usage("expected a Record OID or a prefix of at least four characters")
    })?;
    let mut candidates = std::collections::HashSet::new();
    let id = match repo
        .objects
        .lookup_prefix(prefix, Some(&mut candidates))
        .map_err(|e| Error::repository(e.to_string()))?
    {
        Some(Ok(id)) => id,
        None => return Err(Error::preflight("no Record matches that OID")),
        Some(Err(())) => return Err(Error::usage("ambiguous Record OID prefix")),
    };
    repo.find_commit(id)
        .map_err(|_| Error::preflight(format!("{id} is no Record")))?;
    Ok(id)
}

fn revision(text: &str) -> Result<(&str, u64)> {
    let (id, number) = text
        .rsplit_once('/')
        .ok_or_else(|| Error::usage("expected a Revision as TASK/NUMBER"))?;
    let number = number
        .parse::<u64>()
        .map_err(|_| Error::usage("expected a positive Revision number"))?;
    if number == 0 {
        return Err(Error::usage("expected a positive Revision number"));
    }
    Ok((id, number))
}

fn comparison(args: &Args) -> Result<Comparison> {
    let cwd = std::env::current_dir()?;
    let repo = open(&cwd)?;
    if !args.records.is_empty() {
        let from = oid(&repo, &args.records[0])?;
        let to = oid(&repo, &args.records[1])?;
        return Ok(Comparison {
            repo,
            from,
            to,
            top: None,
            label: format!("Record {from} -> Record {to}"),
        });
    }
    if !args.revisions.is_empty() {
        let left = revision(&args.revisions[0])?;
        let right = revision(&args.revisions[1])?;
        let ids = crate::task_storage::store::diff::revisions(&repo, &[left, right])?;
        return Ok(Comparison {
            repo,
            from: ids[0],
            to: ids[1],
            top: None,
            label: format!(
                "Revision {} -> Revision {}",
                args.revisions[0], args.revisions[1]
            ),
        });
    }
    if let Some(id) = &args.task {
        let view = crate::task_storage::store::read::tasks(&cwd)?
            .ok_or_else(|| Error::preflight("run stw init first"))?;
        let prefix = id.to_ascii_uppercase();
        if prefix.is_empty()
            || !prefix
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Err(Error::usage("expected a Task ID or prefix"));
        }
        let found: Vec<_> = view
            .tasks
            .iter()
            .filter(|task| task.id.starts_with(&prefix))
            .collect();
        let task = match found.as_slice() {
            [task] => *task,
            [] => return Err(Error::preflight("no Task matches that ID")),
            many => {
                return Err(Error::usage(format!(
                    "ambiguous Task ID: {}",
                    many.iter()
                        .map(|t| t.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )))
            }
        };
        let from = task
            .base
            .ok_or_else(|| Error::preflight("Task base is not available"))?;
        if args.worktree {
            let top = task
                .worktree
                .as_ref()
                .ok_or_else(|| Error::preflight("Task has no available worktree"))?
                .canonicalize()?;
            let repo = open(&top)?;
            let to = repo.head_id()?.detach();
            return Ok(Comparison {
                repo,
                from,
                to,
                top: Some(top),
                label: format!("Task {} base -> Worktree (changing)", task.id),
            });
        }
        let to = task
            .recorded
            .ok_or_else(|| Error::preflight("Task recorded stand is not available"))?;
        return Ok(Comparison {
            repo,
            from,
            to,
            top: None,
            label: format!("Task {} base -> recorded stand", task.id),
        });
    }
    let top = repo
        .workdir()
        .ok_or_else(|| Error::preflight("this repository has no worktree"))?
        .canonicalize()?;
    let head = repo.head_id()?.detach();
    Ok(Comparison {
        repo,
        from: head,
        to: head,
        top: Some(top),
        label: format!("Record {head} -> Worktree (changing)"),
    })
}

fn require_registered_worktree(repo: &gix::Repository, top: &Path) -> Result<()> {
    let registered = crate::repo::worktrees::scan(repo)?;
    let same = |path: &Path| path.canonicalize().is_ok_and(|path| path == top);
    if registered.main_dir.as_deref().is_some_and(same)
        || registered.linked.iter().any(|worktree| same(&worktree.dir))
    {
        Ok(())
    } else {
        Err(Error::preflight(
            "worktree is not registered in this repository",
        ))
    }
}

pub(crate) fn run(args: Args) -> Result<u8> {
    let cmp = comparison(&args)?;
    if let Some(top) = &cmp.top {
        require_registered_worktree(&cmp.repo, top)?;
    }
    let before = cmp.repo.find_commit(cmp.from)?.tree()?;
    let after = cmp.repo.find_commit(cmp.to)?.tree()?;
    let entries = changes::between(
        &cmp.repo,
        &before,
        &after,
        cmp.top.as_deref(),
        Instant::now() + Duration::from_secs(30),
    )?;
    let mut disk = cmp
        .top
        .as_deref()
        .map(|path| Disk::new(&cmp.repo, path))
        .transpose()?;
    let mut out = Vec::new();
    if !args.patch {
        writeln!(&mut out, "{}", cmp.label)?;
    }
    if let Some(top) = &cmp.top {
        let deadline = Instant::now() + Duration::from_secs(30);
        for path in changes::nested(&cmp.repo, &after, top, deadline)? {
            let name = changes::quoted(&path);
            if args.patch {
                return Err(Error::preflight(format!(
                    "{name}: a nested repository cannot be included in a patch"
                )));
            }
            writeln!(&mut out, "{name}: nested repository, not compared")?;
        }
    }
    for entry in &entries {
        match changes::full_contents(&cmp.repo, entry, disk.as_mut())? {
            None if args.patch => {
                return Err(Error::preflight(format!(
                    "{}: secret content cannot be included in a patch",
                    changes::quoted(&entry.path)
                )))
            }
            None => writeln!(&mut out, "{}: content hidden", changes::quoted(&entry.path))?,
            Some((old, new)) => render(&cmp.repo, entry, old, new, args.patch, &mut out)?,
        }
    }
    // As the print macros of the crate: a reader that has gone ends the output, not in an error.
    match std::io::stdout().write_all(&out) {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => return Err(error.into()),
        _ => {}
    }
    Ok(0)
}

fn bytes(content: Content) -> Option<Vec<u8>> {
    match content {
        Content::Absent => Some(Vec::new()),
        Content::File(data) | Content::Link(data) => Some(data),
        Content::Submodule(Some(id)) => Some(format!("Subproject commit {id}\n").into_bytes()),
        Content::Submodule(None) | Content::TooLarge | Content::Filtered => None,
    }
}

fn render(
    repo: &gix::Repository,
    entry: &Entry,
    old: Content,
    new: Content,
    patch: bool,
    out: &mut Vec<u8>,
) -> Result<()> {
    let path = entry.path.as_bstr();
    let old_path = entry.old_path.as_ref().map_or(path, |path| path.as_bstr());
    let old_kind = entry.old.map(|(kind, _)| kind);
    let new_kind = match entry.new {
        New::Gone => None,
        New::Object(kind, _) | New::Disk(kind) => Some(kind),
    };
    let old = bytes(old);
    let new = bytes(new);
    let (Some(old), Some(new)) = (old, new) else {
        if patch {
            return Err(Error::preflight(format!(
                "{}: content is unavailable for a complete patch",
                changes::quoted(&entry.path)
            )));
        }
        writeln!(out, "{}: content unavailable", changes::quoted(&entry.path))?;
        return Ok(());
    };
    // Git represents a file-type change as a deletion followed by an addition.
    // An executable-bit change remains a single file change.
    let category = |kind| match kind {
        EntryKind::Blob | EntryKind::BlobExecutable => 0,
        EntryKind::Link => 1,
        EntryKind::Commit => 2,
        EntryKind::Tree => 3,
    };
    if matches!((old_kind, new_kind), (Some(a), Some(b)) if category(a) != category(b)) {
        let removed = Entry {
            path: entry.old_path.clone().unwrap_or_else(|| entry.path.clone()),
            old_path: None,
            similarity: None,
            old: entry.old,
            new: New::Gone,
            committed: entry.committed,
            unsaved: entry.unsaved,
            untracked: entry.untracked,
        };
        let added = Entry {
            path: entry.path.clone(),
            old_path: None,
            similarity: None,
            old: None,
            new: entry.new,
            committed: entry.committed,
            unsaved: entry.unsaved,
            untracked: entry.untracked,
        };
        render(
            repo,
            &removed,
            Content::File(old),
            Content::Absent,
            patch,
            out,
        )?;
        render(
            repo,
            &added,
            Content::Absent,
            Content::File(new),
            patch,
            out,
        )?;
        return Ok(());
    }
    // The viewer also lists an unsaved checkout that was restored to the base. It is not a net diff.
    if old == new && old_kind == new_kind && entry.similarity.is_none() {
        return Ok(());
    }
    let a = crate::patch_id::quote_path(b"a/", old_path);
    let b = crate::patch_id::quote_path(b"b/", path);
    out.extend_from_slice(b"diff --git ");
    out.extend_from_slice(&a);
    out.push(b' ');
    out.extend_from_slice(&b);
    out.push(b'\n');
    match (old_kind, new_kind) {
        (None, Some(kind)) => writeln!(out, "new file mode {}", crate::patch_id::mode_str(kind))?,
        (Some(kind), None) => {
            writeln!(out, "deleted file mode {}", crate::patch_id::mode_str(kind))?
        }
        (Some(a), Some(b)) if a != b => {
            writeln!(out, "old mode {}", crate::patch_id::mode_str(a))?;
            writeln!(out, "new mode {}", crate::patch_id::mode_str(b))?;
        }
        _ => {}
    }
    if let Some(similarity) = entry.similarity {
        writeln!(out, "similarity index {similarity}%")?;
        out.extend_from_slice(b"rename from ");
        out.extend_from_slice(&crate::patch_id::quote_path(b"", old_path));
        out.push(b'\n');
        out.extend_from_slice(b"rename to ");
        out.extend_from_slice(&crate::patch_id::quote_path(b"", path));
        out.push(b'\n');
    }
    if old == new {
        return Ok(());
    }
    if crate::patch_id::is_binary(&old) || crate::patch_id::is_binary(&new) {
        if !patch {
            writeln!(out, "Binary files differ")?;
            return Ok(());
        }
        let hash = |kind: Option<EntryKind>, data: &[u8]| -> Result<String> {
            if kind.is_none() {
                return Ok("0".repeat(40));
            }
            Ok(
                gix::objs::compute_hash(repo.object_hash(), gix::object::Kind::Blob, data)?
                    .to_string(),
            )
        };
        writeln!(
            out,
            "index {}..{}",
            hash(old_kind, &old)?,
            hash(new_kind, &new)?
        )?;
        out.extend_from_slice(b"GIT binary patch\n");
        binary_literal(out, &new)?;
        binary_literal(out, &old)?;
        return Ok(());
    }
    let hunks = crate::patch_id::unified(&old, &new);
    if hunks.is_empty() {
        return Ok(());
    }
    out.extend_from_slice(b"--- ");
    out.extend_from_slice(if old_kind.is_some() { &a } else { b"/dev/null" });
    out.push(b'\n');
    out.extend_from_slice(b"+++ ");
    out.extend_from_slice(if new_kind.is_some() { &b } else { b"/dev/null" });
    out.push(b'\n');
    for hunk in hunks {
        let old_count = hunk.lines.iter().filter(|(sign, _)| *sign != b'+').count();
        let new_count = hunk.lines.iter().filter(|(sign, _)| *sign != b'-').count();
        writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            hunk.old_start + u32::from(old_count > 0),
            old_count,
            hunk.new_start + u32::from(new_count > 0),
            new_count
        )?;
        for (sign, line) in hunk.lines {
            out.push(sign);
            out.extend_from_slice(line);
            if !line.ends_with(b"\n") {
                out.extend_from_slice(b"\n\\ No newline at end of file\n");
            }
        }
    }
    Ok(())
}

fn binary_literal(out: &mut Vec<u8>, data: &[u8]) -> Result<()> {
    const ALPHABET: &[u8; 85] =
        b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$%&()*+-;<=>?@^_`{|}~";
    let mut compressor =
        gix::zlib::stream::deflate::Write::new(Vec::new(), gix::zlib::Compression::DEFAULT);
    compressor.write_all(data)?;
    compressor.flush()?;
    let compressed = compressor.into_inner();
    writeln!(out, "literal {}", data.len())?;
    for chunk in compressed.chunks(52) {
        out.push(if chunk.len() <= 26 {
            b'A' + chunk.len() as u8 - 1
        } else {
            b'a' + chunk.len() as u8 - 27
        });
        for group in chunk.chunks(4) {
            let mut raw = [0; 4];
            raw[..group.len()].copy_from_slice(group);
            let mut value = u32::from_be_bytes(raw);
            let mut encoded = [0; 5];
            for i in (0..5).rev() {
                encoded[i] = ALPHABET[(value % 85) as usize];
                value /= 85;
            }
            out.extend_from_slice(&encoded);
        }
        out.push(b'\n');
    }
    out.push(b'\n');
    Ok(())
}
