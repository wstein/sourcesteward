//! The text of a conflict: an n-way line merge of the sides of a [`Merge`] formula and its view with marker blocks.
//! The method follows Jujutsu's (Apache-2.0, <https://github.com/jj-vcs/jj>): the lines that no side changed against
//! the first removed side are context, every gap between them is reduced on its own, and a gap that stays open is one
//! block that shows one side in full and every further step as a diff. Implemented from that description; no jj source
//! is used. The view is never an input of a merge.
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
    let diff = Diff::compute(Algorithm::Histogram, &input);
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
fn add_gap(segments: &mut Vec<Segment>, chunks: Vec<Vec<u8>>) {
    let Ok(formula) = Merge::new(chunks) else {
        return;
    };
    let (reduced, source_indices) = formula.simplify_with_mapping();
    let same = reduced
        .terms()
        .iter()
        .step_by(2)
        .all(|term| *term == reduced.terms()[0]);
    if same {
        add_text(segments, &reduced.terms()[0]);
    } else {
        segments.push(Segment::Block(Block {
            terms: reduced,
            source_indices,
        }));
    }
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
            .max(7);
        let mut segments = Vec::new();
        if let [only] = sides {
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
        let mut start = vec![0; sides.len()];
        for anchor in 0..=count {
            let end: Option<Vec<usize>> = if anchor == count {
                Some(input.iter().map(Vec::len).collect())
            } else {
                matches.iter().map(|map| map[anchor]).collect()
            };
            let Some(end) = end else { continue };
            // an unchanged line that follows another one closes an empty gap
            if start != end {
                let chunks = input
                    .iter()
                    .zip(start.iter().zip(&end))
                    .map(|(side, (&from, &to))| side[from..to].concat())
                    .collect();
                add_gap(&mut segments, chunks);
            }
            if anchor < count {
                add_text(&mut segments, input[1][anchor]);
                start = end.iter().map(|i| i + 1).collect();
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

    /// The length of the marker runs of the view: longer than any such run at the start of a line of a side.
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
