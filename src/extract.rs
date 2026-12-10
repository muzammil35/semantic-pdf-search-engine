use anyhow::{Result, anyhow};
use pdf_oxide::PdfDocument;
use serde::{Deserialize, Serialize};

pub enum PdfSource {
    Path(String),
    Bytes(Vec<u8>),
}

/// A box on a page in PDF points, origin at the bottom left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn union(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = (self.x + self.width).max(other.x + other.width);
        let top = (self.y + self.height).max(other.y + other.height);
        Rect {
            x,
            y,
            width: right - x,
            height: top - y,
        }
    }
}

/// A word as pdf_oxide draws it: its letters (lowercase letters and digits
/// only) and its box.
#[derive(Debug, Clone)]
pub struct SpanWord {
    pub letters: String,
    pub rect: Rect,
}

/// One page of extracted text. `page_num` is 1-based.
#[derive(Debug, Default)]
pub struct Page {
    pub content: String,
    pub page_num: u16,
    /// The page's words with their boxes, in pdf_oxide's reading order.
    /// `locate` finds where a piece of `content` is drawn among them.
    pub span_words: Vec<SpanWord>,
}

/// Extracts every page's text in page order, with wrapped lines joined, and
/// the page's words with their boxes. `page_num` is 1-based.
pub fn extract_pages(pdf_source: PdfSource) -> Result<Vec<Page>> {
    extract_pages_filtered(pdf_source, |_| true)
}

/// Like `extract_pages`, but only for the 1-based page numbers `keep` accepts.
pub fn extract_pages_filtered(
    pdf_source: PdfSource,
    keep: impl Fn(u32) -> bool,
) -> Result<Vec<Page>> {
    let doc = open(pdf_source)?;
    Ok(page_numbers(&doc, keep)?
        .filter_map(|p| {
            let i = (p - 1) as usize;
            let content = join_wrapped_lines(&doc.extract_text(i).ok()?);
            let spans = doc.extract_spans(i).unwrap_or_default();
            Some(Page {
                content,
                page_num: p as u16,
                span_words: span_words(&spans),
            })
        })
        .collect())
}

/// Page text exactly as pdf_oxide's `extract_text` returns it: one line per
/// printed line, paragraphs and headings separated by blank lines, running
/// headers and page numbers dropped. No word boxes. Pages it cannot extract
/// are skipped.
///
/// Pages are extracted one at a time on purpose: pdf_oxide gave different
/// text for some pages when they were extracted in parallel, and barely ran
/// faster (see `eval speed`).
pub fn extract_raw_pages(pdf_source: PdfSource, keep: impl Fn(u32) -> bool) -> Result<Vec<Page>> {
    let doc = open(pdf_source)?;
    Ok(page_numbers(&doc, keep)?
        .filter_map(|p| {
            let content = doc.extract_text((p - 1) as usize).ok()?;
            Some(Page {
                content,
                page_num: p as u16,
                ..Default::default()
            })
        })
        .collect())
}

fn open(pdf_source: PdfSource) -> Result<PdfDocument> {
    match pdf_source {
        PdfSource::Path(path) => PdfDocument::open(path),
        PdfSource::Bytes(bytes) => PdfDocument::from_bytes(bytes),
    }
    .map_err(|e| anyhow!("cannot open PDF: {e}"))
}

fn page_numbers(
    doc: &PdfDocument,
    keep: impl Fn(u32) -> bool,
) -> Result<impl Iterator<Item = u32>> {
    let count = doc
        .page_count()
        .map_err(|e| anyhow!("cannot count pages: {e}"))?;
    Ok((1..=count as u32).filter(move |&p| keep(p)))
}

/// Extractors end every printed line with `\n`. text-splitter ranks line
/// breaks above sentence boundaries, so left as-is, chunks get cut at whatever
/// line happens to fit, usually mid-sentence. Join wrapped lines with a space
/// and keep only blank lines, which pdf_oxide puts between paragraphs and
/// headings, as paragraph breaks (`\n\n`), so sentences and paragraphs become
/// the boundaries the splitter prefers.
pub fn join_wrapped_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_break = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            pending_break = !out.is_empty();
            continue;
        }
        if pending_break {
            out.push_str("\n\n");
            pending_break = false;
        } else if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

