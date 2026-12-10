//! Evaluation harness for the extraction and chunking pipeline.
//!
//!   cargo run --release --bin eval -- extraction
//!   cargo run --release --bin eval -- chunking
//!   cargo run --release --bin eval -- retrieval   (needs Qdrant running)
//!   cargo run --release --bin eval -- --only biology/bd ask "how do we see"
//!
//! Every subcommand prints a summary and writes markdown under `eval/out/`
//! so the numbers can be checked against the text they came from.

mod chunking;
mod corpus;
mod extraction;
mod retrieval;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Evaluate PDF extraction and chunking on a corpus of textbooks")]
struct Cli {
    /// Corpus root: one subfolder per subject, PDFs inside.
    #[arg(long, default_value = "eval/corpus", global = true)]
    corpus: PathBuf,
    /// Where reports and samples are written.
    #[arg(long, default_value = "eval/out", global = true)]
    out: PathBuf,
    /// Only books whose path contains this text (e.g. a subject).
    #[arg(long, global = true)]
    only: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compare the pipeline's extraction (pdf_oxide) with alternatives,
    /// before and after `join_wrapped_lines`, on sampled pages of every book.
    Extraction(extraction::Args),
    /// Time full-book extraction with each extractor.
    Speed(extraction::SpeedArgs),
    /// Measure chunk quality: stats on real pages, and topic purity on
    /// stitched passages where the topic boundaries are known.
    Chunking(chunking::Args),
    /// Write a sample of prose paragraphs per book, for writing retrieval
    /// questions.
    Passages(chunking::PassagesArgs),
    /// Run the questions in eval/queries.json through embedding and Qdrant
    /// search for each chunking strategy (needs Qdrant running).
    Retrieval(retrieval::Args),
    /// Ask questions of whole books, indexed as the app does, and print
    /// the results' pages and text (needs Qdrant running).
    Ask(retrieval::AskArgs),
    /// Time an upload per chunking strategy on whole books: extraction,
    /// chunking and embedding.
    Timing(chunking::TimingArgs),
    /// Benchmark embedding settings (batching, sorting, Core ML) on one
    /// book's chunks, and check the vectors stay the same.
    EmbedBench(chunking::EmbedBenchArgs),
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let books = corpus::find_books(&cli.corpus, cli.only.as_deref())?;
    if books.is_empty() {
        anyhow::bail!("no PDFs found under {}", cli.corpus.display());
    }
    match cli.command {
        Command::Extraction(args) => extraction::run(&books, &cli.out, &args),
        Command::Speed(args) => extraction::speed(&books, &args),
        Command::Chunking(args) => chunking::run(&books, &cli.out, &args),
        Command::Passages(args) => chunking::passages(&books, &cli.out, &args),
        Command::Retrieval(args) => retrieval::run(&books, &cli.out, &args),
        Command::Ask(args) => retrieval::ask(&books, &args),
        Command::Timing(args) => chunking::timing(&books, &args),
        Command::EmbedBench(args) => chunking::embed_bench(&books, &args),
    }
}
