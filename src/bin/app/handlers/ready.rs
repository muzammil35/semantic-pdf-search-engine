use crate::types::AppState;
use axum::extract::{Query, State};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use serde_json::json;
use std::collections::HashMap;

// handlers/ready.rs
pub async fn is_ready(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(id) = params.get("id") {
        let ready = state.ready_set.read().await.contains(id);
        Json(json!({ "ready": ready })).into_response()
    } else {
        (StatusCode::BAD_REQUEST, "Missing id").into_response()
    }
}
