//! The text of a conflict: an n-way line merge of the sides of a [`Merge`] formula, its view with marker blocks, and
//! the check of an edited view. The method follows Jujutsu's (Apache-2.0, <https://github.com/jj-vcs/jj>): the lines
//! that no side changed against the first removed side are context, every gap between them is reduced on its own, and
//! a gap that stays open is one block that shows one side in full and every further step as a diff. Implemented from
//! that description; no jj source is used. The view is never an input of a merge.
use std::collections::{HashMap, HashSet};

use gix::diff::blob::{Algorithm, Diff, InternedInput};

use super::Merge;

/// One side of the formula: what the view calls it, and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub label: String,
    pub text: Vec<u8>,
}

/// One gap that stays open: its own reduced formula, and for every term the index of the side it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub terms: Merge<Vec<u8>>,
    pub source_indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Text(Vec<u8>),
    Block(Block),
}

/// The merge of the sides of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    segments: Vec<Segment>,
    labels: Vec<String>,
    width: usize,
}

/// A longer run in a side does not make every marker as long: a marker is still told apart by its whole line.
const MAX_WIDTH: usize = 64;

/// Lines with their line ends.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

/// The length of the run of its first byte that `line` starts with.
fn run(line: &[u8]) -> usize {
    line.first().map_or(0, |first| {
        line.iter().take_while(|byte| *byte == first).count()
    })
}

/// For every line of `base` the line of `side` that keeps it unchanged.
fn matching(base: &[u8], side: &[u8], count: usize) -> Vec<Option<usize>> {
    let input = InternedInput::new(base, side);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    // a repeated line can be matched in several places: move every hunk to one of them, as `gix-merge` does
    diff.postprocess_no_heuristic(&input);
    let mut result = vec![None; count];
    let (mut before, mut after) = (0, 0);
    for hunk in diff.hunks() {
        while before < hunk.before.start as usize {
            result[before] = Some(after);
            before += 1;
            after += 1;
        }
        before = hunk.before.end as usize;
        after = hunk.after.end as usize;
    }
    while before < count {
        result[before] = Some(after);
        before += 1;
        after += 1;
    }
    result
}

fn add_text(segments: &mut Vec<Segment>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if let Some(Segment::Text(previous)) = segments.last_mut() {
        previous.extend_from_slice(bytes);
    } else {
        segments.push(Segment::Text(bytes.to_vec()));
    }
}

/// Reduce the formula of one gap on its own: what cancels or agrees there is no part of the block.
///
/// Added sides that agree while a removed side differs resolve a gap, as in Git, with up to two added sides. With more
/// steps the alignment of a later one against the first base can drop its removal in one gap and keep its addition in
/// another: there a gap resolves only when everything cancels down to one term, and with `strict` only when no side
/// differs at all.
fn add_gap(segments: &mut Vec<Segment>, chunks: Vec<Vec<u8>>, strict: bool) {
    let many = chunks.len() > 3;
    if strict && chunks.iter().any(|chunk| *chunk != chunks[0]) {
        let source_indices = (0..chunks.len()).collect();
        if let Ok(terms) = Merge::new(chunks.clone()) {
            let (reduced, _) = terms.clone().simplify_with_mapping();
            // a gap that stays a block anyway is shown reduced, below
            if reduced.terms().len() == 1 {
                segments.push(Segment::Block(Block {
                    terms,
                    source_indices,
                }));
                return;
            }
        }
    }
    let Ok(formula) = Merge::new(chunks) else {
        return;
    };
    let (reduced, source_indices) = formula.simplify_with_mapping();
    let same = reduced
        .terms()
        .iter()
        .step_by(2)
        .all(|term| *term == reduced.terms()[0])
        && (!many || reduced.terms().len() == 1);
    if same {
        add_text(segments, &reduced.terms()[0]);
    } else {
        segments.push(Segment::Block(Block {
            terms: reduced,
            source_indices,
        }));
    }
}

