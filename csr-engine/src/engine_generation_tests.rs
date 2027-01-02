//! Serving chunks from vector generations only: a verified serving generation
//! retires the index-v3 chunk graph and, after a grace period, the previous
//! generation; a generation that will not open is repaired by a new generation,
//! never by writing a chunk graph again.

use std::path::Path;

use tokio::sync::RwLock;

use super::tests::{vg_fixture, vg_vector, VG_N};
use super::{load_reconciled_gated, regen_tick, RegenCfg, Tick};
use crate::index_gen::regen as rg;
use crate::index_gen::retire::sweep_with_grace;
use crate::index_gen::{self};
use crate::search::retire::{chunk_graph_files, retire_chunk_graph_until, StopAt};
use crate::search::{cleanup_stale_index_files, SearchEngine};
use crate::storage::Storage;

const GRACE: i64 = 3600;

fn manifest_json(index_dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(index_dir.join("manifest.json")).unwrap()).unwrap()
}

fn corrupt_ids(index_dir: &Path, generation: u64) {
    index_gen::damage_in_place(&index_gen::ids_path(
        index_dir,
        &index_gen::basename(generation),
    ));
}

fn serving(generation: u64, since: i64) -> rg::RegenState {
    rg::RegenState {
        generation,
        serving_since_unix: since,
        ..Default::default()
    }
}

fn cfg() -> RegenCfg {
    RegenCfg {
        threshold: 10_000,
        floor: std::time::Duration::ZERO,
    }
}

/// One sweep at `now` of an engine serving `generation`.
fn sweep_at(
    storage: &Storage,
    index_dir: &Path,
    generation: u64,
    state: &mut rg::RegenState,
    now: i64,
) -> index_gen::retire::Swept {
    sweep_with_grace(storage, index_dir, Some(generation), state, now, GRACE)
}

/// The fixture's generation g1 serving, its chunk graph retired.
fn retired_fixture() -> (tempfile::TempDir, std::path::PathBuf, Storage) {
    let (tmp, index_dir, storage) = vg_fixture(true);
    let swept = sweep_at(&storage, &index_dir, 1, &mut serving(1, 1_000), 1_000);
    assert_eq!(swept.graph_files, 2);
    (tmp, index_dir, storage)
}

#[test]
fn a_failed_open_is_repaired_by_a_new_generation_and_writes_no_chunk_graph() {
    let (_tmp, index_dir, storage) = retired_fixture();
    corrupt_ids(&index_dir, 1);
    let loaded = load_reconciled_gated(true, &storage, &index_dir, VG_N, 1, true, None)
        .unwrap()
        .unwrap();
    let mut engine = loaded.search;
    assert!(engine.is_awaiting_generation());
    // Imports during the repair land in SQLite only: no graph, nothing dirty.
    engine.insert_chunk("late".into(), vg_vector(30));
    engine.remove_chunk("chunk-3");
    assert!(!engine.is_chunk_dirty());
    assert_eq!(engine.chunk_count(), 0);
    engine.dump_to_disk(&index_dir, VG_N, 1).unwrap();
    assert!(chunk_graph_files(&index_dir).is_empty());

    let search = RwLock::new(engine);
    let builder = || rg::build_next_generation(&storage, &index_dir, 2);
    let tick = regen_tick(&storage, &search, &index_dir, &cfg(), false, &builder).unwrap();
    assert_eq!(tick, Tick::Regenerated(2));
    {
        let index = search.blocking_read();
        assert_eq!(index.serving_generation(), Some(2));
        assert!(!index.is_awaiting_generation());
        assert_eq!(index.chunk_count(), VG_N);
        assert_eq!(index.search_chunks(&vg_vector(4), 1, 0.0)[0].id, "chunk-4");
    }
    assert!(chunk_graph_files(&index_dir).is_empty());
    assert!(!rg::read_state(&index_dir).unwrap().repair_pending);
}

#[test]
fn an_interrupted_retirement_is_finished_by_the_next_start() {
    for stop in [
        StopAt::BeforeManifest,
        StopAt::AfterManifest,
        StopAt::AfterFirstFile,
    ] {
        let (_tmp, index_dir, storage) = vg_fixture(true);
        retire_chunk_graph_until(&index_dir, stop).unwrap();
        let files = chunk_graph_files(&index_dir).len();
        let map = manifest_json(&index_dir)["chunk_id_map"]
            .as_array()
            .unwrap()
            .len();
        match stop {
            StopAt::BeforeManifest => assert_eq!((files, map), (2, VG_N), "{stop:?}"),
            StopAt::AfterManifest => assert_eq!((files, map), (2, 0), "{stop:?}"),
            _ => assert_eq!((files, map), (1, 0), "{stop:?}"),
        }
        // Any reader in between gets a loadable state, never an error.
        let reader = SearchEngine::load_from_disk(&index_dir, VG_N, 1)
            .unwrap()
            .unwrap();
        let before_manifest = stop == StopAt::BeforeManifest;
        assert_eq!(reader.chunk_count(), if before_manifest { VG_N } else { 0 });

        // Start: engine startup runs the stale-file cleanup under index.lock.
        cleanup_stale_index_files(&index_dir);
        let left = chunk_graph_files(&index_dir).len();
        assert_eq!(left, if before_manifest { 2 } else { 0 }, "{stop:?}");

        // The next tick finishes whatever the cleanup does not own.
        let mut state = serving(1, 1_000);
        sweep_at(&storage, &index_dir, 1, &mut state, 1_000);
        assert!(chunk_graph_files(&index_dir).is_empty(), "{stop:?}");
        let map = &manifest_json(&index_dir)["chunk_id_map"];
        assert_eq!(map, &serde_json::json!([]));
        let loaded = SearchEngine::load_with_generation(&index_dir, &storage, 1)
            .unwrap()
            .unwrap();
        assert!(loaded.has_reflection("refl-0"), "{stop:?}");
    }
}
