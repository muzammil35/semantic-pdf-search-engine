use anyhow::{Result, anyhow};
use pdf_oxide::PdfDocument;

pub enum PdfSource {
    Path(String),
    Bytes(Vec<u8>),
}

/// One page of extracted text. `page_num` is 1-based.
#[derive(Debug)]
pub struct Page {
    pub content: String,
    pub page_num: u16,
}

/// Extracts every page's text in page order, with wrapped lines joined.
/// `page_num` is 1-based.
pub fn extract_pages(pdf_source: PdfSource) -> Result<Vec<Page>> {
    extract_pages_filtered(pdf_source, |_| true)
}

/// Like `extract_pages`, but only for the 1-based page numbers `keep` accepts.
pub fn extract_pages_filtered(
    pdf_source: PdfSource,
    keep: impl Fn(u32) -> bool,
) -> Result<Vec<Page>> {
    let mut pages = extract_raw_pages(pdf_source, keep)?;
    for page in &mut pages {
        page.content = join_wrapped_lines(&page.content);
    }
    Ok(pages)
}

/// Page text exactly as pdf_oxide's `extract_text` returns it: one line per
/// printed line, paragraphs and headings separated by blank lines, running
/// headers and page numbers dropped. Pages it cannot extract are skipped.
///
/// Pages are extracted one at a time on purpose: pdf_oxide gave different
/// text for some pages when they were extracted in parallel, and barely ran
/// faster (see `eval speed`).
pub fn extract_raw_pages(pdf_source: PdfSource, keep: impl Fn(u32) -> bool) -> Result<Vec<Page>> {
    let doc = match pdf_source {
        PdfSource::Path(path) => PdfDocument::open(path),
        PdfSource::Bytes(bytes) => PdfDocument::from_bytes(bytes),
    }
    .map_err(|e| anyhow!("cannot open PDF: {e}"))?;
    let page_count = doc
        .page_count()
        .map_err(|e| anyhow!("cannot count pages: {e}"))?;
    let pages = (1..=page_count as u32)
        .filter(|&p| keep(p))
        .filter_map(|p| {
            let text = doc.extract_text((p - 1) as usize).ok()?;
            Some(Page {
                content: text,
                page_num: p as u16,
            })
        })
        .collect();
    Ok(pages)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_wrapped_lines_keeps_paragraphs_only() {
        let text = "The quick brown \nfox jumps.\n  \nNew paragraph\nhere.\n";
        assert_eq!(
            join_wrapped_lines(text),
            "The quick brown fox jumps.\n\nNew paragraph here."
        );
    }
}
