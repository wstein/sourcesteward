//! The n-way text merge of a conflict, its marker view and the check of an edited view (`stw::conflicts::text`).
//! No command calls it yet. With two sides, `gix-merge` and `git merge-file` are the oracle.
use std::process::Command;
use std::time::Instant;

use proptest::prelude::*;
use stw::conflicts::text::{Document, Refused, Side};
use stw::conflicts::Merge;

fn merge_of(terms: &[&[u8]]) -> Document {
    let names = ["ours", "base", "theirs", "base2", "more"];
    let sides = terms
        .iter()
        .enumerate()
        .map(|(i, text)| Side {
            label: names[i % names.len()].to_string(),
            text: text.to_vec(),
        })
        .collect();
    Document::merge(&Merge::new(sides).unwrap())
}

fn docs(terms: &[&str]) -> Document {
    merge_of(&terms.iter().map(|t| t.as_bytes()).collect::<Vec<_>>())
}

fn view(doc: &Document) -> String {
    String::from_utf8(doc.render()).unwrap()
}

/// The view with block `index` (from 0) replaced by `with`.
fn replace(doc: &Document, index: usize, with: &str) -> String {
    let text = view(doc);
    let marker = |c: char| c.to_string().repeat(doc.marker_width()) + " STW ";
    let total = doc.blocks().count();
    let from = text
        .find(&format!("{}conflict {} of {total}", marker('<'), index + 1))
        .unwrap();
    let end = format!("{}end {} of {total}", marker('>'), index + 1);
    let to = from + text[from..].find(&end).unwrap() + end.len();
    let to = to + text[to..].find('\n').unwrap() + 1;
    format!("{}{with}{}", &text[..from], &text[to..])
}

#[test]
fn changes_apart_merge_and_competing_insertions_conflict() {
    let clean = docs(&["A\nkeep\nb\n", "a\nkeep\nb\n", "a\nkeep\nB\n"]);
    assert_eq!(clean.blocks().count(), 0);
    assert_eq!(clean.render(), b"A\nkeep\nB\n");
    let both = docs(&[
        "top\nleft\nbottom\n",
        "top\nbottom\n",
        "top\nright\nbottom\n",
    ]);
    assert_eq!(both.blocks().count(), 1);
    let same = docs(&["top\nnew\n", "top\nold\n", "top\nnew\n"]);
    assert_eq!(same.render(), b"top\nnew\n");
}

#[test]
fn five_sides_give_one_flat_block() {
    let doc = docs(&[
        "top\nupstream\nbottom\n",
        "top\nbase\nbottom\n",
        "top\nc2\nbottom\n",
        "top\nc3\nbottom\n",
        "top\nc4\nbottom\n",
    ]);
    assert_eq!(doc.blocks().count(), 1);
    let text = view(&doc);
    assert!(
        text.starts_with("top\n<<<<<<< STW conflict 1 of 1\n"),
        "{text}"
    );
    assert!(text.ends_with(">>>>>>> STW end 1 of 1\nbottom\n"), "{text}");
    for side in ["upstream", "base", "c2", "c3", "c4"] {
        assert!(text.contains(side), "{side}: {text}");
    }
}

#[test]
fn every_block_is_reduced_on_its_own() {
    // five sides; in the first gap one removed and added pair cancels, in the second nothing does
    let doc = docs(&[
        "a\nkeep\nv\n",
        "o\nkeep\nw\n",
        "b\nkeep\nx\n",
        "b\nkeep\ny\n",
        "c\nkeep\nz\n",
    ]);
    let sizes: Vec<_> = doc.blocks().map(|b| b.terms.terms().len()).collect();
    assert_eq!(sizes, [3, 5]);
    let sources: Vec<_> = doc.blocks().map(|b| b.source_indices.clone()).collect();
    assert_eq!(sources, [vec![0, 1, 4], vec![0, 1, 2, 3, 4]]);
}

