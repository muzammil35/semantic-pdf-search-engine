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
/// fixed 500-character chunks (`strategies::fixed`), unless the
/// `VB_CHUNKING` environment variable is `parent-child-xpage`
/// (`strategies::parent_child`, cross-page), where search matches the small
/// chunks and returns their parents; see `qdrant::search`.
pub fn extract_and_chunk(pdf_source: PdfSource) -> Result<Vec<Chunk>> {
    let pages = extract_pages(pdf_source)?;
    let chunks = match std::env::var("VB_CHUNKING").as_deref() {
        Ok("fixed-500") | Err(_) => crate::strategies::fixed(&pages, false),
        Ok("parent-child-xpage") => crate::strategies::parent_child(&pages, true),
        Ok(other) => {
            anyhow::bail!("unknown VB_CHUNKING {other:?}: use fixed-500 or parent-child-xpage")
        }
    };
    // What search returns: each parent once, or the chunks themselves. A
    // result whose segment could not be found on its page is still
    // returned, just not highlighted.
    let mut seen = std::collections::HashSet::new();
    let (mut located, mut total) = (0, 0);
    for c in &chunks {
        let segments = match &c.parent {
            Some(p) if !seen.insert(p.id) => continue,
            Some(p) => &p.segments,
            None => &c.segments,
        };
        total += segments.len();
        located += segments.iter().filter(|s| !s.rects.is_empty()).count();
    }
    println!(
        "Located {located} of {total} result segments on their pages ({:.1}%)",
        100.0 * located as f64 / total.max(1) as f64
    );
    Ok(chunks)
}