/// The unchanged lines of the first removed side and, between them, what each side has there. With `strict`, a line
/// is unchanged only when every side has it exactly once: which of several equal lines a step means is a guess.
fn aligned(input: &[Vec<&[u8]>], matches: &[Vec<Option<usize>>], strict: bool) -> Vec<Segment> {
    let mut segments = Vec::new();
    let count = input[1].len();
    let mut start = vec![0; input.len()];
    // counted once for all anchors
    let once = if strict {
        once_in_every_side(input)
    } else {
        HashSet::new()
    };
    for anchor in 0..=count {
        let end: Option<Vec<usize>> = if anchor == count {
            Some(input.iter().map(Vec::len).collect())
        } else {
            matches.iter().map(|map| map[anchor]).collect()
        };
        let Some(end) = end else { continue };
        if strict && anchor < count && !once.contains(input[1][anchor]) {
            continue;
        }
        // an unchanged line that follows another one closes an empty gap
        if start != end {
            let chunks = input
                .iter()
                .zip(start.iter().zip(&end))
                .map(|(side, (&from, &to))| side[from..to].concat())
                .collect();
            add_gap(&mut segments, chunks, strict);
        }
        if anchor < count {
            add_text(&mut segments, input[1][anchor]);
            start = end.iter().map(|i| i + 1).collect();
        }
    }
    segments
}

/// The lines that every side has exactly once.
fn once_in_every_side<'a>(input: &[Vec<&'a [u8]>]) -> HashSet<&'a [u8]> {
    let mut once: Option<HashSet<&[u8]>> = None;
    for side in input {
        let mut counts: HashMap<&[u8], usize> = HashMap::new();
        for line in side {
            *counts.entry(*line).or_default() += 1;
        }
        let here = |line: &&[u8]| counts.get(line) == Some(&1);
        match &mut once {
            Some(once) => once.retain(|line| here(line)),
            None => once = Some(side.iter().copied().filter(|line| here(line)).collect()),
        }
    }
    once.unwrap_or_default()
}

/// The merge of one step onto `onto`, when it is clean.
fn clean_step(onto: &[u8], from: &Side, to: &Side) -> Option<Vec<u8>> {
    let side = |text: &[u8]| Side {
        label: String::new(),
        text: text.to_vec(),
    };
    let formula = Merge::new(vec![side(onto), side(&from.text), side(&to.text)]).ok()?;
    let merged = Document::merge(&formula);
    let clean = merged.blocks().next().is_none();
    clean.then(|| merged.render())
}

/// Lines are aligned against the first removed side only, which can place a repeated line of a later step wrongly. A
/// clean result of several steps therefore stands only when applying the steps one after the other, in both orders,
/// gives it too; else the whole file is one open block.
fn confirmed(sides: &[Side], segments: Vec<Segment>) -> Vec<Segment> {
    let merged: &[u8] = match &segments[..] {
        [Segment::Text(text)] => text,
        _ => &[],
    };
    let steps: Vec<_> = sides[1..].chunks(2).collect();
    let gives = |mut order: Vec<&[Side]>, reverse: bool| {
        if reverse {
            order.reverse();
        }
        let mut onto = sides[0].text.clone();
        for step in order {
            match clean_step(&onto, &step[0], &step[1]) {
                Some(next) => onto = next,
                None => return false,
            }
        }
        onto == merged
    };
    if gives(steps.clone(), false) && gives(steps, true) {
        return segments;
    }
    let texts = sides.iter().map(|side| side.text.clone()).collect();
    let Ok(formula) = Merge::new(texts) else {
        return segments;
    };
    let (terms, source_indices) = formula.simplify_with_mapping();
    if terms.terms().len() == 1 {
        return segments;
    }
    vec![Segment::Block(Block {
        terms,
        source_indices,
    })]
}

