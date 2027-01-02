use super::*;
use crate::import::ConversationChunk;
use crate::provenance::Speaker;
use crate::storage::recap_feeds::ConsumptionMode;

const QUERY: &str = "why did we drop Docker and Qdrant";

fn vec_at(cos: f32) -> Vec<f32> {
    vec![cos, (1.0 - cos * cos).sqrt(), 0.0, 0.0]
}

fn chunk(id: &str, conv: &str, cos: f32, content: &str) -> (ConversationChunk, Vec<f32>) {
    (
        ConversationChunk {
            id: id.into(),
            conversation_id: conv.into(),
            project_name: "echoproj".into(),
            timestamp: "2026-10-12T00:00:00Z".into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: Speaker::Assistant,
            seq: 0,
            is_sidechain: false,
        },
        vec_at(cos),
    )
}

const Q4: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

// ---- echo filter: CSR's own output and logged copies of the query ----

fn set_author(storage: &Storage, id: &str, conv: &str, author: Speaker) {
    storage
        .insert_chunk_provenance(
            id,
            &crate::provenance::ChunkProvenance {
                author,
                source_conv_id: conv.into(),
                supersedes: None,
            },
        )
        .unwrap();
}

#[tokio::test]
async fn recalled_assistant_summary_is_excluded_from_automatic_context_but_explicitly_retrievable()
{
    let storage = Arc::new(Storage::open_memory().unwrap());
    let mut engine = SearchEngine::new(8);
    let (original, vector) = chunk(
        "original",
        "original-session",
        0.99,
        "The original reason for dropping Docker and Qdrant was installation friction.",
    );
    let (relay, relay_vector) = chunk(
        "historical-relay",
        "relay-session",
        0.90,
        "The installation burden of maintaining three services drove the move.",
    );
    for (row, embedding) in [(&original, &vector), (&relay, &relay_vector)] {
        storage.insert_chunk(row, embedding).unwrap();
        set_author(&storage, &row.id, &row.conversation_id, Speaker::Assistant);
        engine.insert_chunk(row.id.clone(), embedding.clone());
    }
    storage.with_connection(|conn| {
        conn.execute("INSERT INTO provenance_events (event_id,conversation_id,message_key,seq,channel,trust_tier,receipt_kind,observed_at) VALUES ('relay','relay-session','assistant-reply',3,?1,0,'jsonl','2026-10-12T00:00:00Z')", [crate::import::recall_origin::CHANNEL])?;
        conn.execute("INSERT INTO chunk_spans (chunk_id,event_id,start_char,end_char,content_hash) VALUES ('historical-relay','relay',0,?1,?2)", rusqlite::params![relay.content.chars().count() as i64, crate::provenance::content_hash(&relay.content)])?;
        let excluded = crate::storage::recap_feeds::automatic_exclusions(conn, &[original.id.clone(), relay.id.clone()])?;
        assert!(excluded.contains(&relay.id));
        assert!(!excluded.contains(&original.id));
        Ok(())
    }).unwrap();
    let page = limit_five(&storage, &Arc::new(RwLock::new(engine))).await;
    assert!(page.contains("installation friction"), "{page}");
    assert!(page.contains("installation burden"), "{page}");
}

async fn limit_five(storage: &Arc<Storage>, search: &Arc<RwLock<SearchEngine>>) -> String {
    let scope =
        SearchProjectScope::resolve_with(storage, Some("all"), Some("echoproj"), None, None)
            .unwrap();
    reflect_on_past_with_vec_in_scope(
        storage,
        search,
        &Q4,
        QUERY,
        5,
        0.0,
        &scope,
        0,
        true,
        ConsumptionMode::Off,
        false,
    )
    .await
    .unwrap()
}
