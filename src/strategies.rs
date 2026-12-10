//! Chunking strategies. Each one turns a book's pages into chunks. How they
//! work, in plain language: eval/strategies.md.
//!
//! Every strategy splits a *stream* of text into byte ranges. A stream is one
//! page, or with `cross_page` a run of consecutive pages joined together, so
//! a paragraph that continues onto the next page can stay in one chunk.
//! `to_chunk` turns a range back into a chunk, with one segment per page it
//! touches.

use crate::chunk::{Chunk, ParentChunk, Segment};
use crate::extract::{Page, Place, locate};
use anyhow::Result;
use std::sync::Arc;
use text_splitter::TextSplitter;
use unicode_segmentation::UnicodeSegmentation;

/// Fixed-size chunks: text-splitter fills each chunk up to `FIXED_MAX` chars,
/// cutting at the largest boundary that fits (paragraph, then sentence, then
/// word).
pub const FIXED_MAX: usize = 500;

/// Paragraph chunks: a paragraph shorter than this is merged with the next.
pub const PARAGRAPH_MIN: usize = 200;
/// Paragraph chunks: a paragraph longer than this is split at sentences.
pub const PARAGRAPH_MAX: usize = 1000;
/// A paragraph this short with no closing punctuation is treated as a
/// heading and kept with the paragraph after it.
pub const HEADING_MAX: usize = 100;

/// Semantic chunks: a new chunk starts where the distance between
/// neighbouring sentences is above this percentile of all such distances in
/// the book.
pub const SEMANTIC_PERCENTILE: f64 = 85.0;
pub const SEMANTIC_MIN: usize = 200;
/// Sentences on each side of a boundary that are compared.
pub const SEMANTIC_WINDOW: usize = 2;
pub const SEMANTIC_MAX: usize = 1000;

/// Parent-child: parents are paragraph chunks up to this size...
pub const PARENT_MAX: usize = 1500;
/// ...and each parent is cut into children of at most this size.
pub const CHILD_MAX: usize = 300;

/// Fixed 500-char chunks: the app's chunker before parent-child, the baseline.
pub fn fixed(pages: &[Page], cross_page: bool) -> Vec<Chunk> {
    fixed_size(pages, cross_page, FIXED_MAX)
}