impl Document {
    /// Merge the sides line by line. Binary content is not for this function.
    pub fn merge(sides: &Merge<Side>) -> Self {
        let sides = sides.terms();
        let labels = sides
            .iter()
            .map(|side| side.label.replace(|c: char| c.is_control(), " "))
            .collect();
        let width = sides
            .iter()
            .flat_map(|side| lines(&side.text))
            .filter(|line| line.first().is_some_and(|c| b"<>=+-%|".contains(c)))
            .map(run)
            .max()
            .unwrap_or_default()
            .saturating_add(4)
            .clamp(7, MAX_WIDTH);
        if let [only] = sides {
            let mut segments = Vec::new();
            add_text(&mut segments, &only.text);
            return Self {
                segments,
                labels,
                width,
            };
        }
        let input: Vec<_> = sides.iter().map(|side| lines(&side.text)).collect();
        // the first removed side is the reference of all diffs
        let count = input[1].len();
        let matches: Vec<_> = sides
            .iter()
            .map(|side| matching(&sides[1].text, &side.text, count))
            .collect();
        let mut segments = aligned(&input, &matches, false);
        if sides.len() > 3 {
            // a line that alignment alone keeps may be wrong: beside a block it would stand fixed, and without one
            // the steps have to confirm it
            if segments.iter().any(|s| matches!(s, Segment::Block(_))) {
                segments = aligned(&input, &matches, true);
            } else {
                segments = confirmed(sides, segments);
            }
        }
        Self {
            segments,
            labels,
            width,
        }
    }

    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.segments.iter().filter_map(|segment| match segment {
            Segment::Block(block) => Some(block),
            Segment::Text(_) => None,
        })
    }

    /// The length of the marker runs of the view: longer than any such run at the start of a line of a side, up to 64.
    /// Past that, a line of the content is told from a marker by the whole line.
    pub fn marker_width(&self) -> usize {
        self.width
    }

    /// The line end of the sides: CRLF when every ended line of every side ends so.
    fn line_end(&self) -> &'static [u8] {
        let texts = self.segments.iter().flat_map(|segment| match segment {
            Segment::Text(text) => std::slice::from_ref(text),
            Segment::Block(block) => block.terms.terms(),
        });
        let mut ended = texts
            .flat_map(|text| lines(text))
            .filter(|line| line.ends_with(b"\n"))
            .peekable();
        if ended.peek().is_some() && ended.all(|line| line.ends_with(b"\r\n")) {
            b"\r\n"
        } else {
            b"\n"
        }
    }

    /// The lines of block `number` of `total`: the first added side in full, then for every further pair of a removed
    /// and an added side the step between them as a diff. Every side is shown once.
    fn frame(&self, number: usize, total: usize, block: &Block, eol: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let marker = |out: &mut Vec<u8>, byte: u8, label: String| {
            out.extend(std::iter::repeat_n(byte, self.width));
            out.push(b' ');
            out.extend_from_slice(label.as_bytes());
            out.extend_from_slice(eol);
        };
        // a side without a final line end says so: the view has to add one before the next line
        let note = |text: &[u8]| {
            if text.is_empty() || text.ends_with(b"\n") {
                ""
            } else {
                " [no newline at end]"
            }
        };
        let ended = |out: &mut Vec<u8>, bytes: &[u8]| {
            out.extend_from_slice(bytes);
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                out.extend_from_slice(eol);
            }
        };
        let terms = block.terms.terms();
        let label = |term: usize| {
            let side = block.source_indices[term];
            format!("{} ({})", side + 1, self.labels[side])
        };
        marker(&mut out, b'<', format!("STW conflict {number} of {total}"));
        marker(
            &mut out,
            b'+',
            format!("STW side {}{}", label(0), note(&terms[0])),
        );
        ended(&mut out, &terms[0]);
        for removed in (1..terms.len()).step_by(2) {
            let (before, after) = (&terms[removed], &terms[removed + 1]);
            marker(
                &mut out,
                b'%',
                format!(
                    "STW diff {} to {}{}",
                    label(removed),
                    label(removed + 1),
                    note(after)
                ),
            );
            let input = InternedInput::new(before.as_slice(), after.as_slice());
            let diff = Diff::compute(Algorithm::Histogram, &input);
            let (old, new) = (lines(before), lines(after));
            let mut emit = |prefix: u8, rows: &[&[u8]]| {
                for row in rows {
                    out.push(prefix);
                    ended(&mut out, row);
                }
            };
            let mut at = 0;
            for hunk in diff.hunks() {
                let (from, to) = (hunk.before.start as usize, hunk.before.end as usize);
                emit(b' ', &old[at..from]);
                emit(b'-', &old[from..to]);
                emit(
                    b'+',
                    &new[hunk.after.start as usize..hunk.after.end as usize],
                );
                at = to;
            }
            emit(b' ', &old[at..]);
        }
        marker(&mut out, b'>', format!("STW end {number} of {total}"));
        out
    }

    fn frames(&self) -> Vec<Vec<u8>> {
        let eol = self.line_end();
        let total = self.blocks().count();
        self.blocks()
            .enumerate()
            .map(|(index, block)| self.frame(index + 1, total, block, eol))
            .collect()
    }

    /// Split a recorded edit at its unchanged lines. Unlike a human --done,
    /// replay needs exactly one possible boundary for every pair of gaps.
    pub(crate) fn answers(&self, answer: &[u8]) -> Option<Vec<Vec<u8>>> {
        use gix::bstr::ByteSlice;
        let checked = self.read_back(answer).ok()?;
        let mut rest = checked.as_slice();
        let mut answers = Vec::new();
        for (i, segment) in self.segments.iter().enumerate() {
            match segment {
                Segment::Text(context) => rest = rest.strip_prefix(context.as_slice())?,
                Segment::Block(_) => {
                    let end = match self.segments.get(i + 1) {
                        None => rest.len(),
                        Some(Segment::Block(_)) => return None,
                        Some(Segment::Text(after)) if i + 2 == self.segments.len() => {
                            rest.strip_suffix(after.as_slice())?.len()
                        }
                        Some(Segment::Text(after)) => {
                            let at = rest.find(after.as_slice())?;
                            if rest.rfind(after.as_slice())? != at {
                                return None;
                            }
                            at
                        }
                    };
                    let (solved, tail) = rest.split_at(end);
                    if !solved.is_empty() && !solved.ends_with(b"\n") && !tail.is_empty() {
                        return None;
                    }
                    answers.push(solved.to_vec());
                    rest = tail;
                }
            }
        }
        rest.is_empty().then_some(answers)
    }

    /// Keep unresolved frames, including their original block numbers,
    /// and require precisely those frames to survive the marker parser.
    pub(crate) fn with_answers(&self, answers: &[Option<Vec<u8>>]) -> Option<Vec<u8>> {
        let frames = self.frames();
        let mut open = Vec::new();
        let mut at = 0;
        let mut out = Vec::new();
        for segment in &self.segments {
            match segment {
                Segment::Text(text) => out.extend_from_slice(text),
                Segment::Block(_) => {
                    if let Some(answer) = answers.get(at)? {
                        out.extend_from_slice(answer);
                    } else {
                        open.push(at);
                        out.extend_from_slice(frames.get(at)?);
                    }
                    at += 1;
                }
            }
        }
        if answers.len() != at {
            return None;
        }
        match self.read_back(&out) {
            Ok(verified) if open.is_empty() => Some(verified),
            Err(Refused::Open(left)) if left == open => Some(out),
            _ => None,
        }
    }

    /// The merged text, every open gap as a marker block.
    pub fn render(&self) -> Vec<u8> {
        let mut frames = self.frames().into_iter();
        let mut out = Vec::new();
        for segment in &self.segments {
            match segment {
                Segment::Text(text) => out.extend_from_slice(text),
                Segment::Block(_) => out.extend(frames.next().unwrap_or_default()),
            }
        }
        out
    }
}