// ---------- where a piece of text is drawn ----------
//
// pdf_oxide's `extract_text` builds a page's text from its spans privately
// and says nothing about where each character came from. So a piece of that
// text is found among the page's span words (`extract_spans`, each with its
// box) the way a text selection works: find where it starts and where it
// ends, and take everything in between. Start and end are found by needles
// of several words, so a word that occurs many times on the page cannot be
// mistaken for another copy of itself.

/// Words in a needle.
const NEEDLE: usize = 5;
/// How many words a needle may move inward when the one at the very start
/// or end cannot be found (a word that pdf_oxide draws elsewhere).
const MAX_SHIFT: usize = 10;

/// Lowercase letters and digits of `c`, with ligatures spelled out, so text
/// and span words compare the same way.
fn letters(c: char) -> impl Iterator<Item = char> {
    let expanded: &[char] = match c {
        '\u{FB00}' => &['f', 'f'],
        '\u{FB01}' => &['f', 'i'],
        '\u{FB02}' => &['f', 'l'],
        '\u{FB03}' => &['f', 'f', 'i'],
        '\u{FB04}' => &['f', 'f', 'l'],
        '\u{FB05}' | '\u{FB06}' => &['s', 't'],
        _ => &[],
    };
    let single = expanded.is_empty().then_some(c);
    expanded
        .iter()
        .copied()
        .chain(single)
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
}

/// The words of the spans, in span order, each with the box around its
/// characters. A word ends at any character that is not a letter or digit,
/// and at the end of a span.
fn span_words(spans: &[pdf_oxide::layout::TextSpan]) -> Vec<SpanWord> {
    let mut out = Vec::new();
    for span in spans {
        let mut word = String::new();
        let mut rect: Option<Rect> = None;
        for c in span.to_chars() {
            let l: String = letters(c.char).collect();
            if l.is_empty() {
                if let Some(r) = rect.take() {
                    out.push(SpanWord {
                        letters: std::mem::take(&mut word),
                        rect: r,
                    });
                }
                continue;
            }
            let b = Rect {
                x: c.bbox.x,
                y: c.bbox.y,
                width: c.bbox.width,
                height: c.bbox.height,
            };
            rect = Some(match rect {
                Some(r) => r.union(&b),
                None => b,
            });
            word.push_str(&l);
        }
        if let Some(r) = rect {
            out.push(SpanWord {
                letters: word,
                rect: r,
            });
        }
    }
    out
}

