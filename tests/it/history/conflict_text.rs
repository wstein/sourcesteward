//! The n-way text merge of a conflict, its marker view and the check of an edited view (`stw::conflicts::text`).
//! No command calls it yet. With two sides, `gix-merge` and `git merge-file` are the oracle.
use std::process::Command;
use std::time::Instant;

use proptest::prelude::*;
use stw::conflicts::text::{Document, Refused, Side};
use stw::conflicts::Merge;

fn merge_of(terms: &[&[u8]]) -> Document {
    let names = ["ours", "base", "theirs", "base2", "more", "base3", "last"];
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
fn what_is_left_of_a_marker_is_refused_wherever_it_stands() {
    let doc = docs(&[
        "start\nleft\nend\n",
        "start\nbase\nend\n",
        "start\nright\nend\n",
    ]);
    for line in [
        "<<< STW end 1 of 1",
        "    <<<<<<< STW conflict 1 of 1",
        "> >>>>>>> STW end 1 of 1",
        "<<<<<<<",
    ] {
        let edited = format!("start\n{line}\nend\n");
        assert_eq!(
            doc.read_back(edited.as_bytes()),
            Err(Refused::Mismatch),
            "{line}"
        );
    }
    // the whole view indented by an editor, markers included
    let shifted = view(&doc)
        .lines()
        .skip(1)
        .take_while(|line| *line != "end")
        .map(|line| format!("  {line}\n"))
        .collect::<String>();
    let edited = format!("start\n{shifted}end\n");
    assert_eq!(doc.read_back(edited.as_bytes()), Err(Refused::Mismatch));
    // a line that a side holds is not a marker, also when it is shortened or long
    let held = "<< STW end of it";
    let long = "%".repeat(200);
    let held_doc = docs(&[&format!("a\n{held}\n{long}\nl\n"), "a\nb\n", "a\nr\n"]);
    assert_eq!(held_doc.marker_width(), 64);
    let kept = format!("a\n{held}\n{long}\nchosen\n");
    assert_eq!(held_doc.read_back(kept.as_bytes()), Ok(kept.clone().into()));
    assert!(held_doc.render().len() < 2_000);
}

#[test]
fn the_context_around_blocks_has_to_stand_to_both_ends() {
    let middle = docs(&[
        "start\nleft\nend\n",
        "start\nbase\nend\n",
        "start\nright\nend\n",
    ]);
    // the last context ends the file, also when the resolution holds its line
    let edited = b"start\nc\nend\nmore\nend\n";
    assert_eq!(middle.read_back(edited), Ok(edited.to_vec()));
    let after = b"start\nc\nend\nx\n";
    assert_eq!(middle.read_back(after), Err(Refused::Mismatch));
    // a view that ends in a block ends there
    let last = docs(&["top\nleft\n", "top\nbase\n", "top\nright\n"]);
    let trailing = format!("{}x\n", view(&last));
    assert_eq!(last.read_back(trailing.as_bytes()), Err(Refused::Mismatch));
}

#[test]
fn a_line_end_that_an_editor_adds_at_the_end_is_taken_off() {
    for (end, eol) in [("end", "\n"), ("end", "\r\n")] {
        let doc = docs(&[
            &format!("s{eol}l{eol}{end}"),
            &format!("s{eol}b{eol}{end}"),
            &format!("s{eol}r{eol}{end}"),
        ]);
        let chosen = format!("s{eol}c{eol}{end}");
        assert_eq!(
            doc.read_back(format!("{chosen}{eol}").as_bytes()),
            Ok(chosen.clone().into())
        );
        assert_eq!(
            doc.read_back(format!("{chosen}{eol}{eol}").as_bytes()),
            Err(Refused::Mismatch)
        );
    }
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

/// One item per line, `_` for a blank line.
fn rows(items: &str) -> String {
    items
        .split(' ')
        .map(|item| format!("{}\n", if item == "_" { "" } else { item }))
        .collect()
}

#[test]
fn a_line_that_both_sides_add_is_not_doubled() {
    for terms in [
        ["25 10 _ _", "10 _", "10 _ _"],
        ["23 } }", "} } 23 }", "} } 23 } }"],
    ] {
        let terms = terms.map(rows);
        assert_as_git([&terms[0], &terms[1], &terms[2]].map(|t| t.as_bytes()));
    }
}

#[test]
fn a_line_that_is_only_context_of_a_later_step_does_not_get_into_the_result() {
    let terms = ["} 36", "} 36 _", "} 36", "} } 36", "3 } } 36"].map(rows);
    let doc = docs(&terms.each_ref().map(String::as_str));
    // both orders of git give "3 } 36"
    if doc.blocks().count() == 0 {
        assert_eq!(view(&doc), rows("3 } 36"));
    }
}

#[test]
fn a_gap_that_only_alignment_would_resolve_stays_open_next_to_a_block() {
    let step = ["} 36", "} 36 _", "} 36", "} } 36", "3 } } 36"];
    let conflict = ["x", "y", "z", "y", "y"];
    let terms: Vec<String> = step
        .iter()
        .zip(conflict)
        .map(|(a, b)| rows(a) + "s1\ns2\n" + &rows(b))
        .collect();
    let doc = docs(&terms.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(doc.blocks().count() > 0);
    let text = view(&doc);
    assert!(!text.starts_with(&rows("3 } } 36")), "{text}");
}

/// One order of the steps gives what the alignment gives, the other one does not.
#[test]
fn steps_that_end_differently_in_the_other_order_stay_open() {
    let terms = ["3 }", "}", "} a", "} a", "} b"].map(rows);
    let doc = docs(&terms.each_ref().map(String::as_str));
    assert!(doc.blocks().count() > 0, "{}", view(&doc));
}

/// The first lines cancel in the formula, but one order of the steps leaves a blank line there: beside a block that
/// gap is a block too.
#[test]
fn a_gap_that_cancels_is_open_beside_a_block() {
    let terms: Vec<String> = ["", "", "\n", "\n", ""]
        .iter()
        .enumerate()
        .map(|(i, first)| format!("{first}s1\ns2\nc{i}\n"))
        .collect();
    let doc = docs(&terms.iter().map(String::as_str).collect::<Vec<_>>());
    for right in ["s1\ns2\nsolved\n", "\ns1\ns2\nsolved\n"] {
        assert!(doc.read_back(right.as_bytes()).is_ok(), "{}", view(&doc));
    }
}

/// A fixed generator: the cases are the same on every run and their number is known.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    /// Lines that repeat, as closing braces and blank lines do in code.
    fn line(&mut self) -> &'static str {
        ["a\n", "b\n", "}\n", "\n", "3\n", "36\n"][self.below(6)]
    }

    fn file(&mut self) -> Vec<&'static str> {
        (0..self.below(9)).map(|_| self.line()).collect()
    }

    /// Up to three lines of `base` added, removed or replaced.
    fn edit(&mut self, base: &[&'static str]) -> Vec<&'static str> {
        let mut out = base.to_vec();
        for _ in 0..self.below(4) {
            let at = self.below(out.len() + 1);
            match self.below(3) {
                0 => out.insert(at, self.line()),
                1 if at < out.len() => drop(out.remove(at)),
                _ if at < out.len() => out[at] = self.line(),
                _ => out.push(self.line()),
            }
        }
        out
    }
}

#[test]
fn repeated_lines_never_merge_cleanly_to_another_result_than_git() {
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let (mut clean, mut agreed) = (0, 0);
    for _ in 0..10_000 {
        let base = random.file();
        let terms = [random.edit(&base), base.clone(), random.edit(&base)].map(|t| t.concat());
        let terms = terms.each_ref().map(String::as_bytes);
        let doc = merge_of(&terms);
        if doc.blocks().count() == 0 {
            clean += 1;
            let merged = doc.render();
            let shown = terms.map(String::from_utf8_lossy);
            assert_eq!(
                gix_merge(terms),
                (merged.clone(), true),
                "gix-merge: {shown:?}"
            );
            // `git merge-file` diffs with Myers and may leave a conflict here; where it is clean it must agree
            let (theirs, theirs_clean) = git_merge_file(terms);
            if theirs_clean {
                agreed += 1;
                assert_eq!(merged, theirs, "git merge-file: {shown:?}");
            }
        }
    }
    assert!(clean > 3_000 && agreed > 3_000, "{clean} {agreed}");
}

#[test]
fn two_steps_never_merge_cleanly_against_both_orders_of_git() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut compared, mut clean) = (0, 0);
    for _ in 0..10_000 {
        let r0 = random.file();
        let a0 = random.edit(&r0);
        let a1 = random.edit(&r0);
        let r1 = if random.below(2) == 0 {
            a1.clone()
        } else {
            random.edit(&r0)
        };
        let a2 = random.edit(&r1);
        let terms = [a0, r0, a1, r1, a2].map(|t| t.concat());
        let t = terms.each_ref().map(String::as_bytes);
        let doc = merge_of(&t);
        if doc.blocks().count() != 0 {
            continue;
        }
        clean += 1;
        // one step after the other, in both orders
        let both = |merge: fn([&[u8]; 3]) -> (Vec<u8>, bool)| {
            [[1, 2, 3, 4], [3, 4, 1, 2]].map(|[base, first, then_base, then]| {
                let (middle, ok) = merge([t[0], t[base], t[first]]);
                let (end, ok_too) = merge([&middle, t[then_base], t[then]]);
                (ok && ok_too).then_some(end)
            })
        };
        // git itself is asked for a part of the cases, a process each
        let oracles: &[fn([&[u8]; 3]) -> (Vec<u8>, bool)] = if clean % 8 == 0 {
            &[gix_merge, git_merge_file]
        } else {
            &[gix_merge]
        };
        for merge in oracles {
            if let [Some(one), Some(other)] = both(*merge) {
                if one == other {
                    compared += 1;
                    let shown = t.map(String::from_utf8_lossy);
                    assert_eq!(doc.render(), one, "{shown:?}");
                }
            }
        }
    }
    assert!(compared > 500, "{compared} of {clean}");
}

