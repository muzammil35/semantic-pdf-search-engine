//! How good are a chunker's chunks? Two kinds of measurement, both written
//! out with the chunks themselves so every number can be checked by eye.
//!
//! 1. Chunk stats on real pages (blocks of consecutive pages per book):
//!    sizes, how many chunks start or end mid-sentence, how much of the text
//!    ends up in chunks, how many chunks cross a page break.
//!
//! 2. Stitched-passage test, where the right answer is known. Passages of a
//!    few sentences are cut from different books, or from far-apart pages of
//!    one book, and joined into one document. A chunk that holds text from
//!    two passages mixes two ideas. Measured:
//!    - purity: share of a chunk's text from its main passage
//!    - pure chunks: chunks with at least 95% from one passage
//!    - seams found: passage boundaries a chunk boundary lands on (±25 bytes)
//!    - chunks per passage: guards against "pure" by cutting everything tiny
//!
//!    Run twice: with seams as paragraph breaks (how topic changes usually
//!    look in a book) and hidden behind a single space (no layout hint, so
//!    only the text itself can reveal the change of topic).

use crate::corpus::{Book, sample_blocks};
use anyhow::Result;
use clap::Args as ClapArgs;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;
use vb::chunk::Chunk;
use vb::extract::{Page, PdfSource, extract_pages_filtered};

/// A chunker under test.
pub struct Strategy {
    pub name: &'static str,
    pub run: fn(&[Page]) -> Result<Vec<Chunk>>,
}

/// Every strategy in `vb::strategies`, page-local and cross-page
/// (`-xpage`). See eval/strategies.md.
pub fn strategies() -> Vec<Strategy> {
    use vb::strategies as s;
    vec![
        Strategy {
            name: "fixed-500",
            run: |p| Ok(s::fixed(p, false)),
        },
        Strategy {
            name: "fixed-500-xpage",
            run: |p| Ok(s::fixed(p, true)),
        },
        // Size controls: fixed chunks as large as the other strategies'
        // results, to tell what size alone does to retrieval.
        Strategy {
            name: "fixed-650",
            run: |p| Ok(s::fixed_size(p, false, 650)),
        },
        Strategy {
            name: "fixed-650-xpage",
            run: |p| Ok(s::fixed_size(p, true, 650)),
        },
        Strategy {
            name: "fixed-800",
            run: |p| Ok(s::fixed_size(p, false, 800)),
        },
        Strategy {
            name: "fixed-800-xpage",
            run: |p| Ok(s::fixed_size(p, true, 800)),
        },
        Strategy {
            name: "paragraph",
            run: |p| Ok(s::paragraph(p, false)),
        },
        Strategy {
            name: "paragraph-xpage",
            run: |p| Ok(s::paragraph(p, true)),
        },
        Strategy {
            name: "semantic",
            run: |p| s::semantic(p, false),
        },
        Strategy {
            name: "semantic-xpage",
            run: |p| s::semantic(p, true),
        },
        Strategy {
            name: "parent-child",
            run: |p| Ok(s::parent_child(p, false)),
        },
        Strategy {
            name: "parent-child-xpage",
            run: |p| Ok(s::parent_child(p, true)),
        },
    ]
}

/// What a search returns for these chunks: the chunks themselves, or for
/// parent-child each distinct parent once, in order.
pub fn units(chunks: Vec<Chunk>) -> Vec<Chunk> {
    if !chunks.iter().any(|c| c.parent.is_some()) {
        return chunks;
    }
    let mut seen = std::collections::HashSet::new();
    chunks
        .into_iter()
        .filter_map(|c| {
            let p = c.parent?;
            seen.insert(p.id).then(|| Chunk {
                content: p.content.clone(),
                page: p.segments.first().map_or(c.page, |s| s.page),
                segments: p.segments.clone(),
                parent: None,
            })
        })
        .collect()
}

