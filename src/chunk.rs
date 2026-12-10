use crate::extract::{PdfSource, Rect, extract_pages};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The part of a chunk that lies on one page. A chunk that crosses a page
/// break has one segment per page, each highlighted on its own page.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub page: u16,
    pub text: String,
    /// Where `text` is drawn on the page: one rectangle per line (PDF
    /// points, origin bottom left). Words that could not be placed on the
    /// page are missing from it.
    #[serde(default)]
    pub rects: Vec<Rect>,
}

/// Larger context a child chunk belongs to (parent-child retrieval): the
/// child is embedded and searched, the parent is what a hit returns.
#[derive(Debug, Clone)]
pub struct ParentChunk {
    pub id: usize,
    pub content: String,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone)]
pub struct Chunk {
    pub content: String,
    /// First page the chunk is on.
    pub page: u16,
    pub segments: Vec<Segment>,
    pub parent: Option<Arc<ParentChunk>>,
}

/// Extracts a PDF and chunks it the way the app indexes documents:
/// parent-child, cross-page (`strategies::parent_child`). Search matches the
/// small chunks and returns their parents; see `qdrant::search`.
pub fn extract_and_chunk(pdf_source: PdfSource) -> Result<Vec<Chunk>> {
    let chunks = crate::strategies::parent_child(&extract_pages(pdf_source)?, true);
    // A result whose segment could not be found on its page is still
    // returned by search, just not highlighted.
    let mut seen = std::collections::HashSet::new();
    let (mut located, mut total) = (0, 0);
    for parent in chunks.iter().filter_map(|c| c.parent.as_ref()) {
        if seen.insert(parent.id) {
            total += parent.segments.len();
            located += parent
                .segments
                .iter()
                .filter(|s| !s.rects.is_empty())
                .count();
        }
    }
    println!(
        "Located {located} of {total} result segments on their pages ({:.1}%)",
        100.0 * located as f64 / total.max(1) as f64
    );
    Ok(chunks)
}
