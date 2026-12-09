//! Does text extraction give the chunker real words, sentences and
//! paragraphs? Runs the pipeline's extractor (pdf_oxide `extract_text`) and
//! alternatives on the same sampled pages, and measures their raw output and
//! their output after `join_wrapped_lines`.
//!
//! No ground truth is needed for these signals:
//! - glued text: share of letters inside runs of 20+ consecutive letters.
//!   Real English words are almost never that long; such runs come from
//!   missing spaces between words.
//! - paragraph breaks: `join_wrapped_lines` keeps blank lines as `\n\n`. If an
//!   extractor never emits blank lines, every page becomes one paragraph.
//! - sentence fragments: after joining, a "sentence" under 25 chars is
//!   usually a broken line, heading or caption, not a sentence.
//! - hyphen residue: `exam- ple` (or pdfium's `exam\u{2} ple`) left where a
//!   word was split over lines.
//! - bad chars: U+FFFD, control and private-use chars, from fonts the
//!   extractor could not decode.
//! - coverage: words found, relative to the extractor that found the most on
//!   the same pages. Low coverage means text was lost.
//! - broken ¶: share of kept paragraph breaks followed by a lowercase letter
//!   or `,.;)`, i.e. breaks in the middle of a sentence.
//! - agreement: mean word-overlap F1 with the other extractors. One
//!   extractor disagreeing with all the rest is the likely broken one.
//! - order agreement: the same on consecutive word pairs, so it drops when
//!   an extractor has the right words in the wrong order.

use crate::corpus::{Book, sample_pages};
use anyhow::{Result, anyhow};
use clap::{Args as ClapArgs, ValueEnum};
use pdfium_render::prelude::*;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};
use unicode_segmentation::UnicodeSegmentation;
use vb::extract::join_wrapped_lines;

#[derive(Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
pub enum Extractor {
    /// pdf_oxide `extract_text` via `vb::extract`: what the pipeline uses.
    OxideText,
    /// pdfium `PdfPageText::all`: what search highlighting uses.
    Pdfium,
    /// pdf_oxide `to_plain_text`: full reading-order pipeline (XY-cut).
    OxidePlain,
    /// pdf_oxide `extract_structured`: regions with roles from the tagged-PDF
    /// structure tree (geometry when untagged); headers, footers, page
    /// numbers and artifacts dropped.
    OxideStructured,
}

impl Extractor {
    fn name(self) -> &'static str {
        match self {
            Extractor::OxideText => "oxide-text",
            Extractor::Pdfium => "pdfium",
            Extractor::OxidePlain => "oxide-plain",
            Extractor::OxideStructured => "oxide-structured",
        }
    }
}

const ALL: [Extractor; 4] = [
    Extractor::OxideText,
    Extractor::Pdfium,
    Extractor::OxidePlain,
    Extractor::OxideStructured,
];

#[derive(ClapArgs)]
pub struct Args {
    /// Pages sampled per book, spread over its middle 80%.
    #[arg(long, default_value_t = 30)]
    pages: u32,
    /// Pages per book written out in full to the samples file.
    #[arg(long, default_value_t = 3)]
    show: usize,
    /// Extractors to compare (default: all).
    #[arg(long, value_enum, value_delimiter = ',')]
    extractors: Vec<Extractor>,
}