#[derive(ClapArgs)]
pub struct Args {
    /// Blocks of consecutive pages sampled per book.
    #[arg(long, default_value_t = 3)]
    blocks: u32,
    /// Pages per block.
    #[arg(long, default_value_t = 10)]
    block_len: u32,
    /// Stitched documents to build for each seam mode.
    #[arg(long, default_value_t = 100)]
    stitched: usize,
    /// Passages per stitched document.
    #[arg(long, default_value_t = 6)]
    passages: usize,
    /// Random seed for picking passages.
    #[arg(long, default_value_t = 7)]
    seed: u64,
    /// Strategies to run (default: all).
    #[arg(long, value_delimiter = ',')]
    strategies: Vec<String>,
}

pub struct BookPages {
    pub label: String,
    pub file_stem: String,
    pub pages: Vec<Page>,
}

/// Extracts the sampled blocks of pages of every book.
pub fn load_corpus(books: &[Book], blocks: u32, block_len: u32) -> Result<Vec<BookPages>> {
    let mut corpus = Vec::new();
    for book in books {
        eprint!("extracting {} … ", book.label());
        let doc_pages = pdf_page_count(&book.path)?;
        let wanted: std::collections::HashSet<u32> = sample_blocks(doc_pages, blocks, block_len)
            .into_iter()
            .collect();
        let pages = extract_pages_filtered(
            PdfSource::Path(book.path.to_string_lossy().to_string()),
            |p| wanted.contains(&p),
        )?;
        eprintln!("{} pages", pages.len());
        corpus.push(BookPages {
            label: book.label(),
            file_stem: format!("{}__{}", book.subject, book.name),
            pages,
        });
    }
    Ok(corpus)
}

#[derive(ClapArgs)]
pub struct PassagesArgs {
    /// Blocks of consecutive pages sampled per book (same as `chunking`).
    #[arg(long, default_value_t = 3)]
    blocks: u32,
    /// Pages per block (same as `chunking`).
    #[arg(long, default_value_t = 10)]
    block_len: u32,
    /// Paragraphs written out per book.
    #[arg(long, default_value_t = 10)]
    per_book: usize,
    #[arg(long, default_value_t = 7)]
    seed: u64,
}

/// Writes a random sample of prose paragraphs per book, with page numbers,
/// from the pages the chunking eval uses: material for writing retrieval
/// questions whose answers are in text the chunkers see.
pub fn passages(books: &[Book], out: &Path, args: &PassagesArgs) -> Result<()> {
    let dir = out.join("passages");
    std::fs::create_dir_all(&dir)?;
    let mut rng = Rng(args.seed.max(1));
    for book in load_corpus(books, args.blocks, args.block_len)? {
        let mut paras: Vec<(u16, &str)> = book
            .pages
            .iter()
            .flat_map(|p| p.content.split("\n\n").map(move |t| (p.page_num, t.trim())))
            .filter(|(_, t)| t.len() >= 300 && starts_like_prose(t))
            .collect();
        let mut md = format!("# {}\n\n", book.label);
        for _ in 0..args.per_book.min(paras.len()) {
            let (page, text) = paras.swap_remove(rng.below(paras.len()));
            md.push_str(&format!("## p.{page}\n\n{text}\n\n"));
        }
        std::fs::write(dir.join(format!("{}.md", book.file_stem)), md)?;
    }
    println!("Paragraphs: {}", dir.display());
    Ok(())
}

