//! Does search bring back the passage that answers a question? Runs every
//! question in eval/queries.json through the app's own pipeline: chunks are
//! embedded with `embed::get_embeddings`, stored with
//! `qdrant::store_embeddings`, and searched with `qdrant::run_query` (top 5,
//! filtered to the question's book), in a temporary Qdrant collection.
//!
//! A result is a hit when its text contains the question's answer span,
//! compared on letters and digits only (case, spacing and punctuation
//! ignored). Reported per strategy, and split by question style:
//! - reachable: questions whose answer lies inside a single chunk at all.
//!   No search can do better; an answer split across two chunks or dropped
//!   by `is_valid_chunk` is lost before search starts.
//! - hit@1, hit@5: answer in the first result, or in any of the top 5
//! - MRR: mean of 1/rank of the first hit (0 when there is none)
//! - chars returned: total text in the top 5, so a strategy cannot win just
//!   by returning more text

use crate::chunking::{BookPages, Strategy, load_corpus, strategies};
use crate::corpus::Book;
use anyhow::{Context, Result, anyhow};
use clap::Args as ClapArgs;
use qdrant_client::Qdrant;
use qdrant_client::qdrant::value::Kind;
use serde::Deserialize;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const COLLECTION: &str = "vb_eval";

#[derive(ClapArgs)]
pub struct Args {
    /// Questions file.
    #[arg(long, default_value = "eval/queries.json")]
    queries: PathBuf,
    /// Qdrant gRPC URL.
    #[arg(long, default_value = "http://localhost:6334")]
    qdrant: String,
    /// Blocks of consecutive pages sampled per book (same as `chunking`).
    #[arg(long, default_value_t = 3)]
    blocks: u32,
    /// Pages per block (same as `chunking`).
    #[arg(long, default_value_t = 10)]
    block_len: u32,
    /// Strategies to run (default: all).
    #[arg(long, value_delimiter = ',')]
    strategies: Vec<String>,
}

#[derive(Deserialize, Clone)]
struct Query {
    book: String,
    page: u16,
    question: String,
    answer: String,
    #[serde(default)]
    style: Option<String>,
}

impl Query {
    fn style(&self) -> &str {
        self.style.as_deref().unwrap_or("sentence")
    }
}

/// Letters and digits only, lowercased: how answers are compared.
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

struct Hit {
    page: i64,
    text: String,
    contains_answer: bool,
}

struct QueryResult {
    query: Query,
    reachable: bool,
    results: Vec<Hit>,
}

impl QueryResult {
    fn first_hit(&self) -> Option<usize> {
        self.results.iter().position(|h| h.contains_answer)
    }
}

#[derive(Default)]
struct Score {
    n: usize,
    reachable: usize,
    hit1: usize,
    hit5: usize,
    rr: f64,
    chars: usize,
}

impl Score {
    fn add(&mut self, r: &QueryResult) {
        self.n += 1;
        self.reachable += r.reachable as usize;
        match r.first_hit() {
            Some(0) => {
                self.hit1 += 1;
                self.hit5 += 1;
                self.rr += 1.0;
            }
            Some(i) => {
                self.hit5 += 1;
                self.rr += 1.0 / (i + 1) as f64;
            }
            None => {}
        }
        self.chars += r
            .results
            .iter()
            .map(|h| h.text.chars().count())
            .sum::<usize>();
    }

    fn cells(&self) -> String {
        let pct = |a: usize| 100.0 * a as f64 / self.n.max(1) as f64;
        format!(
            "{} | {:.0}% | {:.0}% | {:.0}% | {:.2} | {}",
            self.n,
            pct(self.reachable),
            pct(self.hit1),
            pct(self.hit5),
            self.rr / self.n.max(1) as f64,
            self.chars / self.n.max(1)
        )
    }
}