/// Why an edited view is not taken as the resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// These blocks (from 0) stand as they were; the rest of the file is in order.
    Open(Vec<usize>),
    /// The context changed, a marker line is damaged, moved or doubled, or a new one appeared.
    Mismatch,
}

/// The first start of `needle` in `haystack` (Knuth, Morris, Pratt over lines): linear also for a file of equal lines.
fn first_occurrence<T: PartialEq>(haystack: &[T], needle: &[T]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let mut back = vec![0; needle.len()];
    let mut matched = 0;
    for i in 1..needle.len() {
        while matched > 0 && needle[i] != needle[matched] {
            matched = back[matched - 1];
        }
        matched += usize::from(needle[i] == needle[matched]);
        back[i] = matched;
    }
    matched = 0;
    for (i, item) in haystack.iter().enumerate() {
        while matched > 0 && *item != needle[matched] {
            matched = back[matched - 1];
        }
        matched += usize::from(*item == needle[matched]);
        if matched == needle.len() {
            return Some(i + 1 - matched);
        }
    }
    None
}

/// A line of an edited view: text, or a whole untouched block.
#[derive(Clone, Copy, PartialEq)]
enum Token<'a> {
    Line(&'a [u8]),
    Frame,
}

impl Document {
    /// A line that a side of an open gap or the context holds.
    fn holds(&self, line: &[u8]) -> bool {
        self.segments.iter().any(|segment| match segment {
            Segment::Text(text) => lines(text).contains(&line),
            Segment::Block(block) => block.terms.terms().iter().any(|t| lines(t).contains(&line)),
        })
    }