pub fn run(books: &[Book], out: &Path, args: &Args) -> Result<()> {
    let out = out.join("chunking");
    let mut chosen: Vec<Strategy> = strategies();
    if !args.strategies.is_empty() {
        chosen.retain(|s| args.strategies.iter().any(|n| n == s.name));
        anyhow::ensure!(
            !chosen.is_empty(),
            "no such strategy; known: {:?}",
            strategies().iter().map(|s| s.name).collect::<Vec<_>>()
        );
    }

    let corpus = load_corpus(books, args.blocks, args.block_len)?;

    let mut rng = Rng(args.seed.max(1));
    let pool = passage_pool(&corpus, &mut rng);
    let docs_para = stitch_docs(&pool, args.stitched, args.passages, "\n\n", &mut rng);
    let docs_hidden = stitch_docs(&pool, args.stitched, args.passages, " ", &mut rng);
    eprintln!(
        "{} candidate passages; {} stitched documents per seam mode",
        pool.len(),
        docs_para.len()
    );

    let mut summary = String::from(
        "| strategy | chunks | median chars | p10–p90 chars | starts mid-sentence | ends mid-sentence | text kept | cross-page | \
         purity ¶ | pure ¶ | seams found ¶ | chunks/passage ¶ | purity hidden | pure hidden | seams found hidden | chunks/passage hidden |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let mut per_book = String::from(
        "| book | strategy | chunks | median chars | starts mid | ends mid | text kept |\n|---|---|---|---|---|---|---|\n",
    );

    for strategy in &chosen {
        let dir = out.join("chunks").join(strategy.name);
        std::fs::create_dir_all(&dir)?;
        let mut all = ChunkStats::default();
        for book in &corpus {
            let chunks = units((strategy.run)(&book.pages)?);
            let mut st = ChunkStats::default();
            st.add(&book.pages, &chunks);
            all.add(&book.pages, &chunks);
            writeln!(
                per_book,
                "| {} | {} | {} |",
                book.label,
                strategy.name,
                st.cells_short()
            )?;
            write_chunks(
                &dir.join(format!("{}.md", book.file_stem)),
                &book.label,
                &chunks,
            )?;
        }

        let chunks_para = chunk_docs(strategy, &docs_para)?;
        let chunks_hidden = chunk_docs(strategy, &docs_hidden)?;
        let para = stitch_eval(&docs_para, &chunks_para);
        let hidden = stitch_eval(&docs_hidden, &chunks_hidden);
        let stitch_dir = out.join("stitched");
        std::fs::create_dir_all(&stitch_dir)?;
        write_stitch_samples(
            &stitch_dir.join(format!("{}.md", strategy.name)),
            strategy,
            (&docs_para, &chunks_para),
            (&docs_hidden, &chunks_hidden),
        )?;

        writeln!(
            summary,
            "| {} | {} | {} | {} |",
            strategy.name,
            all.cells_long(),
            para.cells(),
            hidden.cells()
        )?;
    }

    let report = format!(
        "# Chunking eval\n\n\
         Real pages: {} blocks of {} consecutive pages per book, from the middle 80%. \
         Stitched: {} documents of {} passages per seam mode (seed {}), from {} candidate passages.\n\n\
         - **starts / ends mid-sentence**: chunk starts with a lowercase letter or `,;:)`, or ends without `.?!:` \
           (ignoring closing quotes and brackets). Headings that end a chunk count as \"ends mid\".\n\
         - **text kept**: non-space chars in chunks ÷ on the pages. Below 100% is text no chunk holds; \
           above means chunks overlap.\n\
         - **purity**: share of a chunk's chars from the passage it has most of (char-weighted mean). \
           **pure**: chunks ≥95% from one passage.\n\
         - **seams found**: passage boundaries that some chunk starts within 25 bytes of.\n\
         - **chunks/passage**: low purity with few chunks per passage means chunks span ideas; \
           high purity only counts if chunks/passage stays reasonable.\n\
         - **¶** = seams are paragraph breaks; **hidden** = seams are a single space.\n\n\
         ## Summary\n\n{summary}\n## Per book\n\n{per_book}\n\
         Chunks: `chunks/<strategy>/`. Stitched documents with seams marked: `stitched/<strategy>.md`.\n",
        args.blocks,
        args.block_len,
        args.stitched,
        args.passages,
        args.seed,
        pool.len()
    );
    std::fs::create_dir_all(&out)?;
    std::fs::write(out.join("report.md"), &report)?;
    println!("{summary}");
    println!("Report: {}", out.join("report.md").display());
    Ok(())
}

