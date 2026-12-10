use qdrant_client::Qdrant;
use qdrant_client::QdrantError;
use qdrant_client::qdrant::Distance;
use qdrant_client::qdrant::SearchPointsBuilder;
use qdrant_client::qdrant::SearchResponse;
use qdrant_client::qdrant::UpsertPointsBuilder;
use qdrant_client::qdrant::{Condition, CreateCollectionBuilder, Filter, VectorParamsBuilder};
use qdrant_client::qdrant::{PointStruct, Value};
use std::collections::{HashMap, HashSet};

use crate::chunk::Segment;
use crate::embed;

pub async fn setup_qdrant() -> Result<Qdrant, QdrantError> {
    let client = Qdrant::from_url("http://localhost:6334").build()?;
    client
        .create_collection(CreateCollectionBuilder::new("repl").vectors_config(
            VectorParamsBuilder::new(embed::get_dim() as u64, Distance::Dot),
        ))
        .await?;

    Ok(client)
}

pub async fn init_collection(client: &Qdrant, collection_name: &str) -> Result<(), QdrantError> {
    client
        .create_collection(
            CreateCollectionBuilder::new(collection_name).vectors_config(VectorParamsBuilder::new(
                embed::get_dim() as u64,
                Distance::Dot,
            )),
        )
        .await?;
    Ok(())
}

pub async fn store_embeddings(
    client: &Qdrant,
    collection_name: &str,
    filename: &str,
    embeddings: embed::Embeddings,
) -> Result<String, QdrantError> {
    assert_eq!(
        embeddings.original.len(),
        embeddings.embedded.len(),
        "Original and embedded vectors must have the same length"
    );

    let unique_filename = format!("{}_{}", filename, uuid::Uuid::new_v4());

    let points: Vec<PointStruct> = embeddings
        .original
        .into_iter()
        .zip(embeddings.embedded)
        .map(|(chunk, embedding)| {
            let mut payload = HashMap::new();
            payload.insert("filename".to_string(), Value::from(unique_filename.clone()));
            payload.insert("text".to_string(), Value::from(chunk.content.clone()));
            payload.insert("page".to_string(), Value::from(chunk.page as f32));
            // The part of the chunk on each page it covers, for highlighting.
            payload.insert(
                "segments".to_string(),
                Value::from(segments_json(&chunk.segments)),
            );
            // Parent-child: search matches this chunk, a hit returns its parent.
            if let Some(parent) = &chunk.parent {
                payload.insert(
                    "parent_id".to_string(),
                    Value::from(format!("{}#{}", unique_filename, parent.id)),
                );
                payload.insert(
                    "parent_text".to_string(),
                    Value::from(parent.content.clone()),
                );
                payload.insert(
                    "parent_segments".to_string(),
                    Value::from(segments_json(&parent.segments)),
                );
            }
            PointStruct::new(uuid::Uuid::new_v4().to_string(), embedding, payload)
        })
        .collect();

    let response = client
        .upsert_points(UpsertPointsBuilder::new(collection_name, points).wait(true))
        .await?;
    dbg!(response);
    Ok(unique_filename)
}

pub async fn run_query(
    client: &Qdrant,
    collection_name: &str,
    filename: &str,
    query: &str,
) -> Result<SearchResponse, anyhow::Error> {
    run_query_limit(client, collection_name, filename, query, 5).await
}

/// Like `run_query`, returning up to `limit` results.
pub async fn run_query_limit(
    client: &Qdrant,
    collection_name: &str,
    filename: &str,
    query: &str,
    limit: u64,
) -> Result<SearchResponse, anyhow::Error> {
    let emb_query = match embed::embed_query(query) {
        Ok(embedding) => embedding,
        Err(e) => {
            eprintln!("Failed to embed query: {}", e);
            return Err(e);
        }
    };

    let filename_filter = Filter::must([Condition::matches("filename", filename.to_string())]);

    let search_result = client
        .search_points(
            SearchPointsBuilder::new(collection_name, emb_query, limit)
                .filter(filename_filter)
                .with_payload(true)
                .build(),
        )
        .await?;

    Ok(search_result)
}

fn segments_json(segments: &[Segment]) -> String {
    serde_json::to_string(segments).expect("segments serialize")
}

/// One search result: the text to show and, per page, the rectangles to
/// highlight (stored with the chunk at upload, so search reads no PDF).
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub text: String,
    pub segments: Vec<Segment>,
}

/// Up to `k` results for `query` in one file. A stored chunk with a parent
/// (parent-child) is replaced by its parent, and several chunks of the same
/// parent count as one result, so more chunks than `k` are fetched first.
pub async fn search(
    client: &Qdrant,
    collection_name: &str,
    filename: &str,
    query: &str,
    k: usize,
) -> Result<Vec<SearchHit>, anyhow::Error> {
    let resp = run_query_limit(client, collection_name, filename, query, (k * 5) as u64).await?;
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for point in resp.result {
        let field = |key: &str| {
            point
                .payload
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        let segments_of = |key: &str| {
            field(key).and_then(|json| serde_json::from_str::<Vec<Segment>>(&json).ok())
        };
        let hit = match field("parent_id") {
            Some(id) => {
                if !seen.insert(id) {
                    continue;
                }
                SearchHit {
                    text: field("parent_text").unwrap_or_default(),
                    segments: segments_of("parent_segments").unwrap_or_default(),
                }
            }
            None => SearchHit {
                text: field("text").unwrap_or_default(),
                segments: segments_of("segments").unwrap_or_default(),
            },
        };
        hits.push(hit);
        if hits.len() == k {
            break;
        }
    }
    Ok(hits)
}

pub async fn delete_all_collections(client: &Qdrant) -> Result<(), Box<dyn std::error::Error>> {
    // Get list of all collections
    let collections = client.list_collections().await?;

    // Delete each collection
    for collection in collections.collections {
        println!("Deleting collection: {}", collection.name);
        client.delete_collection(&collection.name).await?;
    }

    println!("All collections deleted!");
    Ok(())
}
