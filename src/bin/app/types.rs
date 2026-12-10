// src/types.rs

use qdrant_client::Qdrant;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::RwLock;
use vb::extract::Rect;

// --- Type aliases for shared state maps ---
pub type IdToFilenameMap = Arc<RwLock<HashMap<String, String>>>;
pub type IdReadyMap = Arc<RwLock<HashSet<String>>>;

// --- App state shared across handlers ---
#[derive(Clone)]
pub struct AppState {
    pub id_map: IdToFilenameMap,
    pub qdrant: Arc<Qdrant>,
    pub ready_set: IdReadyMap,
}

// --- Request types ---
#[derive(Deserialize)]
pub struct SearchWithBboxQuery {
    pub id: String,
    pub q: String,
}

// --- Response types ---
#[derive(Serialize)]
pub struct UploadResponse {
    pub id: String,
}

/// What to highlight on one page: rectangles in PDF points, origin bottom
/// left.
#[derive(Serialize)]
pub struct PageHighlight {
    pub page: usize,
    pub rects: Vec<Rect>,
}