fn pdf_page_count(path: &Path) -> Result<u32> {
    let doc = pdf_oxide::PdfDocument::open(path).map_err(|e| anyhow::anyhow!("pdf_oxide: {e}"))?;
    Ok(doc
        .page_count()
        .map_err(|e| anyhow::anyhow!("pdf_oxide: {e}"))? as u32)
}

// ---------- chunk stats on real pages ----------

#[derive(Default)]
struct ChunkStats {
    lens: Vec<usize>,
    starts_mid: usize,
    ends_mid: usize,
    cross_page: usize,
    chunk_chars: usize,
    page_chars: usize,
}

fn non_space(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

fn starts_mid(s: &str) -> bool {
    s.trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_lowercase() || ",;:)]".contains(c))
}

fn ends_mid(s: &str) -> bool {
    let t = s
        .trim_end()
        .trim_end_matches(|c: char| "\"'”’)]".contains(c));
    !t.chars().last().is_some_and(|c| ".?!:".contains(c))
}

impl ChunkStats {
    fn add(&mut self, pages: &[Page], chunks: &[Chunk]) {
        self.page_chars += pages.iter().map(|p| non_space(&p.content)).sum::<usize>();
        for c in chunks {
            self.lens.push(c.content.chars().count());
            self.chunk_chars += non_space(&c.content);
            self.starts_mid += starts_mid(&c.content) as usize;
            self.ends_mid += ends_mid(&c.content) as usize;
            self.cross_page += (c.segments.len() > 1) as usize;
        }
    }

    fn pct(&self, n: usize) -> f64 {
        100.0 * n as f64 / self.lens.len().max(1) as f64
    }

    fn quantile(&self, q: f64) -> usize {
        let mut v = self.lens.clone();
        v.sort_unstable();
        v.get(((v.len() as f64 - 1.0) * q).round() as usize)
            .copied()
            .unwrap_or(0)
    }

    fn kept(&self) -> f64 {
        100.0 * self.chunk_chars as f64 / self.page_chars.max(1) as f64
    }

    fn cells_short(&self) -> String {
        format!(
            "{} | {} | {:.0}% | {:.0}% | {:.0}%",
            self.lens.len(),
            self.quantile(0.5),
            self.pct(self.starts_mid),
            self.pct(self.ends_mid),
            self.kept()
        )
    }

    fn cells_long(&self) -> String {
        format!(
            "{} | {} | {}–{} | {:.0}% | {:.0}% | {:.0}% | {:.0}%",
            self.lens.len(),
            self.quantile(0.5),
            self.quantile(0.1),
            self.quantile(0.9),
            self.pct(self.starts_mid),
            self.pct(self.ends_mid),
            self.kept(),
            self.pct(self.cross_page)
        )
    }
}

fn write_chunks(path: &Path, label: &str, chunks: &[Chunk]) -> Result<()> {
    let mut md = format!("# {label}: {} chunks\n\n", chunks.len());
    for (i, c) in chunks.iter().enumerate() {
        let mut flags = Vec::new();
        if starts_mid(&c.content) {
            flags.push("starts mid-sentence");
        }
        if ends_mid(&c.content) {
            flags.push("ends mid-sentence");
        }
        writeln!(
            md,
            "### #{i} · p.{} · {} chars{}\n\n```text\n{}\n```\n",
            c.segments
                .iter()
                .map(|s| s.page.to_string())
                .collect::<Vec<_>>()
                .join("+"),
            c.content.chars().count(),
            if flags.is_empty() {
                String::new()
            } else {
                format!(" · {}", flags.join(", "))
            },
            c.content
        )?;
    }
    std::fs::write(path, md)?;
    Ok(())
}

