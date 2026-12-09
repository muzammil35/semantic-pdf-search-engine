use crate::extract::{Page, PdfSource, extract_pages};
use anyhow::Result;
use text_splitter::TextSplitter;

#[derive(Debug, Clone)]
pub struct Chunk {
    pub content: String,
    pub page: u16,
}

/// Extracts a PDF and chunks it with `chunk_pages`.
pub fn extract_and_chunk(pdf_source: PdfSource) -> Result<Vec<Chunk>> {
    Ok(chunk_pages(&extract_pages(pdf_source)?))
}

/// Splits each page into chunks of at most 500 chars, dropping fragments
/// `is_valid_chunk` rejects. Chunks never cross a page boundary.
pub fn chunk_pages(pages: &[Page]) -> Vec<Chunk> {
    let splitter = TextSplitter::new(500);
    let mut chunks = Vec::new();
    for page in pages {
        for text in splitter.chunks(&page.content) {
            if is_valid_chunk(text) {
                chunks.push(Chunk {
                    content: text.to_string(),
                    page: page.page_num,
                });
            }
        }
    }
    chunks
}

/// Rejects fragments not worth indexing: too short, too few words, mostly
/// non-letters (tables, equations), runs of ellipses, or code.
pub fn is_valid_chunk(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.len() < 50 {
        return false;
    }

    let mut words = 0;
    let mut alpha = 0;
    let mut last_char_was_whitespace = true;
    for c in trimmed.chars() {
        if c.is_alphabetic() {
            alpha += 1;
        }
        if c.is_whitespace() {
            last_char_was_whitespace = true;
        } else if last_char_was_whitespace {
            words += 1;
            last_char_was_whitespace = false;
        }
    }
    if words < 8 {
        return false;
    }

    let alpha_ratio = alpha as f64 / trimmed.len() as f64;
    if alpha_ratio < 0.5 {
        return false;
    }

    let ellipsis_count = trimmed.matches("...").count() + trimmed.matches("[...]").count();
    if ellipsis_count > 2 {
        return false;
    }

    !looks_like_code(trimmed)
}

fn looks_like_code(text: &str) -> bool {
    let code_indicators = ["{", "}", "function", "var ", "const ", "let ", "=>", "//"];
    let indicator_count = code_indicators
        .iter()
        .filter(|&&indicator| text.contains(indicator))
        .count();
    indicator_count >= 3
}