#[test]
fn the_view_shows_one_side_in_full_and_each_step_once() {
    let doc = docs(&[
        "top\none\nshared\nend\n",
        "top\nzero\nshared\nend\n",
        "top\ntwo\nshared\nend\n",
    ]);
    let want = "top\n\
<<<<<<< STW conflict 1 of 1\n\
+++++++ STW side 1 (ours)\n\
one\n\
%%%%%%% STW diff 2 (base) to 3 (theirs)\n\
-zero\n\
+two\n\
>>>>>>> STW end 1 of 1\n\
shared\nend\n";
    assert_eq!(view(&doc), want);
    assert_eq!(view(&doc).matches("two").count(), 1);
}

#[test]
fn a_block_left_as_it_was_is_named_as_open() {
    let term = |prefix: &str| {
        (0..5)
            .map(|i| format!("sep{i}\n{prefix}{i}\n"))
            .collect::<String>()
            + "end\n"
    };
    let (a, b, c) = (term("o"), term("b"), term("t"));
    let doc = docs(&[&a, &b, &c]);
    assert_eq!(doc.blocks().count(), 5);
    let edited = replace(&doc, 1, "chosen1\n");
    assert_eq!(
        doc.read_back(edited.as_bytes()),
        Err(Refused::Open(vec![0, 2, 3, 4]))
    );
    assert_eq!(
        doc.read_back(&doc.render()),
        Err(Refused::Open(vec![0, 1, 2, 3, 4]))
    );
    let all = "sep0\nx\nsep1\nsep2\nsep3\nx\nx\nsep4\nx\nend\n";
    assert_eq!(doc.read_back(all.as_bytes()), Ok(all.as_bytes().to_vec()));
}

#[test]
fn changed_context_and_damaged_markers_are_refused() {
    let doc = docs(&[
        "start\nleft\nend\n",
        "start\nbase\nend\n",
        "start\nright\nend\n",
    ]);
    let text = view(&doc);
    let w = |c: &str| c.repeat(7);
    for (from, to) in [
        ("start", "changed"),
        ("end\n", "End\n"),
        ("STW conflict", "STW changed"),
        ("left", "modified"),
        (&w("<") as &str, "<<<"),
        (&w("%"), ""),
        (&(w(">") + " STW end 1 of 1\n") as &str, ""),
    ] {
        let edited = text.replacen(from, to, 1);
        assert_ne!(edited, text, "{from}");
        assert_eq!(
            doc.read_back(edited.as_bytes()),
            Err(Refused::Mismatch),
            "{from} -> {to}: {edited}"
        );
    }
    // context that is missing or has text before the first or after the last line
    for edited in ["chosen\nend\n", "x\nstart\nc\nend\n", "start\nc\nend\nx\n"] {
        assert_eq!(doc.read_back(edited.as_bytes()), Err(Refused::Mismatch));
    }
    // a marker of the user's own
    let own = "start\n>>>>>>> mine\nend\n";
    assert_eq!(doc.read_back(own.as_bytes()), Err(Refused::Mismatch));
    let chosen = b"start\nchosen\n- STW is a word\nend\n";
    assert_eq!(doc.read_back(chosen), Ok(chosen.to_vec()));
}

#[test]
fn moved_and_doubled_blocks_are_refused() {
    let doc = docs(&[
        "left1\nsep\nleft2\n",
        "base1\nsep\nbase2\n",
        "right1\nsep\nright2\n",
    ]);
    let original = view(&doc);
    let (first, second) = original.split_once("sep\n").unwrap();
    for edited in [
        format!("{second}sep\n{first}"),
        format!("{first}sep\n{first}"),
        format!("{first}{first}sep\n{second}"),
        format!("{first}sep\n{second}{second}"),
    ] {
        assert_eq!(
            doc.read_back(edited.as_bytes()),
            Err(Refused::Mismatch),
            "{edited}"
        );
    }
    // a resolution may hold the context line: the whole text is the answer
    let edited = b"one\nsep\ntwo\nsep\nthree\n";
    assert_eq!(doc.read_back(edited), Ok(edited.to_vec()));
}