// ---------- stitched-passage test ----------

struct Passage {
    book: usize,
    page: u16,
    text: String,
}

/// A paragraph that can stand alone as a passage: starts with a capital
/// letter (not a sentence carried over from the previous page, nor a
/// numbered exercise) and is not a figure or table caption.
fn starts_like_prose(para: &str) -> bool {
    let t = para.trim_start();
    let caption = ["FIGURE", "Figure", "TABLE", "Table"]
        .iter()
        .any(|w| t.starts_with(w));
    t.chars().next().is_some_and(char::is_uppercase) && !caption
}

/// Every prose paragraph of 3+ sentences and 200+ chars yields one passage:
/// its first 2–5 sentences.
fn passage_pool(corpus: &[BookPages], rng: &mut Rng) -> Vec<Passage> {
    let mut pool = Vec::new();
    for (b, book) in corpus.iter().enumerate() {
        for page in &book.pages {
            for para in page.content.split("\n\n") {
                let sentences: Vec<&str> = para
                    .unicode_sentences()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if sentences.len() < 3 || para.len() < 200 || !starts_like_prose(para) {
                    continue;
                }
                let k = 2 + rng.below(4).min(sentences.len() - 2);
                pool.push(Passage {
                    book: b,
                    page: page.page_num,
                    text: sentences[..k].join(" "),
                });
            }
        }
    }
    pool
}

struct StitchedDoc {
    text: String,
    /// Byte range of each passage in `text`, and where it came from.
    passages: Vec<(usize, usize, usize)>,
}

/// Neighbouring passages come from different books, or from pages of one
/// book at least 20 apart, so each seam is a change of topic.
fn stitch_docs(
    pool: &[Passage],
    n: usize,
    per_doc: usize,
    sep: &str,
    rng: &mut Rng,
) -> Vec<StitchedDoc> {
    let mut docs = Vec::new();
    if pool.len() < per_doc {
        return docs;
    }
    for _ in 0..n {
        let mut chosen: Vec<usize> = Vec::new();
        let mut tries = 0;
        while chosen.len() < per_doc && tries < 10_000 {
            tries += 1;
            let i = rng.below(pool.len());
            if chosen.contains(&i) {
                continue;
            }
            if let Some(&prev) = chosen.last() {
                let (a, b) = (&pool[prev], &pool[i]);
                if a.book == b.book && (a.page as i32 - b.page as i32).abs() < 20 {
                    continue;
                }
            }
            chosen.push(i);
        }
        let mut text = String::new();
        let mut passages = Vec::new();
        for (k, &i) in chosen.iter().enumerate() {
            if k > 0 {
                text.push_str(sep);
            }
            let start = text.len();
            text.push_str(&pool[i].text);
            passages.push((start, text.len(), i));
        }
        docs.push(StitchedDoc { text, passages });
    }
    docs
}

#[derive(Default)]
struct StitchStats {
    chunk_chars: usize,
    main_chars: usize,
    chunks: usize,
    pure: usize,
    seams: usize,
    seams_found: usize,
    passages: usize,
    unlocated: usize,
}

impl StitchStats {
    fn cells(&self) -> String {
        format!(
            "{:.2} | {:.0}% | {:.0}% | {:.1}{}",
            self.main_chars as f64 / self.chunk_chars.max(1) as f64,
            100.0 * self.pure as f64 / self.chunks.max(1) as f64,
            100.0 * self.seams_found as f64 / self.seams.max(1) as f64,
            self.chunks as f64 / self.passages.max(1) as f64,
            if self.unlocated > 0 {
                format!(" ({} chunks not found in text)", self.unlocated)
            } else {
                String::new()
            }
        )
    }
}