pub fn run(books: &[Book], out: &Path, args: &Args) -> Result<()> {
    let out = out.join("retrieval");
    std::fs::create_dir_all(&out)?;
    let mut chosen: Vec<Strategy> = strategies();
    if !args.strategies.is_empty() {
        chosen.retain(|s| args.strategies.iter().any(|n| n == s.name));
        anyhow::ensure!(!chosen.is_empty(), "no such strategy");
    }

    let queries: Vec<Query> = serde_json::from_str(
        &std::fs::read_to_string(&args.queries)
            .with_context(|| format!("reading {}", args.queries.display()))?,
    )?;
    let corpus = load_corpus(books, args.blocks, args.block_len)?;

    // Every answer must be on its page in the sampled text, or the question
    // tests nothing.
    let mut usable = Vec::new();
    let mut skipped = Vec::new();
    for q in &queries {
        let Some(book) = corpus.iter().find(|b| b.label == q.book) else {
            continue;
        };
        let on_page = book
            .pages
            .iter()
            .any(|p| p.page_num == q.page && norm(&p.content).contains(&norm(&q.answer)));
        if on_page {
            usable.push(q.clone())
        } else {
            skipped.push(q.clone())
        }
    }
    eprintln!(
        "{} questions for the selected books; {} skipped (answer not on its page)",
        usable.len() + skipped.len(),
        skipped.len()
    );
    anyhow::ensure!(
        !usable.is_empty(),
        "no usable questions for the selected books"
    );

    let runtime = tokio::runtime::Runtime::new()?;
    let client = Qdrant::from_url(&args.qdrant)
        .build()
        .map_err(|e| anyhow!("cannot create Qdrant client for {}: {e}", args.qdrant))?;
    runtime.block_on(client.health_check()).map_err(|e| {
        anyhow!(
            "Qdrant is not reachable at {} (is it running?): {e}",
            args.qdrant
        )
    })?;

    let mut summary = String::from(
        "| strategy | style | questions | reachable | hit@1 | hit@5 | MRR | chars returned |\n|---|---|---|---|---|---|---|---|\n",
    );
    let mut per_book = String::from(
        "| book | strategy | questions | reachable | hit@1 | hit@5 | MRR | chars returned |\n|---|---|---|---|---|---|---|---|\n",
    );

    for strategy in &chosen {
        eprintln!("strategy {}", strategy.name);
        let _ = runtime.block_on(client.delete_collection(COLLECTION));
        runtime.block_on(vb::qdrant::init_collection(&client, COLLECTION))?;

        let mut results = Vec::new();
        for book in &corpus {
            let book_queries: Vec<&Query> =
                usable.iter().filter(|q| q.book == book.label).collect();
            if book_queries.is_empty() {
                continue;
            }
            eprint!("  {} … ", book.label);
            results.extend(run_book(&runtime, &client, strategy, book, &book_queries)?);
            eprintln!("done");
        }
        let _ = runtime.block_on(client.delete_collection(COLLECTION));

        let mut by_style: HashMap<&str, Score> = HashMap::new();
        let mut all = Score::default();
        for r in &results {
            all.add(r);
            by_style.entry(r.query.style()).or_default().add(r);
        }
        writeln!(summary, "| {} | all | {} |", strategy.name, all.cells())?;
        let mut styles: Vec<_> = by_style.into_iter().collect();
        styles.sort_by_key(|(s, _)| *s);
        for (style, score) in styles {
            writeln!(summary, "| | {style} | {} |", score.cells())?;
        }
        for book in &corpus {
            let mut sc = Score::default();
            results
                .iter()
                .filter(|r| r.query.book == book.label)
                .for_each(|r| sc.add(r));
            if sc.n > 0 {
                writeln!(
                    per_book,
                    "| {} | {} | {} |",
                    book.label,
                    strategy.name,
                    sc.cells()
                )?;
            }
        }
        write_results(
            &out.join(format!("{}.md", strategy.name)),
            strategy.name,
            &results,
        )?;
    }

    let mut skipped_md = String::new();
    for q in &skipped {
        writeln!(skipped_md, "- {} p.{}: {}", q.book, q.page, q.question)?;
    }
    let report = format!(
        "# Retrieval eval\n\n\
         Questions from `{}`, run through `embed::get_embeddings`, `qdrant::store_embeddings` and \
         `qdrant::run_query` (top 5, filtered to the question's book) on the pages `chunking` samples.\n\n\
         - **reachable**: answer lies inside one chunk, the ceiling for any search\n\
         - **hit@1 / hit@5**: answer in the first result / in the top 5\n\
         - **MRR**: mean of 1/rank of the first hit\n\
         - **chars returned**: text in the top 5 results, per question\n\n\
         ## Summary\n\n{summary}\n## Per book\n\n{per_book}\n\
         Every question with its top 5 results: `<strategy>.md`.\n{}",
        args.queries.display(),
        if skipped.is_empty() {
            String::new()
        } else {
            format!("\n## Skipped (answer not on its page in the sampled text)\n\n{skipped_md}")
        }
    );
    std::fs::write(out.join("report.md"), &report)?;
    println!("{summary}");
    println!("Report: {}", out.join("report.md").display());
    Ok(())
}