/// Raw text of each requested page (1-based numbers), in the same order.
/// Pages an extractor fails on come back empty.
fn extract(ex: Extractor, path: &Path, pages: &[u32], pdfium: &Pdfium) -> Result<Vec<String>> {
    match ex {
        Extractor::Pdfium => {
            let doc = pdfium
                .load_pdf_from_file(path, None)
                .map_err(|e| anyhow!("pdfium cannot open {}: {e:?}", path.display()))?;
            Ok(pages
                .iter()
                .map(|&p| {
                    doc.pages()
                        .get((p - 1) as u16)
                        .ok()
                        .and_then(|page| page.text().ok().map(|t| t.all()))
                        .unwrap_or_default()
                })
                .collect())
        }
        Extractor::OxideStructured => {
            use pdf_oxide::structured::RegionRole;
            let doc = pdf_oxide::PdfDocument::open(path).map_err(|e| anyhow!("pdf_oxide: {e}"))?;
            Ok(pages
                .iter()
                .map(|&p| {
                    let Ok(page) = doc.extract_structured((p - 1) as usize) else {
                        return String::new();
                    };
                    page.regions
                        .iter()
                        .filter(|r| {
                            matches!(
                                r.kind,
                                RegionRole::BodyBlock
                                    | RegionRole::StructuralHeading { .. }
                                    | RegionRole::MarginalLabel
                            )
                        })
                        .map(|r| r.text.trim())
                        .filter(|t| !t.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                })
                .collect())
        }
        Extractor::OxideText => {
            let wanted: std::collections::HashSet<u32> = pages.iter().copied().collect();
            let got = vb::extract::extract_raw_pages(
                vb::extract::PdfSource::Path(path.to_string_lossy().to_string()),
                |p| wanted.contains(&p),
            )?;
            let by_number: HashMap<u32, String> = got
                .into_iter()
                .map(|p| (p.page_num as u32, p.content))
                .collect();
            Ok(pages
                .iter()
                .map(|p| by_number.get(p).cloned().unwrap_or_default())
                .collect())
        }
        Extractor::OxidePlain => {
            let doc = pdf_oxide::PdfDocument::open(path).map_err(|e| anyhow!("pdf_oxide: {e}"))?;
            let options = pdf_oxide::converters::ConversionOptions::default();
            Ok(pages
                .iter()
                .map(|&p| {
                    doc.to_plain_text((p - 1) as usize, &options)
                        .unwrap_or_default()
                })
                .collect())
        }
    }
}

/// Whether pdf_oxide trusts the book's tagged-PDF structure tree.
fn tagged(path: &Path) -> String {
    match pdf_oxide::PdfDocument::open(path) {
        Ok(doc) => if doc.prefers_structure_reading_order() {
            "tagged"
        } else {
            "untagged"
        }
        .into(),
        Err(_) => "?".into(),
    }
}

fn page_count(path: &Path) -> Result<u32> {
    let doc = pdf_oxide::PdfDocument::open(path).map_err(|e| anyhow!("pdf_oxide: {e}"))?;
    Ok(doc.page_count().map_err(|e| anyhow!("pdf_oxide: {e}"))? as u32)
}

#[derive(Default, Clone)]
struct Stats {
    pages: usize,
    empty_pages: usize,
    raw_lines: usize,
    raw_line_chars: usize,
    words: usize,
    letters: usize,
    glued_letters: usize,
    paragraph_breaks: usize,
    broken_breaks: usize,
    sentences: usize,
    fragment_sentences: usize,
    sentence_chars: Vec<usize>,
    hyphen_residue: usize,
    chars: usize,
    bad_chars: usize,
    bad_kinds: HashMap<char, usize>,
}

impl Stats {
    fn add_page(&mut self, raw: &str) {
        let joined = join_wrapped_lines(raw);
        self.pages += 1;
        if joined.chars().filter(|c| !c.is_whitespace()).count() < 100 {
            self.empty_pages += 1;
        }
        for line in raw.lines().filter(|l| !l.trim().is_empty()) {
            self.raw_lines += 1;
            self.raw_line_chars += line.trim().chars().count();
        }
        self.words += words(&joined).count();
        for run in joined.split(|c: char| !c.is_alphabetic()) {
            let n = run.chars().count();
            self.letters += n;
            if n >= 20 {
                self.glued_letters += n;
            }
        }
        for para in joined.split("\n\n").skip(1) {
            self.paragraph_breaks += 1;
            if para
                .chars()
                .next()
                .is_some_and(|c| c.is_lowercase() || ",.;)".contains(c))
            {
                self.broken_breaks += 1;
            }
        }
        for s in joined.unicode_sentences() {
            let n = s.trim().chars().count();
            if n == 0 {
                continue;
            }
            self.sentences += 1;
            self.sentence_chars.push(n);
            if n < 25 {
                self.fragment_sentences += 1;
            }
        }
        self.hyphen_residue += hyphen_residue(&joined);
        for c in joined.chars() {
            self.chars += 1;
            if c == '\u{FFFD}'
                || (c.is_control() && c != '\n' && c != '\t')
                || ('\u{E000}'..='\u{F8FF}').contains(&c)
            {
                self.bad_chars += 1;
                *self.bad_kinds.entry(c).or_default() += 1;
            }
        }
    }

    fn cells(&self) -> String {
        let pct = |a: usize, b: usize| {
            if b == 0 {
                0.0
            } else {
                100.0 * a as f64 / b as f64
            }
        };
        let per = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 / b as f64 };
        let mut lens = self.sentence_chars.clone();
        lens.sort_unstable();
        format!(
            "{:.0}% | {:.0} | {:.2}% | {:.1} | {:.0}% | {} | {:.0}% | {:.1} | {:.2}%",
            pct(self.empty_pages, self.pages),
            per(self.raw_line_chars, self.raw_lines),
            pct(self.glued_letters, self.letters),
            per(self.paragraph_breaks, self.pages),
            pct(self.broken_breaks, self.paragraph_breaks),
            lens.get(lens.len() / 2).copied().unwrap_or(0),
            pct(self.fragment_sentences, self.sentences),
            1000.0 * per(self.hyphen_residue, self.words),
            pct(self.bad_chars, self.chars),
        )
    }

    fn top_bad_chars(&self) -> String {
        let mut kinds: Vec<_> = self.bad_kinds.iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(a.1));
        let kinds: Vec<String> = kinds
            .iter()
            .take(5)
            .map(|(c, n)| format!("U+{:04X}×{n}", **c as u32))
            .collect();
        if kinds.is_empty() {
            "none".into()
        } else {
            kinds.join(", ")
        }
    }
}