/// Byte ranges of each chunk in `text`, found in order. Overlapping chunks
/// are allowed, so each search starts at the previous chunk's start.
fn locate(text: &str, chunks: &[Chunk]) -> Vec<Option<(usize, usize)>> {
    let mut from = 0;
    chunks
        .iter()
        .map(|c| {
            let pos = text[from..].find(c.content.as_str()).map(|p| p + from)?;
            from = pos;
            Some((pos, pos + c.content.len()))
        })
        .collect()
}

/// Chunks all stitched documents in one call, as one book whose pages are
/// the documents, so a strategy sees as much text as in a real book (the
/// semantic threshold is a percentile over everything it is given). Page
/// numbers skip by two so cross-page strategies never join two documents.
fn chunk_docs(strategy: &Strategy, docs: &[StitchedDoc]) -> Result<Vec<Vec<Chunk>>> {
    let pages: Vec<Page> = docs
        .iter()
        .enumerate()
        .map(|(i, d)| Page {
            content: d.text.clone(),
            page_num: (2 * i + 1) as u16,
            ..Default::default()
        })
        .collect();
    let mut per_doc: Vec<Vec<Chunk>> = vec![Vec::new(); docs.len()];
    for c in units((strategy.run)(&pages)?) {
        per_doc[(c.page as usize - 1) / 2].push(c);
    }
    Ok(per_doc)
}

fn stitch_eval(docs: &[StitchedDoc], chunks: &[Vec<Chunk>]) -> StitchStats {
    let mut st = StitchStats::default();
    for (doc, chunks) in docs.iter().zip(chunks) {
        let ranges = locate(&doc.text, chunks);
        st.passages += doc.passages.len();
        st.seams += doc.passages.len().saturating_sub(1);
        let starts: Vec<usize> = ranges.iter().flatten().map(|r| r.0).collect();
        for &(s, _, _) in doc.passages.iter().skip(1) {
            if starts.iter().any(|&c| c.abs_diff(s) <= 25) {
                st.seams_found += 1;
            }
        }
        for r in &ranges {
            let Some((cs, ce)) = *r else {
                st.unlocated += 1;
                continue;
            };
            let main = doc
                .passages
                .iter()
                .map(|&(ps, pe, _)| ce.min(pe).saturating_sub(cs.max(ps)))
                .max()
                .unwrap_or(0);
            st.chunks += 1;
            st.chunk_chars += ce - cs;
            st.main_chars += main;
            if main as f64 >= 0.95 * (ce - cs) as f64 {
                st.pure += 1;
            }
        }
    }
    st
}

/// The first few stitched documents per seam mode, chunk by chunk, with ‖
/// where one passage ends and the next begins.
fn write_stitch_samples(
    path: &Path,
    strategy: &Strategy,
    para: (&[StitchedDoc], &[Vec<Chunk>]),
    hidden: (&[StitchedDoc], &[Vec<Chunk>]),
) -> Result<()> {
    let mut md = format!(
        "# {}: stitched documents\n\n‖ marks a seam between passages from different sources.\n\n",
        strategy.name
    );
    for (mode, (docs, all_chunks)) in [
        ("seams as paragraph breaks", para),
        ("hidden seams", hidden),
    ] {
        writeln!(md, "## {mode}\n")?;
        for (d, (doc, chunks)) in docs.iter().zip(all_chunks).take(3).enumerate() {
            writeln!(md, "### Document {d}\n")?;
            let seams: Vec<usize> = doc.passages.iter().skip(1).map(|p| p.0).collect();
            for (i, (c, r)) in chunks.iter().zip(locate(&doc.text, chunks)).enumerate() {
                let Some((cs, ce)) = r else {
                    writeln!(md, "chunk {i}: not found in document text\n")?;
                    continue;
                };
                let mut shares: HashMap<usize, usize> = HashMap::new();
                for (k, &(ps, pe, _)) in doc.passages.iter().enumerate() {
                    let o = ce.min(pe).saturating_sub(cs.max(ps));
                    if o > 0 {
                        shares.insert(k, o);
                    }
                }
                let mut shares: Vec<_> = shares.into_iter().collect();
                shares.sort();
                let desc: Vec<String> = shares
                    .iter()
                    .map(|(k, o)| format!("passage {k}: {o}"))
                    .collect();
                let mut marked = String::new();
                for (j, ch) in c.content.char_indices() {
                    if seams.contains(&(cs + j)) {
                        marked.push_str(" ‖ ");
                    }
                    marked.push(ch);
                }
                writeln!(
                    md,
                    "**chunk {i}** ({} bytes; {})\n\n```text\n{}\n```\n",
                    ce - cs,
                    desc.join(", "),
                    marked
                )?;
            }
        }
    }
    std::fs::write(path, md)?;
    Ok(())
}