/// Several steps with repeated lines, and apart from them a block: the lines that stay fixed beside the block are
/// those of the right solution, else that solution is refused.
#[test]
fn the_context_beside_a_block_accepts_the_right_solution() {
    let mut random = Random(0x6a09_e667_f3bc_c909);
    let names = ["c0\n", "c1\n", "c2\n", "c3\n", "c4\n", "c5\n", "c6\n"];
    let mut checked = 0;
    for case in 0..6_000 {
        let steps = 2 + case % 2;
        let r0 = random.file();
        let mut parts = vec![random.edit(&r0).concat()];
        let mut last = r0.clone();
        for step in 0..steps {
            let base = if step > 0 && random.below(2) == 0 {
                random.edit(&r0)
            } else {
                last.clone()
            };
            last = random.edit(&base);
            parts.push(base.concat());
            parts.push(last.concat());
        }
        // the right result of these lines: what every order of the steps gives
        let orders: &[&[usize]] = match steps {
            2 => &[&[0, 1], &[1, 0]],
            _ => &[
                &[0, 1, 2],
                &[0, 2, 1],
                &[1, 0, 2],
                &[1, 2, 0],
                &[2, 0, 1],
                &[2, 1, 0],
            ],
        };
        let results: Vec<_> = orders
            .iter()
            .map(|order| {
                order
                    .iter()
                    .try_fold(parts[0].clone().into_bytes(), |onto, step| {
                        let (base, then) = (&parts[1 + 2 * step], &parts[2 + 2 * step]);
                        let (out, clean) = gix_merge([&onto, base.as_bytes(), then.as_bytes()]);
                        clean.then_some(out)
                    })
            })
            .collect();
        let Some(Some(right)) = results.first() else {
            continue;
        };
        if results.iter().any(|result| result.as_ref() != Some(right)) {
            continue;
        }
        let terms: Vec<String> = parts
            .iter()
            .zip(names)
            .map(|(part, own)| format!("{part}s1\ns2\n{own}"))
            .collect();
        let doc = docs(&terms.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(doc.blocks().count() > 0, "{terms:?}");
        checked += 1;
        let mut solved = right.clone();
        solved.extend_from_slice(b"s1\ns2\nsolved\n");
        assert!(doc.read_back(&solved).is_ok(), "{terms:?}\n{}", view(&doc));
    }
    assert!(checked > 500, "{checked}");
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