/// Alphabetic tokens with surrounding punctuation trimmed, lowercased.
fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|t| !t.is_empty() && t.chars().all(char::is_alphabetic))
        .map(str::to_lowercase)
}

/// Counts `letter- letter` and `letter\u{2} letter`: a word split across a
/// line and joined back with a space.
fn hyphen_residue(text: &str) -> usize {
    let c: Vec<char> = text.chars().collect();
    c.windows(4)
        .filter(|w| {
            w[0].is_lowercase()
                && matches!(w[1], '-' | '\u{2}')
                && w[2] == ' '
                && w[3].is_lowercase()
        })
        .count()
}

fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut m: HashMap<String, usize> = HashMap::new();
    for w in words(text) {
        *m.entry(w).or_default() += 1;
    }
    m
}

/// Counts of consecutive word pairs, so word order matters.
fn bigram_counts(text: &str) -> HashMap<String, usize> {
    let ws: Vec<String> = words(text).collect();
    let mut m: HashMap<String, usize> = HashMap::new();
    for pair in ws.windows(2) {
        *m.entry(format!("{} {}", pair[0], pair[1])).or_default() += 1;
    }
    m
}

/// Word-multiset F1 between two extractions of the same pages.
fn agreement(a: &HashMap<String, usize>, b: &HashMap<String, usize>) -> f64 {
    let (na, nb): (usize, usize) = (a.values().sum(), b.values().sum());
    if na + nb == 0 {
        return 1.0;
    }
    let common: usize = a
        .iter()
        .map(|(w, n)| (*n).min(*b.get(w).unwrap_or(&0)))
        .sum();
    2.0 * common as f64 / (na + nb) as f64
}

pub fn pdfium() -> Result<Pdfium> {
    let bindings = Pdfium::bind_to_library(Pdfium::pdfium_platform_library_name_at_path("./"))
        .or_else(|_| Pdfium::bind_to_system_library())
        .map_err(|e| anyhow!("cannot load pdfium (libpdfium in the project root?): {e:?}"))?;
    Ok(Pdfium::new(bindings))
}