/// xorshift64*: small, seeded, reproducible.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[derive(ClapArgs)]
pub struct TimingArgs {
    /// Strategies to time (default: fixed-500, parent-child-xpage, semantic, semantic-xpage).
    #[arg(long, value_delimiter = ',')]
    strategies: Vec<String>,
}

/// What an upload costs per strategy, on whole books: extraction once,
/// then for each strategy the chunking time (for semantic, this includes
/// embedding every sentence window) and the time to embed the chunks that
/// go into Qdrant. Also counts parents that are only a heading (short, no
/// closing punctuation).
pub fn timing(books: &[Book], args: &TimingArgs) -> Result<()> {
    use std::time::Instant;
    let names: Vec<String> = if args.strategies.is_empty() {
        [
            "fixed-500",
            "parent-child-xpage",
            "semantic",
            "semantic-xpage",
        ]
        .map(String::from)
        .to_vec()
    } else {
        args.strategies.clone()
    };
    let all = strategies();
    println!(
        "| book | pages | extract | strategy | chunk | embed | total | vectors | heading-only parents |"
    );
    println!("|---|---|---|---|---|---|---|---|---|");
    for book in books {
        let t = Instant::now();
        let pages =
            vb::extract::extract_pages(PdfSource::Path(book.path.to_string_lossy().to_string()))?;
        let extract = t.elapsed().as_secs_f64();
        for name in &names {
            let Some(strategy) = all.iter().find(|s| s.name == name) else {
                anyhow::bail!("no such strategy: {name}");
            };
            let t = Instant::now();
            let chunks = (strategy.run)(&pages)?;
            let chunk = t.elapsed().as_secs_f64();
            let heading_only = {
                let mut seen = std::collections::HashSet::new();
                chunks
                    .iter()
                    .filter_map(|c| c.parent.as_ref())
                    .filter(|p| seen.insert(p.id))
                    .filter(|p| p.content.len() <= 100 && ends_mid(&p.content))
                    .count()
            };
            let vectors = chunks.len();
            let t = Instant::now();
            vb::embed::get_embeddings(chunks)?;
            let embed = t.elapsed().as_secs_f64();
            println!(
                "| {} | {} | {extract:.1}s | {name} | {chunk:.1}s | {embed:.1}s | {:.1}s | {vectors} | {} |",
                book.label(),
                pages.len(),
                extract + chunk + embed,
                if name.starts_with("parent-child") {
                    heading_only.to_string()
                } else {
                    "–".into()
                }
            );
        }
    }
    Ok(())
}

#[derive(ClapArgs)]
pub struct EmbedBenchArgs {
    /// Variants to run, by number (0 = the current setup, always run as
    /// the reference). Default: all.
    #[arg(long, value_delimiter = ',')]
    variants: Vec<usize>,
}