#[test]
fn marker_like_content_gets_longer_markers_and_a_missing_line_end_is_named() {
    let doc = docs(&[
        "<<<<<<< literal\nleft\n%%%%%%% literal\n",
        "<<<<<<< literal\nbase\n%%%%%%% literal\n",
        "<<<<<<< literal\nright\n%%%%%%% literal\n",
    ]);
    assert_eq!(doc.marker_width(), 11);
    assert_eq!(doc.read_back(&doc.render()), Err(Refused::Open(vec![0])));
    let kept = "<<<<<<< literal\nchosen\n%%%%%%% literal\n";
    assert_eq!(doc.read_back(kept.as_bytes()), Ok(kept.as_bytes().to_vec()));

    // a line of a side that reads like a label stays allowed in a resolution
    let quoted = docs(&[
        "<< STW end of it\nl\n",
        "<< STW end of it\nb\n",
        "<< STW end of it\nr\n",
    ]);
    let kept = b"<< STW end of it\nchosen\n";
    assert_eq!(quoted.read_back(kept), Ok(kept.to_vec()));

    let open_end = docs(&["left", "base", "right"]);
    let text = view(&open_end);
    assert!(
        text.contains("STW side 1 (ours) [no newline at end]\nleft\n"),
        "{text}"
    );
    assert!(
        text.contains("to 3 (theirs) [no newline at end]\n-base\n+right\n"),
        "{text}"
    );
    assert_eq!(open_end.read_back(b"chosen"), Ok(b"chosen".to_vec()));
}

#[test]
fn an_emptied_block_and_an_emptied_file_are_resolutions() {
    let doc = docs(&[
        "left\nsep\nleft2\n",
        "base\nsep\nbase2\n",
        "right\nsep\nright2\n",
    ]);
    let first = replace(&doc, 0, "");
    assert_eq!(doc.read_back(first.as_bytes()), Err(Refused::Open(vec![1])));
    assert_eq!(doc.read_back(b"sep\n"), Ok(b"sep\n".to_vec()));
    let whole = docs(&["left\n", "base\n", "right\n"]);
    assert_eq!(whole.read_back(b""), Ok(Vec::new()));
}

#[test]
fn a_crlf_file_gets_crlf_markers() {
    let doc = docs(&[
        "top\r\nleft\r\nend\r\n",
        "top\r\nbase\r\nend\r\n",
        "top\r\nright\r\nend\r\n",
    ]);
    let text = view(&doc);
    assert_eq!(
        text.matches('\n').count(),
        text.matches("\r\n").count(),
        "{text:?}"
    );
    assert_eq!(doc.read_back(&doc.render()), Err(Refused::Open(vec![0])));
    let chosen = b"top\r\nchosen\r\nend\r\n";
    assert_eq!(doc.read_back(chosen), Ok(chosen.to_vec()));
    // another line end in the context is another context
    let unix = b"top\nchosen\nend\n";
    assert_eq!(doc.read_back(unix), Err(Refused::Mismatch));
}

/// The result of `gix-merge` for two sides: the merged bytes and whether it is clean.
fn gix_merge(terms: [&[u8]; 3]) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let resolution = gix::merge::blob::builtin_driver::text(
        &mut out,
        &mut gix::diff::blob::InternedInput::default(),
        Default::default(),
        terms[0],
        terms[1],
        terms[2],
        gix::merge::blob::builtin_driver::text::Options {
            diff_algorithm: gix::diff::blob::Algorithm::Histogram,
            conflict: Default::default(),
        },
    );
    (out, resolution == gix::merge::blob::Resolution::Complete)
}