pub fn run(books: &[Book], out: &Path, args: &Args) -> Result<()> {
    let extractors: Vec<Extractor> = if args.extractors.is_empty() {
        ALL.to_vec()
    } else {
        args.extractors.clone()
    };
    let out = out.join("extraction");
    let samples_dir = out.join("samples");
    std::fs::create_dir_all(&samples_dir)?;
    let pdfium = pdfium()?;

    let mut table = String::from(
        "| book | extractor | empty pages | chars/raw line | glued text | ¶ breaks/page | broken ¶ | median sentence | fragments <25ch | hyphen residue /1k words | bad chars | coverage | agreement | order agreement |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let mut totals: HashMap<Extractor, Stats> = HashMap::new();
    let mut total_words: HashMap<Extractor, usize> = HashMap::new();
    let mut total_best = 0usize;
    let mut failures = String::new();

    for book in books {
        eprint!("{} …", book.label());
        let pages = sample_pages(page_count(&book.path)?, args.pages);
        let mut texts: Vec<(Extractor, Vec<String>)> = Vec::new();
        for &ex in &extractors {
            match extract(ex, &book.path, &pages, &pdfium) {
                Ok(t) => texts.push((ex, t)),
                Err(e) => {
                    eprint!(" [{} failed]", ex.name());
                    writeln!(failures, "- {} / {}: {e}", book.label(), ex.name())?;
                }
            }
            eprint!(" {}", ex.name());
        }
        eprintln!();

        let counts: Vec<HashMap<String, usize>> = texts
            .iter()
            .map(|(_, t)| word_counts(&t.join("\n")))
            .collect();
        let bigrams: Vec<HashMap<String, usize>> = texts
            .iter()
            .map(|(_, t)| bigram_counts(&t.join("\n")))
            .collect();
        let sizes: Vec<usize> = counts.iter().map(|c| c.values().sum()).collect();
        let best = sizes.iter().copied().max().unwrap_or(0).max(1);
        total_best += best;

        for (i, (ex, pages_text)) in texts.iter().enumerate() {
            let mut st = Stats::default();
            for t in pages_text {
                st.add_page(t);
                totals.entry(*ex).or_default().add_page(t);
            }
            *total_words.entry(*ex).or_default() += sizes[i];
            let others: Vec<f64> = (0..texts.len())
                .filter(|&j| j != i)
                .map(|j| agreement(&counts[i], &counts[j]))
                .collect();
            let order: Vec<f64> = (0..texts.len())
                .filter(|&j| j != i)
                .map(|j| agreement(&bigrams[i], &bigrams[j]))
                .collect();
            let mean = |v: &[f64]| {
                if v.is_empty() {
                    "–".to_string()
                } else {
                    format!("{:.2}", v.iter().sum::<f64>() / v.len() as f64)
                }
            };
            let (agree, order) = (mean(&others), mean(&order));
            let label = if i == 0 {
                format!("{} ({})", book.label(), tagged(&book.path))
            } else {
                String::new()
            };
            writeln!(
                table,
                "| {label} | {} | {} | {:.0}% | {agree} | {order} |",
                ex.name(),
                st.cells(),
                100.0 * sizes[i] as f64 / best as f64,
            )?;
        }
        write_samples(&samples_dir, book, &pages, &texts, args.show)?;
    }

    for &ex in &extractors {
        if let Some(st) = totals.get(&ex) {
            let cov = 100.0 * *total_words.get(&ex).unwrap_or(&0) as f64 / total_best.max(1) as f64;
            let label = if ex == extractors[0] {
                "**all books**"
            } else {
                ""
            };
            writeln!(
                table,
                "| {label} | {} | {} | {cov:.0}% | | |",
                ex.name(),
                st.cells()
            )?;
        }
    }
    writeln!(table, "\nMost common bad chars:")?;
    for &ex in &extractors {
        if let Some(st) = totals.get(&ex) {
            writeln!(table, "- {}: {}", ex.name(), st.top_bad_chars())?;
        }
    }
    if !failures.is_empty() {
        writeln!(table, "\nFailures:\n{failures}")?;
    }

    let report = format!(
        "# Extraction check\n\n\
         {} pages sampled per book from the middle 80%. Text is measured after \
         `join_wrapped_lines`, except chars/raw line. Full page dumps: `samples/`.\n\n\
         - **empty pages**: under 100 non-space chars (failed extraction, or a figure page)\n\
         - **chars/raw line**: average line length before joining. ~60–90 is a normal printed line; \
           far less means one word or glyph per line, far more means newlines are missing\n\
         - **glued text**: share of letters in runs of 20+ letters, i.e. missing spaces between words\n\
         - **¶ breaks/page**: paragraph breaks (blank lines) that survive joining. 0 means every page becomes one paragraph. \
           Check the samples to see whether they fall at real paragraphs\n\
         - **broken ¶**: share of those breaks followed by a lowercase letter or `,.;)`, i.e. mid-sentence\n\
         - **median sentence / fragments**: from Unicode sentence splitting of the joined text\n\
         - **hyphen residue**: `exam- ple` left by joining a word split over lines\n\
         - **bad chars**: U+FFFD, control and private-use chars (undecodable fonts, extractor markers)\n\
         - **coverage**: words found relative to the extractor that found the most on the same pages\n\
         - **agreement**: mean word-overlap F1 with the other extractors on the same pages\n\
         - **order agreement**: the same on consecutive word pairs; low when words are right but out of order\n\n{table}",
        args.pages
    );
    std::fs::write(out.join("report.md"), &report)?;
    println!("{table}");
    println!("Report: {}", out.join("report.md").display());
    println!("Samples: {}", samples_dir.display());
    Ok(())
}

/// Writes `show` pages per book: each extractor's raw and joined text, with
/// line ends and kept paragraph breaks marked.
fn write_samples(
    dir: &Path,
    book: &Book,
    pages: &[u32],
    texts: &[(Extractor, Vec<String>)],
    show: usize,
) -> Result<()> {
    let mut md = format!(
        "# {}\n\n⏎ = newline from the extractor. ¶ = paragraph break kept by join_wrapped_lines.\n\n",
        book.label()
    );
    let n = pages.len();
    let show = show.min(n).max(1);
    for i in (0..show).map(|k| k * n / show) {
        writeln!(md, "## Page {}\n", pages[i])?;
        for (ex, t) in texts {
            let raw = &t[i];
            let marked = raw.replace("\r\n", "\n").replace('\n', "⏎\n");
            writeln!(
                md,
                "### {}: raw\n\n```text\n{}\n```\n",
                ex.name(),
                marked.trim_end()
            )?;
            let joined = join_wrapped_lines(raw).replace("\n\n", "\n\n¶ ");
            writeln!(
                md,
                "### {}: after join_wrapped_lines\n\n```text\n{joined}\n```\n",
                ex.name()
            )?;
        }
    }
    std::fs::write(dir.join(format!("{}__{}.md", book.subject, book.name)), md)?;
    Ok(())
}

#[derive(ClapArgs)]
pub struct SpeedArgs {
    /// Extractors to time (default: all).
    #[arg(long, value_enum, value_delimiter = ',')]
    extractors: Vec<Extractor>,
    /// Also time embedding the book's chunks (the other big cost of an upload).
    #[arg(long)]
    embed: bool,
}

/// Times extracting every page of each book with each extractor, including
/// opening the file.
pub fn speed(books: &[Book], args: &SpeedArgs) -> Result<()> {
    let extractors: Vec<Extractor> = if args.extractors.is_empty() {
        ALL.to_vec()
    } else {
        args.extractors.clone()
    };
    let pdfium = pdfium()?;
    let names: Vec<&str> = extractors.iter().map(|e| e.name()).collect();
    println!(
        "| book | pages | {} |{}",
        names.join(" | "),
        if args.embed { " embed chunks |" } else { "" }
    );
    println!(
        "|---|---|{}{}",
        "---|".repeat(names.len()),
        if args.embed { "---|" } else { "" }
    );
    let mut totals = vec![Duration::ZERO; extractors.len()];
    for book in books {
        let n = page_count(&book.path)?;
        let all: Vec<u32> = (1..=n).collect();
        let mut cells = Vec::new();
        for (i, &ex) in extractors.iter().enumerate() {
            let t = Instant::now();
            let ok = extract(ex, &book.path, &all, &pdfium).is_ok();
            let d = t.elapsed();
            totals[i] += d;
            cells.push(if ok {
                format!("{:.2}s", d.as_secs_f64())
            } else {
                "failed".into()
            });
        }
        let mut embed_cell = String::new();
        if args.embed {
            let chunks = vb::chunk::extract_and_chunk(vb::extract::PdfSource::Path(
                book.path.to_string_lossy().to_string(),
            ))?;
            let count = chunks.len();
            let t = Instant::now();
            vb::embed::get_embeddings(chunks)?;
            embed_cell = format!(" {:.1}s ({count} chunks) |", t.elapsed().as_secs_f64());
        }
        println!(
            "| {} | {n} | {} |{embed_cell}",
            book.label(),
            cells.join(" | ")
        );
    }
    let totals: Vec<String> = totals
        .iter()
        .map(|d| format!("**{:.1}s**", d.as_secs_f64()))
        .collect();
    println!("| **total** | | {} |", totals.join(" | "));
    Ok(())
}