/// The letters of each word of `text`.
fn word_letters(text: &str) -> Vec<String> {
    text.split(|c: char| letters(c).next().is_none())
        .map(|w| w.chars().flat_map(letters).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Where on its page a piece of text is expected, to choose between equally
/// good matches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// No expectation: the first good match.
    Anywhere,
    /// Continues from the previous page, so it is at the top: the earliest.
    Top,
    /// Continues onto the next page, so it is at the bottom: the latest.
    Bottom,
}

/// Where `text` (a piece of a page's `content`) is drawn among the page's
/// span words: one rectangle per line, or none if it cannot be found.
///
/// Needles are compared on letters alone, run together, so differences in
/// spacing, punctuation and word splitting (a word hyphenated over a line
/// break) do not matter. The start needle is the first `NEEDLE` words, the
/// end needle the last `NEEDLE`, found after it; each may move up to
/// `MAX_SHIFT` words inward if it cannot be found, and the stretch between
/// them must be about as long as the text (within a quarter). The span
/// words from start to end are the text; `reading_down` drops any that
/// pdf_oxide read out of place.
pub fn locate(words: &[SpanWord], text: &str, place: Place) -> Vec<Rect> {
    let tw = word_letters(text);
    if tw.is_empty() || words.is_empty() {
        return Vec::new();
    }
    let mut page = String::new();
    let mut owner: Vec<usize> = Vec::new();
    for (j, w) in words.iter().enumerate() {
        page.push_str(&w.letters);
        owner.extend(std::iter::repeat_n(j, w.letters.len()));
    }
    // Needles may only match whole span words: a match starts where a
    // word starts and ends where a word ends, so a short needle cannot
    // match inside a longer word.
    let starts_word = |i: usize| i == 0 || owner[i - 1] != owner[i];
    let ends_word = |i: usize| i == page.len() || owner[i] != owner[i - 1];
    let len = |ws: &[String]| ws.iter().map(String::len).sum::<usize>();
    let n = NEEDLE.min(tw.len());
    let shifts = (tw.len() - n).min(MAX_SHIFT);

    // ((cost, position), start byte, end byte) of the best start/end pair.
    // Cost is how far the stretch is from the text's length, plus a penalty
    // per shifted needle word; among equal costs, `place` decides.
    let mut best: Option<((usize, usize), usize, usize)> = None;
    for k in 0..=shifts {
        let start_needle = tw[k..k + n].concat();
        let starts: Vec<usize> = page
            .match_indices(&start_needle)
            .map(|(i, _)| i)
            .filter(|&i| starts_word(i))
            .collect();
        for k2 in 0..=shifts.min(tw.len() - n - k) {
            let end_needle = tw[tw.len() - n - k2..tw.len() - k2].concat();
            let want = len(&tw[k..tw.len() - k2]);
            for (e, _) in page.match_indices(&end_needle) {
                let end = e + end_needle.len();
                if !ends_word(end) {
                    continue;
                }
                for &s in starts.iter().filter(|&&s| s <= e) {
                    let diff = (end - s).abs_diff(want);
                    if diff * 4 > want {
                        continue;
                    }
                    let position = match place {
                        Place::Anywhere | Place::Top => s,
                        Place::Bottom => page.len() - end,
                    };
                    let cost = (diff + 1000 * (k + k2), position);
                    if best.is_none_or(|b| cost < b.0) {
                        best = Some((cost, s, end));
                    }
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    let Some((_, s, end)) = best else {
        return Vec::new();
    };

    let chosen = &words[owner[s]..=owner[end - 1]];
    line_rects(reading_down(chosen))
}

/// The boxes of `words` (in reading order) that read down the page: along
/// a line, then to lower lines. A word above the last one kept is a piece
/// pdf_oxide read out of place (a figure label, an equation fragment) and is
/// dropped, unless it is also right of everything kept so far: then the
/// text has moved to the top of the next column, and reading goes on there.
fn reading_down(words: &[SpanWord]) -> Vec<&Rect> {
    let mut kept: Vec<&Rect> = Vec::new();
    let mut right_edge = f32::MIN;
    for w in words {
        let r = &w.rect;
        let ok = match kept.last() {
            None => true,
            Some(last) => r.y <= last.y + 2.0 || r.x >= right_edge - 2.0,
        };
        if ok {
            right_edge = right_edge.max(r.x + r.width);
            kept.push(r);
        }
    }
    kept
}

/// Word boxes in reading order joined into one rectangle per run of words
/// on the same line: what to highlight.
fn line_rects<'a>(rects: impl IntoIterator<Item = &'a Rect>) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for r in rects {
        match out.last_mut() {
            // Same line, and to the right of the run so far.
            Some(cur) if (cur.y - r.y).abs() < 2.0 && r.x + 1.0 >= cur.x => *cur = cur.union(r),
            _ => out.push(r.clone()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32) -> Rect {
        Rect {
            x,
            y,
            width: 10.0,
            height: 8.0,
        }
    }

    /// Span words laid out in lines of `per_line` words, 20pt apart.
    fn page(text: &str, per_line: usize) -> Vec<SpanWord> {
        word_letters(text)
            .into_iter()
            .enumerate()
            .map(|(i, w)| SpanWord {
                letters: w,
                rect: rect(
                    20.0 * (i % per_line) as f32,
                    700.0 - 20.0 * (i / per_line) as f32,
                ),
            })
            .collect()
    }

    #[test]
    fn join_wrapped_lines_keeps_paragraphs_only() {
        let text = "The quick brown \nfox jumps.\n  \nNew paragraph\nhere.\n";
        assert_eq!(
            join_wrapped_lines(text),
            "The quick brown fox jumps.\n\nNew paragraph here."
        );
    }

    #[test]
    fn locates_a_passage_with_repeated_words_as_one_rect_per_line() {
        // "the" and "of" occur in every sentence; the passage is the middle one.
        let words = page(
            "the cat sat on the mat. the dog of the house ran off. the end of the story came.",
            6,
        );
        let rects = locate(&words, "the dog of the house ran off.", Place::Anywhere);
        // Words 6..=12 are on lines 1 (6..=11) and 2 (12).
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].y, 680.0);
        assert_eq!(rects[0].x, 0.0);
        assert_eq!(rects[1], rect(0.0, 660.0));
    }

    #[test]
    fn locates_a_word_hyphenated_over_a_line_break() {
        let mut words = page("one two exam ple three four five six", 4);
        assert_eq!(words[2].letters, "exam");
        let rects = locate(
            &words,
            "one two example three four five six",
            Place::Anywhere,
        );
        assert_eq!(rects.len(), 2);
        words.clear();
        assert!(locate(&words, "anything", Place::Anywhere).is_empty());
    }

    #[test]
    fn finds_nothing_rather_than_a_wrong_place() {
        let words = page("alpha beta gamma delta epsilon zeta eta theta", 4);
        assert!(
            locate(
                &words,
                "completely different words here now",
                Place::Anywhere
            )
            .is_empty()
        );
    }

    #[test]
    fn a_short_needle_does_not_match_inside_longer_words() {
        // "bathe cellular" contains the letters of "the cell" run together.
        let words = page("we bathe cellular samples then the cell divides", 3);
        let rects = locate(&words, "the cell", Place::Anywhere);
        // "the" is word 5, on line 1 (words 3..=5); "cell" is word 6, line 2.
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], rect(40.0, 680.0));
        assert_eq!(rects[1], rect(0.0, 660.0));
    }

    #[test]
    fn a_repeated_short_needle_follows_where_the_segment_sits() {
        // "the cell" on line 0 and again on line 2.
        let words = page("the cell grows and then the cell splits", 3);
        let top = locate(&words, "the cell", Place::Top);
        let bottom = locate(&words, "the cell", Place::Bottom);
        assert_eq!(top[0].y, 700.0);
        assert_eq!(bottom.last().unwrap().y, 660.0);
    }

    fn word(x: f32, y: f32) -> SpanWord {
        SpanWord {
            letters: "w".into(),
            rect: rect(x, y),
        }
    }

    #[test]
    fn reading_down_drops_a_piece_read_out_of_place() {
        // Two lines of a paragraph, then a label from higher up the page.
        let ws = [
            word(0.0, 100.0),
            word(20.0, 100.0),
            word(0.0, 80.0),
            word(10.0, 300.0),
            word(20.0, 80.0),
        ];
        let kept: Vec<f32> = reading_down(&ws).iter().map(|r| r.y).collect();
        assert_eq!(kept, vec![100.0, 100.0, 80.0, 80.0]);
    }

    #[test]
    fn reading_down_follows_text_into_the_next_column() {
        // End of the left column, then the top of the right column.
        let ws = [
            word(0.0, 100.0),
            word(0.0, 80.0),
            word(300.0, 700.0),
            word(300.0, 680.0),
        ];
        assert_eq!(reading_down(&ws).len(), 4);
    }

    #[test]
    fn line_rects_join_words_on_a_line() {
        let rects = line_rects(&[rect(0.0, 100.0), rect(20.0, 100.0), rect(0.0, 90.0)]);
        assert_eq!(
            rects,
            vec![
                Rect {
                    x: 0.0,
                    y: 100.0,
                    width: 30.0,
                    height: 8.0
                },
                rect(0.0, 90.0)
            ]
        );
    }
}