/// How fast the chunks of a book (fixed-500, whole book) embed under
/// different settings, and whether the vectors stay the same: the current
/// setup (int8 model, CPU, batches of 32 in page order) is the reference,
/// and every other variant is compared with it by cosine similarity per
/// chunk.
pub fn embed_bench(books: &[Book], args: &EmbedBenchArgs) -> Result<()> {
    use std::time::Instant;
    let book = books
        .first()
        .ok_or_else(|| anyhow::anyhow!("no book selected"))?;
    let pages =
        vb::extract::extract_pages(PdfSource::Path(book.path.to_string_lossy().to_string()))?;
    let texts: Vec<String> = vb::strategies::fixed(&pages, false)
        .into_iter()
        .map(|c| c.content)
        .collect();
    println!("{}: {} chunks\n", book.label(), texts.len());

    // Indices sorted by length, so each batch pads to a similar length.
    let mut by_len: Vec<usize> = (0..texts.len()).collect();
    by_len.sort_by_key(|&i| texts[i].len());

    let variants: [(&str, &str, bool, usize, bool); 7] = [
        (
            "int8, CPU, batch 32, page order (current)",
            "model_qint8_arm64.onnx",
            false,
            32,
            false,
        ),
        (
            "int8, CPU, batch 32, sorted by length",
            "model_qint8_arm64.onnx",
            false,
            32,
            true,
        ),
        (
            "int8, CPU, batch 128, sorted",
            "model_qint8_arm64.onnx",
            false,
            128,
            true,
        ),
        (
            "int8, CPU, batch 256, sorted",
            "model_qint8_arm64.onnx",
            false,
            256,
            true,
        ),
        (
            "int8, CoreML, batch 128, sorted",
            "model_qint8_arm64.onnx",
            true,
            128,
            true,
        ),
        (
            "fp32, CPU, batch 128, sorted",
            "model.onnx",
            false,
            128,
            true,
        ),
        (
            "fp32, CoreML, batch 128, sorted",
            "model.onnx",
            true,
            128,
            true,
        ),
    ];
    println!("| variant | seconds | chunks/s | speed-up | min cosine to current | mean cosine |");
    println!("|---|---|---|---|---|---|");
    let mut reference: Option<(f64, Vec<Vec<f32>>)> = None;
    for (v, (name, onnx, coreml, batch, sorted)) in variants.into_iter().enumerate() {
        if v > 0 && !args.variants.is_empty() && !args.variants.contains(&v) {
            continue;
        }
        eprintln!("variant {v}: {name}");
        let mut model = match vb::embed::load_model(onnx, coreml) {
            Ok(m) => m,
            Err(e) => {
                println!("| {name} | failed to load: {e} | | | | |");
                continue;
            }
        };
        model.embed(&texts[..8.min(texts.len())], Some(8))?; // warm-up
        let order: Vec<usize> = if sorted {
            by_len.clone()
        } else {
            (0..texts.len()).collect()
        };
        let ordered: Vec<&str> = order.iter().map(|&i| texts[i].as_str()).collect();
        let t = Instant::now();
        let out = model.embed(&ordered, Some(batch))?;
        let secs = t.elapsed().as_secs_f64();
        let mut vectors = vec![Vec::new(); texts.len()];
        for (k, v) in order.into_iter().zip(out) {
            vectors[k] = v;
        }
        let (speedup, min_cos, mean_cos) = match &reference {
            None => (1.0, 1.0, 1.0),
            Some((base_secs, base)) => {
                let cos: Vec<f32> = base
                    .iter()
                    .zip(&vectors)
                    .map(|(a, b)| cosine(a, b))
                    .collect();
                let min = cos.iter().copied().fold(f32::MAX, f32::min);
                let mean = cos.iter().sum::<f32>() / cos.len() as f32;
                (base_secs / secs, min, mean)
            }
        };
        println!(
            "| {name} | {secs:.1} | {:.0} | {speedup:.1}× | {min_cos:.4} | {mean_cos:.4} |",
            texts.len() as f64 / secs
        );
        if reference.is_none() {
            reference = Some((secs, vectors));
        }
    }
    Ok(())
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (na * nb).max(f32::MIN_POSITIVE)
}