/// Chunks, embeds and stores one book, then asks its questions.
fn run_book(
    runtime: &tokio::runtime::Runtime,
    client: &Qdrant,
    strategy: &Strategy,
    book: &BookPages,
    queries: &[&Query],
) -> Result<Vec<QueryResult>> {
    let chunks = (strategy.run)(&book.pages);
    let chunk_texts: Vec<String> = chunks.iter().map(|c| norm(&c.content)).collect();
    let embeddings = vb::embed::get_embeddings(chunks)?;
    let file = runtime.block_on(vb::qdrant::store_embeddings(
        client,
        COLLECTION,
        &book.file_stem,
        embeddings,
    ))?;

    let mut out = Vec::new();
    for q in queries {
        let answer = norm(&q.answer);
        let resp = runtime.block_on(vb::qdrant::run_query(
            client,
            COLLECTION,
            &file,
            &q.question,
        ))?;
        let results = resp
            .result
            .into_iter()
            .map(|point| {
                let text = point
                    .payload
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let page = match point.payload.get("page").and_then(|v| v.kind.clone()) {
                    Some(Kind::DoubleValue(d)) => d as i64,
                    Some(Kind::IntegerValue(i)) => i,
                    _ => 0,
                };
                let contains_answer = norm(&text).contains(&answer);
                Hit {
                    page,
                    text,
                    contains_answer,
                }
            })
            .collect();
        out.push(QueryResult {
            query: (*q).clone(),
            reachable: chunk_texts.iter().any(|c| c.contains(&answer)),
            results,
        });
    }
    Ok(out)
}

/// Every question with its top 5 results, hits marked ✓.
fn write_results(path: &Path, strategy: &str, results: &[QueryResult]) -> Result<()> {
    let mut md = format!("# {strategy}: retrieval results\n\n✓ = result contains the answer.\n\n");
    for r in results {
        let q = &r.query;
        let verdict = match r.first_hit() {
            Some(i) => format!("hit at rank {}", i + 1),
            None if r.reachable => "miss".to_string(),
            None => "miss (answer is not inside any one chunk)".to_string(),
        };
        writeln!(
            md,
            "## {} ({})\n\n{} p.{} · {verdict}\n\n**Answer:** {}\n",
            q.question,
            q.style(),
            q.book,
            q.page,
            q.answer
        )?;
        for (i, h) in r.results.iter().enumerate() {
            let mark = if h.contains_answer { "✓" } else { " " };
            let preview: String = h.text.chars().take(300).collect();
            let more = if h.text.chars().count() > 300 {
                "…"
            } else {
                ""
            };
            writeln!(
                md,
                "{}. {mark} p.{} · {} chars\n\n   > {}{more}\n",
                i + 1,
                h.page,
                h.text.chars().count(),
                preview.replace('\n', " ")
            )?;
        }
    }
    std::fs::write(path, md)?;
    Ok(())
}