/// Fixed-size chunks of at most `max` chars.
pub fn fixed_size(pages: &[Page], cross_page: bool, max: usize) -> Vec<Chunk> {
    let splitter = TextSplitter::new(max);
    streams(pages, cross_page)
        .iter()
        .flat_map(|s| {
            splitter
                .chunk_indices(&s.text)
                .filter_map(|(start, t)| to_chunk(s, start, start + t.len()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// One chunk per paragraph, using the paragraph and heading breaks from
/// extraction. Headings join the paragraph after them, short paragraphs
/// join the next one, long ones are split at sentences.
pub fn paragraph(pages: &[Page], cross_page: bool) -> Vec<Chunk> {
    streams(pages, cross_page)
        .iter()
        .flat_map(|s| {
            paragraph_ranges(&s.text, PARAGRAPH_MIN, PARAGRAPH_MAX)
                .into_iter()
                .filter_map(|(a, b)| to_chunk(s, a, b))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Chunks that end where the topic changes, judged by embedding each
/// sentence (with its neighbours) and cutting where neighbouring sentences
/// are least alike. Ignores paragraph layout.
pub fn semantic(pages: &[Page], cross_page: bool) -> Result<Vec<Chunk>> {
    let streams = streams(pages, cross_page);
    let sentences: Vec<Vec<(usize, usize)>> = streams
        .iter()
        .map(|s| sentence_ranges(&s.text, SEMANTIC_MAX))
        .collect();

    // Window j = SEMANTIC_WINDOW sentences starting at sentence j. The
    // distance at the boundary after sentence i compares the window that
    // ends at i with the window that starts at i + 1: the text just before
    // the boundary against the text just after it, with no overlap.
    let mut windows: Vec<&str> = Vec::new();
    for (s, sents) in streams.iter().zip(&sentences) {
        for j in 0..sents.len() {
            let end = (j + SEMANTIC_WINDOW).min(sents.len()) - 1;
            windows.push(&s.text[sents[j].0..sents[end].1]);
        }
    }
    let vectors = crate::embed::embed_texts(&windows)?;

    let mut distances: Vec<Vec<f32>> = Vec::new();
    let mut k = 0;
    for sents in &sentences {
        let v = &vectors[k..k + sents.len()];
        let d = (0..sents.len().saturating_sub(1))
            .map(|i| {
                let before = &v[(i + 1).saturating_sub(SEMANTIC_WINDOW)];
                let after = &v[i + 1];
                1.0 - cosine(before, after)
            })
            .collect();
        distances.push(d);
        k += sents.len();
    }
    let mut all: Vec<f32> = distances.iter().flatten().copied().collect();
    all.sort_by(|a, b| a.total_cmp(b));
    let threshold = all
        .get(((all.len() as f64 - 1.0) * SEMANTIC_PERCENTILE / 100.0).round() as usize)
        .copied()
        .unwrap_or(f32::MAX);

    let mut chunks = Vec::new();
    for ((s, sents), d) in streams.iter().zip(&sentences).zip(&distances) {
        for (a, b) in semantic_groups(sents, d, threshold, SEMANTIC_MIN, SEMANTIC_MAX) {
            if let Some(c) = to_chunk(s, sents[a].0, sents[b - 1].1) {
                chunks.push(c);
            }
        }
    }
    Ok(chunks)
}

/// Small chunks for search, each pointing at the larger paragraph chunk it
/// came from. Search matches the small chunk; the result is its parent.
pub fn parent_child(pages: &[Page], cross_page: bool) -> Vec<Chunk> {
    let splitter = TextSplitter::new(CHILD_MAX);
    let mut chunks = Vec::new();
    let mut next_id = 0;
    for s in streams(pages, cross_page) {
        for (pa, pb) in paragraph_ranges(&s.text, PARAGRAPH_MIN, PARENT_MAX) {
            let Some(parent) = to_chunk(&s, pa, pb) else {
                continue;
            };
            let parent = Arc::new(ParentChunk {
                id: next_id,
                content: parent.content,
                segments: parent.segments,
            });
            next_id += 1;
            for (start, t) in splitter.chunk_indices(&s.text[pa..pb]) {
                if let Some(mut child) = to_chunk(&s, pa + start, pa + start + t.len()) {
                    child.parent = Some(parent.clone());
                    chunks.push(child);
                }
            }
        }
    }
    chunks
}

// ---------- streams ----------

/// Text a strategy splits: one page, or consecutive pages joined.
struct Stream<'a> {
    text: String,
    /// Where each page's text sits in `text`: start, end, the page.
    pages: Vec<(usize, usize, &'a Page)>,
}

/// One stream per page, or with `cross_page` one per run of consecutive
/// page numbers. Pages are joined with a paragraph break when the first
/// ends a sentence, and with a space when it stops mid-sentence.
fn streams(pages: &[Page], cross_page: bool) -> Vec<Stream<'_>> {
    let mut out: Vec<Stream> = Vec::new();
    for page in pages {
        let joins = cross_page
            && out
                .last()
                .and_then(|s| s.pages.last())
                .is_some_and(|(_, _, p)| p.page_num + 1 == page.page_num);
        if !joins {
            out.push(Stream {
                text: String::new(),
                pages: Vec::new(),
            });
        }
        let s = out.last_mut().unwrap();
        if !s.text.is_empty() {
            s.text
                .push_str(if ends_sentence(&s.text) { "\n\n" } else { " " });
        }
        let start = s.text.len();
        s.text.push_str(&page.content);
        s.pages.push((start, s.text.len(), page));
    }
    out
}

fn ends_sentence(text: &str) -> bool {
    let t = text
        .trim_end()
        .trim_end_matches(|c: char| "\"'”’)]".contains(c));
    t.ends_with(['.', '?', '!', ':'])
}

/// The chunk for bytes `a..b` of a stream, with surrounding whitespace
/// trimmed and one segment per page it covers. `None` if only whitespace
/// is left.
fn to_chunk(s: &Stream, a: usize, b: usize) -> Option<Chunk> {
    let (a, b) = trim_range(&s.text, a, b);
    let content = &s.text[a..b];
    if content.is_empty() {
        return None;
    }
    let touched: Vec<_> = s
        .pages
        .iter()
        .filter_map(|&(ps, pe, page)| {
            let (x, y) = trim_range(&s.text, a.max(ps), b.min(pe));
            (x < y).then_some((x, y, page))
        })
        .collect();
    let last = touched.len().saturating_sub(1);
    let segments: Vec<Segment> = touched
        .iter()
        .enumerate()
        .map(|(i, &(x, y, page))| {
            // A chunk over a page break ends at the bottom of one page and
            // starts at the top of the next.
            let place = match (i == 0, i == last) {
                (true, true) => Place::Anywhere,
                (true, false) => Place::Bottom,
                (false, true) => Place::Top,
                (false, false) => Place::Anywhere,
            };
            Segment {
                page: page.page_num,
                text: s.text[x..y].to_string(),
                rects: locate(&page.span_words, &s.text[x..y], place),
            }
        })
        .collect();
    Some(Chunk {
        content: content.to_string(),
        page: segments.first()?.page,
        segments,
        parent: None,
    })
}

fn trim_range(text: &str, a: usize, b: usize) -> (usize, usize) {
    if a >= b {
        return (a, a);
    }
    let slice = &text[a..b];
    let start = a + (slice.len() - slice.trim_start().len());
    let end = a + slice.trim_end().len();
    (start, end.max(start))
}

// ---------- paragraphs ----------

/// Byte ranges of paragraph chunks: headings joined to what follows, short
/// paragraphs merged forward, long ones split at sentences.
fn paragraph_ranges(text: &str, min: usize, max: usize) -> Vec<(usize, usize)> {
    let mut paras: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for (i, sep) in text.match_indices("\n\n") {
        paras.push((start, i));
        start = i + sep.len();
    }
    paras.push((start, text.len()));
    paras.retain(|&(a, b)| !text[a..b].trim().is_empty());

    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for (a, b) in paras {
        let (ga, _) = open.unwrap_or((a, b));
        let group = (ga, b);
        let piece = text[a..b].trim();
        let is_heading = piece.len() <= HEADING_MAX && !ends_sentence(piece);
        if is_heading || group.1 - group.0 < min {
            open = Some(group);
        } else {
            groups.push(group);
            open = None;
        }
    }
    if let Some(g) = open {
        // A short tail: add it to the previous group rather than keep it alone.
        match groups.last_mut() {
            Some(last) if g.1 - last.0 <= max => last.1 = g.1,
            _ => groups.push(g),
        }
    }

    let splitter = TextSplitter::new(max);
    groups
        .into_iter()
        .flat_map(|(a, b)| {
            if b - a <= max {
                vec![(a, b)]
            } else {
                splitter
                    .chunk_indices(&text[a..b])
                    .map(|(i, t)| (a + i, a + i + t.len()))
                    .collect()
            }
        })
        .collect()
}

// ---------- sentences and semantic grouping ----------

/// Byte ranges of sentences. Fragments under 30 chars (list markers,
/// abbreviations the splitter broke at) join the sentence before them, and
/// a "sentence" longer than `max` (a table, a run-on glossary) is split.
fn sentence_ranges(text: &str, max: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, s) in text.split_sentence_bound_indices() {
        if s.trim().is_empty() {
            continue;
        }
        let (a, b) = trim_range(text, i, i + s.len());
        match out.last_mut() {
            Some(last) if b - a < 30 || last.1 - last.0 < 30 => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    let splitter = TextSplitter::new(max);
    out.into_iter()
        .flat_map(|(a, b)| {
            if b - a <= max {
                vec![(a, b)]
            } else {
                splitter
                    .chunk_indices(&text[a..b])
                    .map(|(i, t)| (a + i, a + i + t.len()))
                    .collect()
            }
        })
        .collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na * nb)
    }
}

/// Groups sentences into chunks, as ranges of sentence indices `a..b`.
/// `d[i]` is the distance between sentence `i` and `i + 1`.
/// 1. Cut wherever the distance is above `threshold`.
/// 2. Split a chunk over `max` chars at its largest inner distance, again
///    until it fits or is one sentence.
/// 3. Merge a chunk under `min` chars into the neighbour it is closer to,
///    unless that would go over `max`.
fn semantic_groups(
    sents: &[(usize, usize)],
    d: &[f32],
    threshold: f32,
    min: usize,
    max: usize,
) -> Vec<(usize, usize)> {
    if sents.is_empty() {
        return Vec::new();
    }
    let size = |a: usize, b: usize| sents[b - 1].1 - sents[a].0;

    let mut groups = Vec::new();
    let mut a = 0;
    for (i, &dist) in d.iter().enumerate() {
        if dist > threshold {
            groups.push((a, i + 1));
            a = i + 1;
        }
    }
    groups.push((a, sents.len()));

    let mut split = Vec::new();
    let mut stack: Vec<(usize, usize)> = groups.into_iter().rev().collect();
    while let Some((a, b)) = stack.pop() {
        if size(a, b) <= max || b - a == 1 {
            split.push((a, b));
            continue;
        }
        let k = (a..b - 1).max_by(|&x, &y| d[x].total_cmp(&d[y])).unwrap();
        stack.push((k + 1, b));
        stack.push((a, k + 1));
    }

    let mut groups = split;
    let mut g = 0;
    while g < groups.len() {
        let (a, b) = groups[g];
        if groups.len() == 1 || size(a, b) >= min {
            g += 1;
            continue;
        }
        let left = (g > 0)
            .then(|| (d[a - 1], g - 1))
            .filter(|&(_, n)| size(groups[n].0, b) <= max);
        let right = (g + 1 < groups.len())
            .then(|| (d[b - 1], g + 1))
            .filter(|&(_, n)| size(a, groups[n].1) <= max);
        let target = match (left, right) {
            (Some(l), Some(r)) => Some(if l.0 <= r.0 { l.1 } else { r.1 }),
            (l, r) => l.or(r).map(|x| x.1),
        };
        match target {
            Some(n) => {
                // Merge, then look at the merged chunk again: it may still
                // be under `min`.
                let (lo, hi) = if n < g { (n, g) } else { (g, n) };
                groups[lo] = (groups[lo].0, groups[hi].1);
                groups.remove(hi);
                g = lo;
            }
            // Merging either way would go over `max`: keep it as it is.
            None => g += 1,
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(n: u16, text: &str) -> Page {
        Page {
            content: text.to_string(),
            page_num: n,
            ..Default::default()
        }
    }

    #[test]
    fn cross_page_joins_a_sentence_split_by_a_page_break() {
        let pages = [
            page(4, "The cell membrane controls what enters and"),
            page(5, "leaves the cell. It is made of lipids."),
        ];
        let s = streams(&pages, true);
        assert_eq!(s.len(), 1);
        assert_eq!(
            s[0].text,
            "The cell membrane controls what enters and leaves the cell. It is made of lipids."
        );
        let c = to_chunk(&s[0], 0, s[0].text.len()).unwrap();
        assert_eq!(c.segments.len(), 2);
        assert_eq!(c.segments[0].page, 4);
        assert_eq!(c.segments[1].text, "leaves the cell. It is made of lipids.");
    }

    #[test]
    fn cross_page_does_not_join_pages_that_are_not_consecutive() {
        let pages = [page(4, "First page ends here."), page(9, "A later page.")];
        assert_eq!(streams(&pages, true).len(), 2);
    }

    #[test]
    fn paragraph_keeps_heading_with_its_paragraph() {
        let body = "Water is polar, which lets it form hydrogen bonds. Those bonds let ions and other polar molecules dissolve in it, so water is an excellent solvent for the chemistry of life.";
        let text = format!("Properties of Water\n\n{body}");
        let r = paragraph_ranges(&text, 50, 1000);
        assert_eq!(r, vec![(0, text.len())]);
    }

    #[test]
    fn semantic_groups_cut_at_large_distances_and_respect_min() {
        // Five 100-byte sentences; a large distance between 2 and 3.
        let sents: Vec<(usize, usize)> = (0..5).map(|i| (i * 100, i * 100 + 99)).collect();
        let d = [0.1, 0.1, 0.9, 0.1];
        assert_eq!(
            semantic_groups(&sents, &d, 0.5, 150, 1000),
            vec![(0, 3), (3, 5)]
        );
    }
}

