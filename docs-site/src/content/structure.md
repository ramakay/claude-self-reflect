---
title: Project Structure
---

![Selected engine source modules in the 10.x diagram](images/module-map-10.svg)

## Key Patterns

### Engine Orchestrator
`Engine` owns `Storage`, `EmbeddingEngine`, and `SearchEngine`.

### Thread Safety
- `Storage` uses `Mutex<Connection>` for synchronized access.
- `EmbeddingEngine::embed` takes `&self` and synchronizes model access internally.
- `SearchEngine`: `tokio::sync::RwLock` for async access

### Hook Error Handling
Hook wrappers handle errors. The Bridge can deliberately hold Stop for urgent delivery.

### HNSW Persistence
SQLite holds source records. The index follows its flush policy and can load an existing compatible generation.
