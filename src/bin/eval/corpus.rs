use anyhow::Result;
use std::path::{Path, PathBuf};

pub struct Book {
    /// Name of the folder the PDF is in, e.g. `physics`.
    pub subject: String,
    /// File stem, e.g. `university-physics-volume-1`.
    pub name: String,
    pub path: PathBuf,
}

impl Book {
    pub fn label(&self) -> String {
        format!("{}/{}", self.subject, self.name)
    }
}

/// Finds `<root>/<subject>/*.pdf`, sorted by subject then name.
pub fn find_books(root: &Path, only: Option<&str>) -> Result<Vec<Book>> {
    let mut books = Vec::new();
    for subject_dir in std::fs::read_dir(root)? {
        let subject_dir = subject_dir?.path();
        if !subject_dir.is_dir() {
            continue;
        }
        let subject = subject_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        for entry in std::fs::read_dir(&subject_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("pdf") {
                continue;
            }
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            books.push(Book {
                subject: subject.clone(),
                name,
                path,
            });
        }
    }
    books.retain(|b| only.is_none_or(|o| b.path.to_string_lossy().contains(o)));
    books.sort_by(|a, b| (&a.subject, &a.name).cmp(&(&b.subject, &b.name)));
    Ok(books)
}

/// `blocks` runs of `len` consecutive page numbers (1-based), spread evenly
/// over the middle 80% of a book. Consecutive pages keep the page breaks a
/// cross-page chunker would see.
pub fn sample_blocks(page_count: u32, blocks: u32, len: u32) -> Vec<u32> {
    let starts = sample_pages(page_count.saturating_sub(len), blocks);
    let mut pages: Vec<u32> = starts
        .iter()
        .flat_map(|&s| s..(s + len).min(page_count + 1))
        .collect();
    pages.sort_unstable();
    pages.dedup();
    pages
}

/// `n` page numbers (1-based) spread evenly over the middle 80% of a book,
/// skipping front matter (title, contents) and back matter (index).
pub fn sample_pages(page_count: u32, n: u32) -> Vec<u32> {
    if page_count == 0 {
        return Vec::new();
    }
    let lo = (page_count as f64 * 0.1).floor() as u32 + 1;
    let hi = ((page_count as f64 * 0.9).ceil() as u32).max(lo);
    let span = hi - lo + 1;
    let n = n.min(span);
    let mut pages: Vec<u32> = (0..n)
        .map(|i| lo + (i as u64 * span as u64 / n as u64) as u32)
        .collect();
    pages.dedup();
    pages
}
