// src/handlers/search.rs

use anyhow::Result;
use axum::{
    Json,
    extract::{Query, State},
};
use vb::qdrant;

use crate::errors::AppError;
use crate::types::{AppState, PageHighlight, SearchWithBboxQuery};

/// Searches a document and returns what to highlight: for each result, one
/// highlight per page it covers, with the rectangles stored with the chunk
/// at upload.
pub async fn search_with_bboxes(
    State(state): State<AppState>,
    Query(params): Query<SearchWithBboxQuery>,
) -> Result<Json<Vec<PageHighlight>>, AppError> {
    let query = params.q.trim();
    if query.is_empty() {
        return Ok(Json(vec![]));
    }

    let file_name = resolve_file_name(&state, &params.id).await.map_err(|e| {
        eprintln!("Error resolving file name for id {}: {:?}", params.id, e);
        AppError::from(e)
    })?;

    let hits = qdrant::search(&state.qdrant, "embedded_pdfs", &file_name, query, 5)
        .await
        .map_err(|e| {
            eprintln!("Error querying Qdrant for file '{file_name}', query '{query}': {e:?}");
            AppError::from(e)
        })?;

    let mut highlights = Vec::new();
    for segment in hits.into_iter().flat_map(|h| h.segments) {
        if segment.rects.is_empty() {
            // The result is still found; none of its words could be placed.
            eprintln!(
                "highlight: no position for a {}-char segment on page {}: {:?}",
                segment.text.len(),
                segment.page,
                segment.text.chars().take(120).collect::<String>()
            );
            continue;
        }
        highlights.push(PageHighlight {
            page: segment.page as usize,
            rects: segment.rects,
        });
    }
    Ok(Json(highlights))
}

async fn resolve_file_name(state: &AppState, id: &str) -> Result<String> {
    state
        .id_map
        .read()
        .await
        .get(id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("No file found for id: {}", id))
}