fn git_merge_file(terms: [&[u8]; 3]) -> (Vec<u8>, bool) {
    let dir = crate::common::tempdir();
    for (name, text) in ["ours", "base", "theirs"].iter().zip(terms) {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let out = Command::new("git")
        .current_dir(dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["merge-file", "-p", "ours", "base", "theirs"])
        .output()
        .unwrap();
    let code = out.status.code().unwrap();
    assert!((0..128).contains(&code), "{out:?}");
    (out.stdout, code == 0)
}

fn assert_as_git(terms: [&[u8]; 3]) {
    let doc = merge_of(&terms);
    let clean = doc.blocks().count() == 0;
    for (name, (merged, their_clean)) in [
        ("gix-merge", gix_merge(terms)),
        ("git merge-file", git_merge_file(terms)),
    ] {
        let shown: Vec<_> = terms.map(String::from_utf8_lossy).into();
        assert_eq!(clean, their_clean, "{name}: {shown:?}");
        if clean {
            assert_eq!(doc.render(), merged, "{name}: {shown:?}");
        }
    }
}

#[test]
fn with_two_sides_the_outcome_is_that_of_gix_merge_and_git() {
    for terms in [
        ["A\nkeep\nb\n", "a\nkeep\nb\n", "a\nkeep\nB\n"],
        ["top\nleft\nend\n", "top\nbase\nend\n", "top\nright\nend\n"],
        ["same\n", "base\n", "same\n"],
        ["a\nnew\nb\nc\n", "a\nb\nc\n", "a\nb\nC\n"],
        ["A\nb\n", "a\nb\n", "a\nB\n"],
        ["a\nb", "a\nb", "a\nB"],
        ["a\r\nB\r\n", "a\r\nb\r\n", "a\r\nb\r\nc\r\n"],
        ["", "a\n", "a\n"],
    ] {
        assert_as_git(terms.map(str::as_bytes));
    }
}

/// An edit of a file of distinct lines: keep, delete, replace or add after each line.
fn edited(lines: usize, edits: &[u8], side: char) -> String {
    let mut out = String::new();
    for i in 0..lines {
        match edits[i % edits.len()] {
            1 => {}
            2 => out += &format!("{side}{i}\n"),
            3 => out += &format!("line {i}\n{side}+{i}\n"),
            _ => out += &format!("line {i}\n"),
        }
    }
    out
}

/// Mostly unchanged, so that clean merges are as frequent as conflicts.
fn edits() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![5 => Just(0u8), 1 => 1u8..4], 1..40)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn random_edits_of_distinct_lines_merge_as_git(
        length in 1usize..30, ours in edits(), theirs in edits()
    ) {
        let base: String = (0..length).map(|i| format!("line {i}\n")).collect();
        let ours = edited(length, &ours, 'o');
        let theirs = edited(length, &theirs, 't');
        assert_as_git([ours.as_bytes(), base.as_bytes(), theirs.as_bytes()]);
    }

    /// Few distinct lines, empty ones and marker characters among them, three to five sides.
    #[test]
    fn a_random_view_is_read_back_as_all_open(
        sides in prop::collection::vec(
            prop::collection::vec(
                prop_oneof![Just(""), Just("a"), Just("b"), Just("<<<<<<<< x"), Just("%% y")], 0..8),
            5),
        three in any::<bool>(), last_end in any::<bool>()
    ) {
        let mut texts: Vec<String> = sides
            .iter()
            .map(|lines| lines.iter().map(|l| format!("{l}\n")).collect())
            .collect();
        texts.truncate(if three { 3 } else { 5 });
        if !last_end {
            texts[0].pop();
        }
        let terms: Vec<&[u8]> = texts.iter().map(String::as_bytes).collect();
        let doc = merge_of(&terms);
        let total = doc.blocks().count();
        let text = doc.render();
        prop_assert_eq!(
            String::from_utf8_lossy(&text).matches(" STW conflict ").count(), total);
        if total == 0 {
            prop_assert_eq!(doc.read_back(&text), Ok(text));
        } else {
            prop_assert_eq!(doc.read_back(&text), Err(Refused::Open((0..total).collect())));
        }
    }
}

#[test]
fn a_very_large_file_with_many_blocks_is_merged_and_read_back_fast() {
    let lines = 200_000;
    let side = |mark: char| -> String {
        (0..lines)
            .map(|i| match i % 100 {
                0 => format!("{mark}{i}\n"),
                _ => "the same line again and again\n".to_string(),
            })
            .collect()
    };
    let (ours, base, theirs) = (side('o'), side('b'), side('t'));
    let started = Instant::now();
    let doc = docs(&[&ours, &base, &theirs]);
    let merged = started.elapsed();
    let text = doc.render();
    let rendered = started.elapsed();
    let total = doc.blocks().count();
    assert_eq!(total, lines / 100);
    assert_eq!(
        doc.read_back(&text),
        Err(Refused::Open((0..total).collect()))
    );
    assert!(doc.read_back(ours.as_bytes()).is_ok());
    let done = started.elapsed();
    println!("large file: merge {merged:?}, view {rendered:?}, two read backs {done:?}");
    assert!(done.as_secs() < 60, "{done:?}");
}