    /// A line that is a marker of this view, or what is left of one, also with text before it. A line of a side is
    /// neither.
    fn is_marker(&self, line: &[u8]) -> bool {
        const BYTES: &[u8] = b"<>+%";
        let starts = line.first().is_some_and(|c| BYTES.contains(c));
        let labels: [&[u8]; 4] = [
            b" STW conflict ",
            b" STW side ",
            b" STW diff ",
            b" STW end ",
        ];
        let shortened = starts
            && labels
                .iter()
                .any(|label| line[run(line)..].starts_with(label));
        // a whole marker run in front of a label, wherever on the line: an indented or quoted block
        let inside = (1..line.len()).any(|at| {
            let last = line[at - 1];
            line[at..].starts_with(b" STW ")
                && BYTES.contains(&last)
                && line[..at].iter().rev().take_while(|c| **c == last).count() >= self.width
        });
        (starts && run(line) >= self.width || shortened || inside) && !self.holds(line)
    }

    /// `edited` without the line end that an editor added behind a last context line that has none.
    fn without_added_line_end<'a>(&self, edited: &'a [u8]) -> &'a [u8] {
        let Some(Segment::Text(last)) = self.segments.last() else {
            return edited;
        };
        let Some(cut) = edited.strip_suffix(b"\n") else {
            return edited;
        };
        let cut = cut.strip_suffix(b"\r").unwrap_or(cut);
        match lines(last).last() {
            Some(line) if !line.ends_with(b"\n") && cut.ends_with(line) => cut,
            _ => edited,
        }
    }

    /// Take `edited` as the resolution of all blocks: the context stands unchanged and in order, and no marker is
    /// left. The result is the edited text itself; which of its lines answer which block is not asked.
    pub fn read_back(&self, edited: &[u8]) -> Result<Vec<u8>, Refused> {
        let edited = self.without_added_line_end(edited);
        if self.blocks().next().is_none() {
            return if edited == self.render() {
                Ok(edited.to_vec())
            } else {
                Err(Refused::Mismatch)
            };
        }
        // untouched blocks first: their lines are no context. Each starts with its own numbered marker line.
        let frames = self.frames();
        let frames: Vec<_> = frames.iter().map(|frame| lines(frame)).collect();
        let heads: HashMap<&[u8], usize> = frames
            .iter()
            .enumerate()
            .map(|(index, frame)| (frame[0], index))
            .collect();
        let rows = lines(edited);
        let mut tokens = Vec::new();
        // where each block stands untouched, if it does
        let mut standing = vec![None; frames.len()];
        let mut row = 0;
        while row < rows.len() {
            match heads.get(rows[row]) {
                Some(&index) if rows[row..].starts_with(&frames[index]) => {
                    if standing[index].replace(tokens.len()).is_some() {
                        return Err(Refused::Mismatch);
                    }
                    tokens.push(Token::Frame);
                    row += frames[index].len();
                }
                _ => {
                    tokens.push(Token::Line(rows[row]));
                    row += 1;
                }
            }
        }

        let mut cursor = 0;
        let mut block = 0;
        // where the next context has to start: right behind an untouched block, or at the top of the file
        let mut start = Some(0);
        let mut context = vec![false; tokens.len()];
        let mut open = Vec::new();
        let mut segments = self.segments.iter().enumerate().peekable();
        while let Some((i, segment)) = segments.next() {
            match segment {
                Segment::Block(_) => {
                    if let Some(at) = standing[block] {
                        if at < cursor || start.is_some_and(|start| start != at) {
                            return Err(Refused::Mismatch);
                        }
                        open.push(block);
                        cursor = at + 1;
                        start = Some(cursor);
                    } else {
                        start = None;
                    }
                    block += 1;
                }
                Segment::Text(text) => {
                    let wanted: Vec<_> = lines(text).into_iter().map(Token::Line).collect();
                    let last = i + 1 == self.segments.len();
                    // an untouched block that follows fixes the end of this context
                    let before_frame = match segments.peek() {
                        Some((_, Segment::Block(_))) => standing[block],
                        _ => None,
                    };
                    let end = if last {
                        Some(tokens.len())
                    } else {
                        before_frame
                    };
                    let at = match (start, end) {
                        (Some(at), _) => Some(at),
                        (None, Some(end)) => end.checked_sub(wanted.len()),
                        (None, None) => {
                            first_occurrence(&tokens[cursor..], &wanted).map(|found| cursor + found)
                        }
                    };
                    let at = at.filter(|&at| {
                        at >= cursor
                            && tokens.get(at..at + wanted.len()) == Some(&wanted[..])
                            && end.is_none_or(|end| end == at + wanted.len())
                    });
                    let Some(at) = at else {
                        return Err(Refused::Mismatch);
                    };
                    context[at..at + wanted.len()].fill(true);
                    cursor = at + wanted.len();
                    start = None;
                }
            }
        }
        // a view that ends in an untouched block ends there
        if start.is_some_and(|start| start != tokens.len()) {
            return Err(Refused::Mismatch);
        }
        let stray = tokens.iter().zip(&context).any(|(token, context)| {
            matches!(token, Token::Line(line) if !context && self.is_marker(line))
        });
        if stray {
            Err(Refused::Mismatch)
        } else if open.is_empty() {
            Ok(edited.to_vec())
        } else {
            Err(Refused::Open(open))
        }
    }
}

#[test]
fn rerere_rejects_marker_answers_and_ambiguous_boundaries() {
    use crate::conflicts::Merge;
    const FILE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let sides = ["mine", "base", "theirs"].map(|term| Side {
        label: term.into(),
        text: FILE.replace("two", term).replace("six", term).into_bytes(),
    });
    let view = Document::merge(&Merge::new(sides.to_vec()).unwrap());
    assert_eq!(view.blocks().count(), 2);
    let fake = vec![Some(view.render()), Some(b"answer\n".to_vec())];
    assert!(view.with_answers(&fake).is_none());
    let duplicated = "one\nboth\nthree\nfour\nfive\nthree\nfour\nfive\nagain\nseven\n";
    assert!(view.answers(duplicated.as_bytes()).is_none());
}
