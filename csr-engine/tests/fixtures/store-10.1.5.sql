-- The empty store that the published csr-engine 10.1.5 makes: its schema and its meta rows.
CREATE TABLE chunks (
            id TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            project_name TEXT NOT NULL,
            timestamp TEXT NOT NULL,
            content TEXT NOT NULL,
            message_count INTEGER NOT NULL,
            created_at TEXT DEFAULT (datetime('now'))
        , summary TEXT, seq INTEGER, is_sidechain INTEGER NOT NULL DEFAULT 0, source TEXT NOT NULL DEFAULT 'conversation', min_trust INTEGER NOT NULL DEFAULT 0
                 CHECK (min_trust BETWEEN 0 AND 5), tool_result_share REAL
                 CHECK (tool_result_share IS NULL OR
                        (tool_result_share >= 0.0 AND tool_result_share <= 1.0)));
CREATE INDEX idx_chunks_project ON chunks(project_name);
CREATE INDEX idx_chunks_timestamp ON chunks(timestamp);
CREATE INDEX idx_chunks_conversation ON chunks(conversation_id);
CREATE TABLE chunk_embeddings (
            chunk_id TEXT PRIMARY KEY REFERENCES chunks(id),
            embedding BLOB NOT NULL
        );
CREATE TABLE reflections (
            id TEXT PRIMARY KEY,
            content TEXT NOT NULL,
            tags TEXT DEFAULT '[]',
            timestamp TEXT NOT NULL,
            created_at TEXT DEFAULT (datetime('now'))
        , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE INDEX idx_chunks_project_timestamp ON chunks(project_name, timestamp);
CREATE INDEX idx_reflections_tags_timestamp ON reflections(tags, timestamp);
CREATE TABLE reflection_embeddings (
            reflection_id TEXT PRIMARY KEY REFERENCES reflections(id),
            embedding BLOB NOT NULL
        );
CREATE TABLE import_state (
            file_path TEXT PRIMARY KEY,
            conversation_id TEXT,
            chunks_imported INTEGER,
            imported_at TEXT DEFAULT (datetime('now')),
            file_mtime TEXT,
            csr_tool_blocks_suppressed INTEGER NOT NULL DEFAULT 0,
            csr_hook_wrappers_scrubbed INTEGER NOT NULL DEFAULT 0,
            secrets_redacted TEXT
        );
CREATE INDEX idx_import_conversation_id
            ON import_state(conversation_id);
CREATE TABLE embedding_changes (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            kind INTEGER NOT NULL CHECK(kind IN (0, 1)),
            id TEXT NOT NULL,
            invalidate INTEGER NOT NULL,
            UNIQUE(kind, id)
        );
CREATE TRIGGER chunk_embeddings_change_insert BEFORE INSERT ON chunk_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate)
                VALUES(0,NEW.chunk_id,EXISTS(SELECT 1 FROM embedding_changes WHERE kind=0 AND id=NEW.chunk_id) OR EXISTS(SELECT 1 FROM chunk_embeddings WHERE chunk_id=NEW.chunk_id))
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=excluded.invalidate;
             END;
CREATE TRIGGER chunk_embeddings_change_update AFTER UPDATE ON chunk_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(0,OLD.chunk_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(0,NEW.chunk_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
             END;
CREATE TRIGGER chunk_embeddings_change_delete AFTER DELETE ON chunk_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(0,OLD.chunk_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
             END;
CREATE TRIGGER reflection_embeddings_change_insert BEFORE INSERT ON reflection_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate)
                VALUES(1,NEW.reflection_id,EXISTS(SELECT 1 FROM embedding_changes WHERE kind=1 AND id=NEW.reflection_id) OR EXISTS(SELECT 1 FROM reflection_embeddings WHERE reflection_id=NEW.reflection_id))
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=excluded.invalidate;
             END;
CREATE TRIGGER reflection_embeddings_change_update AFTER UPDATE ON reflection_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(1,OLD.reflection_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(1,NEW.reflection_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
             END;
CREATE TRIGGER reflection_embeddings_change_delete AFTER DELETE ON reflection_embeddings BEGIN
                INSERT INTO embedding_changes(kind,id,invalidate) VALUES(1,OLD.reflection_id,1)
                ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1;
             END;
CREATE TABLE enrichment_state (
            conversation_id TEXT NOT NULL,
            enrichment_type TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending',
            reflection_id TEXT,
            batch_id TEXT,
            error_message TEXT,
            file_path TEXT,
            chunk_count INTEGER,
            prompt_hash TEXT,
            created_at TEXT DEFAULT (datetime('now')),
            updated_at TEXT DEFAULT (datetime('now')), batch_failures INTEGER NOT NULL DEFAULT 0, batch_transient_failures INTEGER NOT NULL DEFAULT 0, told_through TEXT,
            PRIMARY KEY (conversation_id, enrichment_type)
        );
CREATE INDEX idx_enrichment_status
            ON enrichment_state(enrichment_type, status);
CREATE TABLE retrieval_events (
            id TEXT PRIMARY KEY,
            memory_id TEXT NOT NULL,
            memory_type TEXT NOT NULL,
            retrieved_at TEXT NOT NULL,
            hook_phase TEXT NOT NULL,
            session_outcome TEXT DEFAULT 'neutral',
            session_id TEXT
        );
CREATE INDEX idx_retrieval_memory ON retrieval_events(memory_id);
CREATE INDEX idx_retrieval_session ON retrieval_events(session_id);
CREATE TABLE retrieval_stats (
            memory_id TEXT PRIMARY KEY,
            success_count INTEGER DEFAULT 0,
            failure_count INTEGER DEFAULT 0,
            neutral_count INTEGER DEFAULT 0,
            last_updated TEXT DEFAULT (datetime('now'))
        );
CREATE INDEX idx_retrieval_stats_updated
            ON retrieval_stats(last_updated DESC);
CREATE TABLE code_evolution (
            id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            project_name TEXT DEFAULT '',
            file_path TEXT NOT NULL,
            language TEXT DEFAULT '',
            timestamp TEXT NOT NULL DEFAULT (datetime('now')),
            tool_name TEXT DEFAULT '',
            functions_added TEXT DEFAULT '[]',
            functions_removed TEXT DEFAULT '[]',
            types_added TEXT DEFAULT '[]',
            types_removed TEXT DEFAULT '[]',
            imports_added TEXT DEFAULT '[]',
            imports_removed TEXT DEFAULT '[]'
        , repo_root TEXT);
CREATE INDEX idx_code_evolution_file ON code_evolution(file_path);
CREATE INDEX idx_code_evolution_session ON code_evolution(session_id, timestamp);
CREATE TABLE episode_anchors (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            project    TEXT NOT NULL,
            file       TEXT NOT NULL,
            node_kind  TEXT NOT NULL,
            name       TEXT NOT NULL,
            body_hash  TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(session_id, file, name)
        );
CREATE INDEX idx_episode_anchors_project ON episode_anchors(project);
CREATE INDEX idx_episode_anchors_name ON episode_anchors(name);
CREATE TABLE chunk_provenance (
            chunk_id       TEXT PRIMARY KEY REFERENCES chunks(id),
            author         TEXT NOT NULL,
            source_conv_id TEXT NOT NULL,
            supersedes     TEXT
        );
CREATE INDEX idx_chunk_provenance_author ON chunk_provenance(author);
CREATE TABLE conversation_entrypoint (
            conversation_id TEXT PRIMARY KEY,
            entrypoint      TEXT NOT NULL
        );
CREATE TABLE derivation_ledger (
            id           TEXT NOT NULL,
            content      TEXT NOT NULL,
            anchor       TEXT,
            cost_bucket  TEXT NOT NULL,
            inferability REAL NOT NULL,
            confidence   REAL NOT NULL,
            times_reused INTEGER NOT NULL DEFAULT 0,
            repo         TEXT NOT NULL,
            branch       TEXT NOT NULL,
            user         TEXT NOT NULL,
            created_at   TEXT NOT NULL DEFAULT (datetime('now')), min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5),
            -- Facts are scoped {repo,branch,user}; the same fact id in a different
            -- scope is a distinct row, never a clobber (Codex HIGH).
            PRIMARY KEY (id, repo, branch, user)
        );
CREATE INDEX idx_ledger_scope ON derivation_ledger(repo, branch, user);
CREATE TABLE code_nodes (
            id          TEXT PRIMARY KEY,          -- sha256(repo|file|kind|name), truncated to 40 hex chars
            repo        TEXT NOT NULL DEFAULT '',
            project     TEXT NOT NULL DEFAULT '',
            file        TEXT NOT NULL,
            lang        TEXT NOT NULL DEFAULT '',
            kind        TEXT NOT NULL,             -- function|type|method|import|module
            name        TEXT NOT NULL,
            fqname      TEXT NOT NULL DEFAULT '',
            body_hash   TEXT NOT NULL DEFAULT '',
            span_start  INTEGER NOT NULL DEFAULT 0,
            span_end    INTEGER NOT NULL DEFAULT 0,
            first_conv_id   TEXT NOT NULL DEFAULT '',
            last_conv_id    TEXT NOT NULL DEFAULT '',
            last_session_id TEXT NOT NULL DEFAULT '',
            last_seen   TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
        , repo_root TEXT, last_chunk_id TEXT);
CREATE INDEX idx_code_nodes_name ON code_nodes(name);
CREATE INDEX idx_code_nodes_file ON code_nodes(project, file);
CREATE INDEX idx_code_nodes_repo ON code_nodes(repo);
CREATE TABLE code_edges (
            src_id      TEXT NOT NULL,
            dst_id      TEXT NOT NULL,
            kind        TEXT NOT NULL,             -- calls|imports|references|defines|implements|supersedes
            src_file    TEXT NOT NULL DEFAULT '',  -- file the edge was extracted from (per-file replace)
            resolved    INTEGER NOT NULL DEFAULT 0,
            weight      REAL NOT NULL DEFAULT 1.0,
            conv_id     TEXT NOT NULL DEFAULT '',
            session_id  TEXT NOT NULL DEFAULT '',
            created_at  TEXT NOT NULL DEFAULT (datetime('now')), callee_kind TEXT DEFAULT '', boundary TEXT DEFAULT '', evidence TEXT DEFAULT '', src_content_hash TEXT DEFAULT '',
            PRIMARY KEY (src_id, dst_id, kind)
        );
CREATE INDEX idx_code_edges_src  ON code_edges(src_id, kind);
CREATE INDEX idx_code_edges_dst  ON code_edges(dst_id, kind);
CREATE TABLE code_graph_file_state (
            project      TEXT NOT NULL,
            file         TEXT NOT NULL,
            mtime        TEXT NOT NULL DEFAULT '',
            content_hash TEXT NOT NULL DEFAULT '',
            dirty        INTEGER NOT NULL DEFAULT 1,
            extracted_at TEXT NOT NULL DEFAULT (datetime('now')), ast_status TEXT NOT NULL DEFAULT 'supported', graph_gen INTEGER NOT NULL DEFAULT 0, resolved_gen INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (project, file)
        );
CREATE INDEX idx_code_graph_file_dirty ON code_graph_file_state(dirty);
CREATE TABLE code_node_rank (
            node_id     TEXT PRIMARY KEY REFERENCES code_nodes(id),
            rank        REAL NOT NULL DEFAULT 0.0,
            in_degree   INTEGER NOT NULL DEFAULT 0,
            out_degree  INTEGER NOT NULL DEFAULT 0,
            computed_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
CREATE INDEX idx_code_node_rank_rank ON code_node_rank(rank DESC);
CREATE INDEX idx_code_edges_file ON code_edges(src_file);
CREATE TABLE repo_defs (
            project    TEXT NOT NULL,
            file       TEXT NOT NULL,
            name       TEXT NOT NULL,
            kind       TEXT NOT NULL,
            lang       TEXT NOT NULL DEFAULT '',
            scanned_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY (project, file, name, kind)
        );
CREATE INDEX idx_code_nodes_repo_root ON code_nodes(repo_root);
CREATE INDEX idx_code_evolution_repo_root ON code_evolution(repo_root);
CREATE TABLE code_node_attribution (
            node_id     TEXT NOT NULL,
            channel     TEXT NOT NULL CHECK(channel IN ('transcript','git')),
            source_id   TEXT NOT NULL,
            observed_ts TEXT,
            evidence    TEXT,
            PRIMARY KEY(node_id, channel)
        );
CREATE INDEX idx_code_node_attribution_node
            ON code_node_attribution(node_id);
CREATE TABLE conversation_ancestry_cache (
            conversation_id TEXT PRIMARY KEY,
            state           TEXT NOT NULL CHECK(state IN ('shipped','unreleased')),
            release_tag     TEXT,
            releases_behind INTEGER NOT NULL CHECK(releases_behind >= 0),
            repository      TEXT NOT NULL,
            refreshed_at    TEXT NOT NULL,
            CHECK(
                (state = 'shipped' AND release_tag IS NOT NULL)
                OR
                (state = 'unreleased' AND release_tag IS NULL AND releases_behind = 0)
            )
        );
CREATE INDEX idx_code_graph_file_state_ast_status ON code_graph_file_state(ast_status);
CREATE INDEX idx_code_graph_file_state_pending
                 ON code_graph_file_state(project) WHERE graph_gen > resolved_gen;
CREATE TABLE code_graph_project_gen (
             project TEXT PRIMARY KEY,
             gen     INTEGER NOT NULL DEFAULT 0
         );
CREATE TABLE code_graph_project_settled (
             project    TEXT PRIMARY KEY,
             own        INTEGER NOT NULL DEFAULT 0,
             star       INTEGER NOT NULL DEFAULT 0,
             settled_at INTEGER NOT NULL DEFAULT 0
         );
CREATE TABLE code_graph_snapshots (
             seq             INTEGER PRIMARY KEY,
             project         TEXT NOT NULL,
             file            TEXT NOT NULL,
             read_path       TEXT NOT NULL,
             kind            TEXT NOT NULL DEFAULT 'extract',
             content         BLOB,
             conv_id         TEXT NOT NULL DEFAULT '',
             session_id      TEXT NOT NULL DEFAULT '',
             source_chunk_id TEXT,
             origin          TEXT
         );
CREATE UNIQUE INDEX idx_code_graph_snapshots_origin
             ON code_graph_snapshots(origin) WHERE origin IS NOT NULL;
CREATE INDEX idx_code_graph_snapshots_file
             ON code_graph_snapshots(project, file, seq);
CREATE TABLE code_graph_snap_hw (
             project TEXT NOT NULL,
             file    TEXT NOT NULL,
             seq     INTEGER NOT NULL,
             PRIMARY KEY (project, file)
         );
CREATE INDEX idx_code_evolution_project ON code_evolution(project_name, file_path);
CREATE INDEX idx_chunks_min_trust ON chunks(min_trust);
CREATE TABLE provenance_events (
            event_id        TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            message_key     TEXT NOT NULL,
            seq             INTEGER NOT NULL,
            channel         TEXT NOT NULL,
            trust_tier      INTEGER NOT NULL DEFAULT 0
                CHECK (trust_tier BETWEEN 0 AND 5),
            parent_event_id TEXT REFERENCES provenance_events(event_id),
            receipt_kind    TEXT NOT NULL,
            receipt_ref     TEXT,
            observed_at     TEXT NOT NULL
         );
CREATE INDEX idx_provenance_events_conversation_seq
            ON provenance_events(conversation_id, seq);
CREATE TABLE chunk_spans (
            chunk_id    TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
            event_id    TEXT NOT NULL REFERENCES provenance_events(event_id),
            start_char  INTEGER NOT NULL CHECK (start_char >= 0),
            end_char    INTEGER NOT NULL CHECK (end_char >= start_char),
            content_hash TEXT NOT NULL,
            PRIMARY KEY (chunk_id, event_id, start_char, end_char)
         );
CREATE INDEX idx_chunk_spans_chunk ON chunk_spans(chunk_id);
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE VIRTUAL TABLE chunks_fts USING fts5(
        content,
        content='chunks',
        content_rowid='rowid',
        tokenize='porter unicode61'
    );
CREATE TRIGGER chunks_fts_ai AFTER INSERT ON chunks BEGIN
        INSERT INTO chunks_fts(rowid, content) VALUES (new.rowid, new.content);
    END;
CREATE TRIGGER chunks_fts_ad AFTER DELETE ON chunks BEGIN
        INSERT INTO chunks_fts(chunks_fts, rowid, content)
        VALUES ('delete', old.rowid, old.content);
    END;
CREATE TRIGGER chunks_fts_au AFTER UPDATE OF content ON chunks BEGIN
        INSERT INTO chunks_fts(chunks_fts, rowid, content)
        VALUES ('delete', old.rowid, old.content);
        INSERT INTO chunks_fts(rowid, content) VALUES (new.rowid, new.content);
    END;
CREATE TABLE episodes (
            id TEXT NOT NULL UNIQUE,
            conversation_id TEXT NOT NULL,
            project_name TEXT NOT NULL,
            ordinal INTEGER NOT NULL,
            first_uuid TEXT NOT NULL,
            last_uuid TEXT NOT NULL,
            timestamp TEXT NOT NULL,
            text TEXT NOT NULL,
            token_est INTEGER NOT NULL,
            echo_class INTEGER NOT NULL DEFAULT 0,
            source TEXT NOT NULL DEFAULT 'conversation'
        );
CREATE INDEX idx_episodes_conversation ON episodes(conversation_id, ordinal);
CREATE INDEX idx_episodes_timestamp ON episodes(timestamp);
CREATE VIRTUAL TABLE episodes_fts USING fts5(
            text,
            content='episodes',
            content_rowid='rowid',
            tokenize='porter unicode61'
        );
CREATE TRIGGER episodes_fts_ai AFTER INSERT ON episodes BEGIN
            INSERT INTO episodes_fts(rowid, text) VALUES (new.rowid, new.text);
        END;
CREATE TRIGGER episodes_fts_ad AFTER DELETE ON episodes BEGIN
            INSERT INTO episodes_fts(episodes_fts, rowid, text)
            VALUES ('delete', old.rowid, old.text);
        END;
CREATE TABLE session_cards (
            conversation_id TEXT PRIMARY KEY,
            project_name TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            identifiers TEXT NOT NULL DEFAULT '[]',
            decisions TEXT NOT NULL DEFAULT '[]',
            task_state TEXT NOT NULL DEFAULT '',
            receipts TEXT NOT NULL DEFAULT '[]',
            first_ts TEXT NOT NULL DEFAULT '',
            last_ts TEXT NOT NULL DEFAULT '',
            episode_count INTEGER NOT NULL DEFAULT 0
        );
CREATE TABLE episode_watermarks (
            rel_path TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            source_bytes INTEGER NOT NULL,
            tail_hash TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            resume_offset INTEGER NOT NULL DEFAULT 0,
            resume_ordinal INTEGER NOT NULL DEFAULT 0
        );
CREATE TABLE episode_compact_records (
            uuid TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            timestamp TEXT NOT NULL DEFAULT ''
        );
CREATE TABLE assertions (
            id INTEGER PRIMARY KEY,
            source TEXT NOT NULL
                CHECK(source IN ('user_decision','csr_resolve','witness','task')),
            target_kind TEXT NOT NULL CHECK(target_kind IN ('chunk','session','claim')),
            target_id TEXT NOT NULL,
            state TEXT NOT NULL CHECK(state IN ('superseded','annotate','proposed')),
            claim TEXT,
            pattern_json TEXT,
            receipt TEXT NOT NULL CHECK(length(receipt)>0),
            asserted_at TEXT,
            source_row TEXT,
            UNIQUE(source,target_kind,target_id)
         );
CREATE INDEX idx_assertions_target
            ON assertions(target_kind, target_id);
CREATE TABLE narrative_usage (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            ts TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
            call_site TEXT NOT NULL,
            model TEXT NOT NULL,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            cache_read_tokens INTEGER NOT NULL DEFAULT 0,
            cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
            duration_ms INTEGER NOT NULL DEFAULT 0,
            success INTEGER NOT NULL DEFAULT 1
         , ref_id TEXT);
CREATE TABLE journal_headlines (
            session_id TEXT PRIMARY KEY,
            content_hash TEXT NOT NULL,
            headline TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            model TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE TABLE ratification_scores (
            conversation_id TEXT PRIMARY KEY,
            score REAL NOT NULL,
            acts_json TEXT NOT NULL,
            ledger_refs TEXT,
            extractor_version TEXT NOT NULL,
            extracted_at INTEGER NOT NULL
         , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE TABLE session_instrumentation (
             session_id       TEXT PRIMARY KEY,
             transcript_size  INTEGER NOT NULL DEFAULT 0,
             transcript_mtime INTEGER NOT NULL DEFAULT 0,
             error_count      INTEGER NOT NULL DEFAULT 0,
             steer_count      INTEGER NOT NULL DEFAULT 0,
             turn_count       INTEGER NOT NULL DEFAULT 0,
             errors_json      TEXT NOT NULL DEFAULT '[]',
             steers_json      TEXT NOT NULL DEFAULT '[]',
             computed_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE VIRTUAL TABLE reflections_fts USING fts5(
        id UNINDEXED,
        content,
        tokenize='porter unicode61'
    );
CREATE TRIGGER reflections_fts_ai AFTER INSERT ON reflections BEGIN
        DELETE FROM reflections_fts WHERE id = new.id;
        INSERT INTO reflections_fts(id, content) VALUES (new.id, new.content);
    END;
CREATE TRIGGER reflections_fts_ad AFTER DELETE ON reflections BEGIN
        DELETE FROM reflections_fts WHERE id = old.id;
    END;
CREATE TRIGGER reflections_fts_au AFTER UPDATE OF content ON reflections BEGIN
        DELETE FROM reflections_fts WHERE id = old.id;
        INSERT INTO reflections_fts(id, content) VALUES (new.id, new.content);
    END;
CREATE TABLE resolution_ledger (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chunk_id TEXT NOT NULL,
            status TEXT NOT NULL CHECK(status IN ('resolved','still_open','regressed')),
            evidence TEXT NOT NULL,
            claim TEXT,
            source TEXT NOT NULL DEFAULT 'agent'
                CHECK(source IN ('agent','user_confirmed')),
            created_at TEXT DEFAULT (datetime('now'))
         , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5), event_id TEXT REFERENCES provenance_events(event_id));
CREATE INDEX idx_resolution_chunk ON resolution_ledger(chunk_id, id);
CREATE TRIGGER resolution_source_insert_guard
         BEFORE INSERT ON resolution_ledger
         WHEN NEW.source NOT IN ('agent','user_confirmed')
         BEGIN
             SELECT RAISE(ABORT, 'invalid resolution source');
         END;
CREATE TRIGGER resolution_source_immutable_guard
         BEFORE UPDATE OF source ON resolution_ledger
         WHEN NEW.source <> OLD.source
         BEGIN
             SELECT RAISE(ABORT, 'resolution source is immutable');
         END;
CREATE TABLE session_registry (
            session_id TEXT PRIMARY KEY,
            project TEXT NOT NULL,
            first_prompt TEXT,
            first_ts TEXT,
            last_ts TEXT,
            prompt_count INTEGER NOT NULL DEFAULT 0
         );
CREATE INDEX idx_session_registry_project ON session_registry(project);
CREATE TABLE resolution_proposals (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chunk_id TEXT NOT NULL,
            claim TEXT,
            evidence TEXT NOT NULL,
            session_id TEXT NOT NULL,
            created_at TEXT DEFAULT (datetime('now')), min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5),
            UNIQUE(chunk_id, session_id)
         );
CREATE TABLE local_bindings (
            project TEXT NOT NULL,
            file    TEXT NOT NULL,
            scope   TEXT NOT NULL,
            name    TEXT NOT NULL,
            PRIMARY KEY (project, file, scope, name)
        );
CREATE TABLE edge_scope_chains (
            project TEXT NOT NULL,
            file    TEXT NOT NULL,
            src_id  TEXT NOT NULL,
            dst_id  TEXT NOT NULL,
            kind    TEXT NOT NULL,
            chain   TEXT NOT NULL,
            PRIMARY KEY (src_id, dst_id, kind, chain)
        );
CREATE INDEX idx_edge_scope_chains_file ON edge_scope_chains(project, file);
CREATE TABLE witness_ledger (
            id INTEGER PRIMARY KEY,
            project TEXT NOT NULL,
            file TEXT NOT NULL,
            symbol TEXT,
            span_start INTEGER, span_end INTEGER,
            stamp TEXT NOT NULL,
            tier TEXT NOT NULL CHECK (tier IN ('worktree','committed')),
            at_oid TEXT,
            source_kind TEXT NOT NULL,
            source_id TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
CREATE UNIQUE INDEX idx_witness_ledger_identity ON witness_ledger (project, file, COALESCE(symbol,''), COALESCE(span_start,-1), COALESCE(span_end,-1), stamp, tier, COALESCE(at_oid,''), source_kind, COALESCE(source_id,''));
CREATE INDEX idx_witness_ledger_lookup ON witness_ledger(project, file, symbol);
CREATE INDEX idx_witness_ledger_file_symbol ON witness_ledger(file, symbol, at_oid);
CREATE TABLE witness_generations (
            id INTEGER PRIMARY KEY,
            generation_id TEXT NOT NULL UNIQUE,
            project TEXT NOT NULL,
            file TEXT NOT NULL,
            repo_root TEXT,
            head_oid TEXT NOT NULL,
            extractor_version TEXT NOT NULL,
            status TEXT NOT NULL CHECK (status IN ('complete','incomplete')),
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            completed_at TEXT
        );
CREATE INDEX idx_witness_generations_lookup
            ON witness_generations(project, file, status, id);
CREATE INDEX idx_witness_generations_skip
            ON witness_generations(project, file, head_oid, extractor_version, status);
CREATE TABLE witness_verdicts (
            id INTEGER PRIMARY KEY,
            witness_id INTEGER NOT NULL,
            verdict TEXT NOT NULL CHECK (verdict IN ('anchor_obsolete','anchor_reinstated','superseded_by')),
            successor_witness_id INTEGER,
            receipt_oid TEXT,
            observed_head_oid TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        , receipt_committed_at TEXT, min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE INDEX idx_witness_verdicts_witness ON witness_verdicts(witness_id);
CREATE TABLE witness_chunk_bindings (
            witness_id INTEGER NOT NULL REFERENCES witness_ledger(id),
            chunk_id TEXT NOT NULL,
            PRIMARY KEY (witness_id, chunk_id)
        );
CREATE INDEX idx_witness_chunk_bindings_chunk
            ON witness_chunk_bindings(chunk_id);
CREATE INDEX idx_witness_verdicts_recap_created
            ON witness_verdicts(
                julianday(created_at) DESC,
                id DESC,
                witness_id,
                verdict,
                receipt_oid,
                created_at
            )
            WHERE verdict IN ('superseded_by', 'anchor_obsolete');
CREATE INDEX idx_resolution_open_recent
            ON resolution_ledger(id DESC, chunk_id, status)
            WHERE status IN ('still_open', 'regressed');
CREATE INDEX idx_chunk_provenance_source_conv
            ON chunk_provenance(source_conv_id);
CREATE INDEX idx_code_nodes_first_conv ON code_nodes(first_conv_id);
CREATE INDEX idx_code_nodes_last_conv ON code_nodes(last_conv_id);
CREATE TABLE dream_threads (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            episode_hash TEXT NOT NULL,
            session_id TEXT NOT NULL,
            project TEXT NOT NULL,
            thread TEXT NOT NULL,
            evidence_quote TEXT NOT NULL,
            files_json TEXT NOT NULL,
            receipt_tier TEXT NOT NULL CHECK (receipt_tier IN ('verdict','witnessed','unverified')),
            receipts_json TEXT NOT NULL,
            model TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now')), min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5),
            UNIQUE(episode_hash, thread)
        );
CREATE INDEX idx_dream_threads_session ON dream_threads(session_id);
CREATE INDEX idx_dream_threads_project ON dream_threads(project);
CREATE TABLE dream_plans (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            plan_hash TEXT NOT NULL UNIQUE,
            item_id TEXT NOT NULL,
            project TEXT NOT NULL,
            session_id TEXT NOT NULL,
            context TEXT NOT NULL,
            steps_json TEXT NOT NULL,
            files_json TEXT NOT NULL,
            acceptance TEXT,
            dropped INTEGER NOT NULL DEFAULT 0,
            model TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE INDEX idx_dream_plans_item ON dream_plans(item_id);
CREATE INDEX idx_narrative_usage_ref ON narrative_usage(ref_id);
CREATE TABLE dream_attributions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            dream_id TEXT NOT NULL,
            kind TEXT,
            emitted_at TEXT,
            bound_session_id TEXT,
            bound_at TEXT,
            outcome_episode_id TEXT,
            outcome TEXT,
            receipts_json TEXT NOT NULL DEFAULT '[]',
            CHECK (bound_session_id IS NOT NULL OR kind IS NOT NULL)
        );
CREATE UNIQUE INDEX idx_dream_attributions_binding
            ON dream_attributions(dream_id, bound_session_id);
CREATE UNIQUE INDEX idx_dream_attributions_emission
            ON dream_attributions(dream_id, kind) WHERE bound_session_id IS NULL;
CREATE INDEX idx_dream_attributions_dream
            ON dream_attributions(dream_id);
CREATE TABLE narrative_reservations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            attempt_key TEXT NOT NULL UNIQUE,
            ref_id TEXT,
            call_site TEXT NOT NULL,
            model TEXT,
            state TEXT NOT NULL DEFAULT 'reserved'
                CHECK (state IN ('reserved','finalised','abandoned')),
            usage_id INTEGER,
            reserved_at TEXT NOT NULL DEFAULT (datetime('now')),
            settled_at TEXT,
            note TEXT
        );
CREATE INDEX idx_narrative_reservations_state
            ON narrative_reservations(state);
CREATE INDEX idx_narrative_reservations_ref
            ON narrative_reservations(ref_id);
CREATE TABLE dream_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            dream_id TEXT NOT NULL,
            channel TEXT NOT NULL,
            session_id TEXT,
            delivered_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
CREATE UNIQUE INDEX idx_dream_deliveries_unique
            ON dream_deliveries(dream_id, channel);
CREATE INDEX idx_dream_deliveries_at
            ON dream_deliveries(delivered_at);
CREATE TABLE correction_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_session8 TEXT NOT NULL,
            source_turn INTEGER NOT NULL,
            source_date TEXT NOT NULL,
            target_session_id TEXT NOT NULL,
            delivered_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(source_session8, source_turn, source_date, target_session_id)
        );
CREATE TABLE dreams_v1 (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            dream_id TEXT NOT NULL UNIQUE,
            project TEXT NOT NULL,
            category TEXT NOT NULL CHECK (category IN ('unfinished','strategy','supersession')),
            subject_key TEXT,
            revision_hash TEXT NOT NULL,
            prose TEXT NOT NULL,
            evidence_provenance TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            status TEXT NOT NULL DEFAULT 'open'
        , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE INDEX idx_dreams_v1_lookup
            ON dreams_v1(project, category, revision_hash);
CREATE TABLE memory_registry (
            file_path        TEXT PRIMARY KEY,
            project           TEXT NOT NULL,
            slug              TEXT NOT NULL,
            description       TEXT,
            mem_type          TEXT,
            origin_session_id TEXT,
            modified_ts       TEXT,
            file_mtime        INTEGER NOT NULL,
            content_hash      TEXT NOT NULL,
            links_json        TEXT NOT NULL DEFAULT '[]',
            last_seen_scan    INTEGER NOT NULL
        );
CREATE INDEX idx_memory_registry_origin ON memory_registry(origin_session_id);
CREATE INDEX idx_memory_registry_project ON memory_registry(project);
CREATE TABLE rerank_exposure_impressions (
            impression_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            project TEXT NOT NULL,
            surface TEXT NOT NULL,
            query_hash TEXT,
            query_embedding BLOB,
            intent TEXT NOT NULL,
            shown_at TEXT NOT NULL,
            feature_schema INTEGER NOT NULL,
            item_count INTEGER NOT NULL,
            legacy INTEGER NOT NULL DEFAULT 0
        );
CREATE INDEX idx_rerank_impressions_session_time
            ON rerank_exposure_impressions(session_id, shown_at);
CREATE INDEX idx_rerank_impressions_time
            ON rerank_exposure_impressions(shown_at);
CREATE TABLE rerank_exposure_items (
            impression_id TEXT NOT NULL REFERENCES rerank_exposure_impressions(impression_id)
                ON DELETE CASCADE,
            rank INTEGER NOT NULL,
            memory_id TEXT NOT NULL,
            conversation_id TEXT,
            source_type TEXT NOT NULL,
            baseline_score REAL,
            cosine REAL,
            recency REAL,
            graph_proximity REAL,
            author TEXT,
            is_scaffold INTEGER NOT NULL DEFAULT 0,
            is_mechanic INTEGER NOT NULL DEFAULT 0,
            supersedes INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (impression_id, rank),
            UNIQUE (impression_id, memory_id, source_type)
        );
CREATE INDEX idx_rerank_exposure_items_memory
            ON rerank_exposure_items(memory_id);
CREATE TABLE rerank_reaction_labels (
            session_id TEXT NOT NULL,
            assistant_turn INTEGER NOT NULL,
            next_user_turn INTEGER NOT NULL,
            assistant_ts TEXT,
            next_user_ts TEXT,
            reaction TEXT NOT NULL CHECK (reaction IN
                ('acceptance','correction','reask','redirect','abstain')),
            proposed_reaction TEXT,
            confidence REAL NOT NULL,
            runner_up_score REAL NOT NULL,
            margin REAL NOT NULL,
            pickup_similarity REAL,
            next_user_text TEXT NOT NULL,
            near_miss INTEGER NOT NULL DEFAULT 0,
            classifier_hash TEXT NOT NULL,
            transcript_mtime INTEGER NOT NULL,
            harvested_at TEXT NOT NULL,
            PRIMARY KEY (session_id, assistant_turn, classifier_hash)
        );
CREATE INDEX idx_rerank_reactions_session_time
            ON rerank_reaction_labels(session_id, assistant_ts);
CREATE INDEX idx_rerank_reactions_audit
            ON rerank_reaction_labels(classifier_hash, reaction, near_miss);
CREATE TABLE rerank_harvest_state (
            session_id TEXT NOT NULL,
            classifier_hash TEXT NOT NULL,
            transcript_mtime INTEGER NOT NULL,
            label_count INTEGER NOT NULL,
            contaminated INTEGER NOT NULL DEFAULT 0,
            harvested_at TEXT NOT NULL,
            PRIMARY KEY (session_id, classifier_hash)
        );
CREATE TABLE rerank_models (
            model_id TEXT PRIMARY KEY,
            feature_schema INTEGER NOT NULL,
            classifier_hash TEXT NOT NULL,
            seed INTEGER NOT NULL,
            cutoff_ts TEXT,
            train_start_ts TEXT,
            train_end_ts TEXT,
            eval_start_ts TEXT,
            eval_end_ts TEXT,
            train_impressions INTEGER NOT NULL,
            train_rows INTEGER NOT NULL,
            eval_impressions INTEGER NOT NULL,
            eval_rows INTEGER NOT NULL,
            eval_clusters INTEGER NOT NULL,
            cluster_wins INTEGER NOT NULL,
            cluster_losses INTEGER NOT NULL,
            cluster_ties INTEGER NOT NULL,
            excluded_contaminated INTEGER NOT NULL,
            abstained_reactions INTEGER NOT NULL,
            acceptance_labels INTEGER NOT NULL,
            correction_labels INTEGER NOT NULL,
            reask_labels INTEGER NOT NULL,
            redirect_labels INTEGER NOT NULL,
            near_miss_labels INTEGER NOT NULL,
            baseline_ndcg5 REAL,
            trained_ndcg5 REAL,
            baseline_mrr REAL,
            trained_mrr REAL,
            curated_baseline_score REAL,
            curated_trained_score REAL,
            curated_case_count INTEGER NOT NULL DEFAULT 0,
            curated_veto_epsilon REAL NOT NULL,
            gate_status TEXT NOT NULL CHECK (gate_status IN
                ('passed','failed','insufficient_data','error')),
            gate_reason TEXT NOT NULL,
            weights_json TEXT,
            normalization_json TEXT,
            trained_at TEXT NOT NULL
        );
CREATE INDEX idx_rerank_models_latest
            ON rerank_models(trained_at DESC, model_id DESC);
CREATE TABLE rerank_gate_clusters (
            model_id TEXT NOT NULL REFERENCES rerank_models(model_id),
            cluster_id TEXT NOT NULL,
            impression_count INTEGER NOT NULL,
            distinct_session_count INTEGER NOT NULL,
            candidate_count INTEGER NOT NULL,
            baseline_ndcg5 REAL NOT NULL,
            trained_ndcg5 REAL NOT NULL,
            outcome TEXT NOT NULL CHECK (outcome IN ('win','loss','tie')),
            PRIMARY KEY (model_id, cluster_id)
        );
CREATE TABLE episode_index (
            episode_id             TEXT PRIMARY KEY,     -- reflections.id
            session_id             TEXT NOT NULL,
            project                TEXT NOT NULL,
            ts                     TEXT NOT NULL,
            outcome                TEXT NOT NULL,
            request                TEXT NOT NULL DEFAULT '',
            completed              TEXT NOT NULL DEFAULT '',
            next_steps             TEXT,
            blockers               TEXT,
            todo_count             INTEGER NOT NULL DEFAULT 0,
            files_json             TEXT NOT NULL DEFAULT '[]',
            anchors_json           TEXT NOT NULL DEFAULT '[]',
            prev_episode_id        TEXT,
            present_at_head        INTEGER,
            days_since_last_touch  INTEGER,
            refreshed_at           TEXT NOT NULL DEFAULT (datetime('now'))
        , min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5));
CREATE INDEX idx_episode_index_project_ts ON episode_index(project, ts);
CREATE INDEX idx_episode_index_session ON episode_index(session_id);
CREATE INDEX idx_episode_index_prev ON episode_index(prev_episode_id);
CREATE TABLE dream_relations (
            id               INTEGER PRIMARY KEY AUTOINCREMENT,
            project          TEXT NOT NULL,
            ep_a             TEXT NOT NULL,   -- episode_index.episode_id, superseded side
            ep_b             TEXT NOT NULL,   -- episode_index.episode_id, superseding side
            relation         TEXT NOT NULL CHECK (relation IN ('replaced_by','extended_by')),
            generator        TEXT NOT NULL CHECK (generator IN ('ledger','era','relapse')),
            topic_key        TEXT NOT NULL,
            tier             TEXT NOT NULL CHECK (tier IN ('verdict','witnessed','unverified')),
            quote_a          TEXT NOT NULL DEFAULT '',
            quote_b          TEXT NOT NULL DEFAULT '',
            load_bearing_oid TEXT,
            aux_oid          TEXT,
            oid_provenance   TEXT NOT NULL DEFAULT 'git_derived'
                CHECK (oid_provenance IN ('git_derived','created_at_fallback')),
            gate_score       REAL,
            now_hook         TEXT,
            status           TEXT NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued','drained','archived')),
            dream_id         TEXT,
            created_at       TEXT NOT NULL DEFAULT (datetime('now')), min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5),
            UNIQUE(project, ep_a, ep_b, relation)
        );
CREATE INDEX idx_dream_relations_queue
            ON dream_relations(project, status, gate_score DESC);
CREATE INDEX idx_dream_relations_topic
            ON dream_relations(project, topic_key);
CREATE TABLE backfill_state (
            stage      TEXT NOT NULL,
            project    TEXT NOT NULL DEFAULT '',
            cursor     TEXT,
            updated_at TEXT NOT NULL DEFAULT (datetime('now')),
            PRIMARY KEY (stage, project)
        );
CREATE TABLE backfill_discards (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            pair_key   TEXT NOT NULL,
            reason     TEXT NOT NULL,
            raw_json   TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now'))
        );
CREATE INDEX idx_backfill_discards_pair ON backfill_discards(pair_key);
CREATE INDEX idx_backfill_discards_reason ON backfill_discards(reason);
CREATE TABLE backfill_unfinished_receipts (
            seed_episode_id       TEXT PRIMARY KEY,  -- episode_index.episode_id
            project               TEXT NOT NULL,
            corpus_scanned        INTEGER NOT NULL,
            max_score             REAL NOT NULL,
            argmax_episode        TEXT,
            confusion_matrix_json TEXT NOT NULL,
            created_at            TEXT NOT NULL DEFAULT (datetime('now'))
        );
CREATE INDEX idx_backfill_unfinished_receipts_project
            ON backfill_unfinished_receipts(project);
CREATE TABLE intent_events (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id      TEXT NOT NULL,
            project         TEXT NOT NULL,
            turn            INTEGER NOT NULL,
            kind            TEXT NOT NULL CHECK (kind IN ('correction','redirect','abandoned')),
            quote           TEXT NOT NULL,
            transcript_path TEXT NOT NULL,
            byte_start      INTEGER NOT NULL,
            byte_end        INTEGER NOT NULL,
            prior_claim     TEXT NOT NULL DEFAULT '',
            symbol          TEXT,
            file            TEXT,
            classifier_hash TEXT NOT NULL,
            ts              TEXT NOT NULL,
            created_at      TEXT NOT NULL DEFAULT (datetime('now')), detector TEXT, classifier_score TEXT, marker TEXT, min_trust INTEGER NOT NULL DEFAULT 0 CHECK(min_trust BETWEEN 0 AND 5),
            UNIQUE(session_id, transcript_path, turn, kind, byte_start)
         );
CREATE INDEX idx_intent_events_project_ts ON intent_events(project, ts);
CREATE INDEX idx_intent_events_project_symbol ON intent_events(project, symbol);
CREATE TRIGGER intent_events_no_delete
            BEFORE DELETE ON intent_events
            BEGIN SELECT RAISE(ABORT, 'intent_events is append-only'); END;
CREATE INDEX idx_provenance_events_parent ON provenance_events(parent_event_id);
CREATE TABLE artifact_derivations (
            artifact_kind TEXT NOT NULL,
            artifact_id TEXT NOT NULL,
            artifact_start_char INTEGER NOT NULL CHECK(artifact_start_char >= 0),
            artifact_end_char INTEGER NOT NULL CHECK(artifact_end_char >= artifact_start_char),
            support_event_id TEXT REFERENCES provenance_events(event_id),
            -- Keep the receipt when an importer replaces/deletes a chunk.
            -- Cold-path validation treats a missing/version-mismatched parent
            -- as Unknown; a restrictive FK would block ordinary reimports.
            support_chunk_id TEXT,
            support_start_char INTEGER NOT NULL CHECK(support_start_char >= 0),
            support_end_char INTEGER NOT NULL CHECK(support_end_char >= support_start_char),
            CHECK(support_event_id IS NOT NULL OR support_chunk_id IS NOT NULL)
         );
CREATE INDEX idx_artifact_derivations_artifact
            ON artifact_derivations(artifact_kind,artifact_id);
CREATE INDEX idx_artifact_derivations_support_event
            ON artifact_derivations(support_event_id);
CREATE INDEX idx_provenance_events_snapshot
            ON provenance_events(json_extract(receipt_ref,'$.kind'), json_extract(receipt_ref,'$.id'))
            WHERE receipt_kind='artifact_input';
CREATE UNIQUE INDEX idx_artifact_derivations_identity
            ON artifact_derivations(artifact_kind,artifact_id,artifact_start_char,artifact_end_char,
                COALESCE(support_event_id,''),COALESCE(support_chunk_id,''),support_start_char,support_end_char);
CREATE TRIGGER confirmation_event_no_update
            BEFORE UPDATE ON provenance_events WHEN OLD.channel='user_confirmation'
            BEGIN SELECT RAISE(ABORT,'confirmation events are immutable'); END;
CREATE TRIGGER confirmation_event_no_delete
            BEFORE DELETE ON provenance_events WHEN OLD.channel='user_confirmation'
            BEGIN SELECT RAISE(ABORT,'confirmation events are immutable'); END;
CREATE TRIGGER intent_events_no_update BEFORE UPDATE ON intent_events
        WHEN NEW.id IS NOT OLD.id OR NEW.session_id IS NOT OLD.session_id
          OR NEW.project IS NOT OLD.project OR NEW.turn IS NOT OLD.turn
          OR NEW.kind IS NOT OLD.kind OR NEW.quote IS NOT OLD.quote
          OR NEW.transcript_path IS NOT OLD.transcript_path
          OR NEW.byte_start IS NOT OLD.byte_start OR NEW.byte_end IS NOT OLD.byte_end
          OR NEW.prior_claim IS NOT OLD.prior_claim OR NEW.symbol IS NOT OLD.symbol
          OR NEW.file IS NOT OLD.file OR NEW.classifier_hash IS NOT OLD.classifier_hash
          OR NEW.ts IS NOT OLD.ts OR NEW.created_at IS NOT OLD.created_at
          OR NEW.detector IS NOT OLD.detector OR NEW.classifier_score IS NOT OLD.classifier_score
          OR NEW.marker IS NOT OLD.marker
        BEGIN SELECT RAISE(ABORT,'intent_events is append-only'); END;
CREATE TABLE reaction_shadow_files (
            path       TEXT PRIMARY KEY,
            mtime_ns   INTEGER NOT NULL,
            size       INTEGER NOT NULL,
            entrypoint TEXT,
            models     TEXT NOT NULL,
            pairs      INTEGER NOT NULL DEFAULT 0,
            complete   INTEGER NOT NULL DEFAULT 0,
            scanned_at TEXT NOT NULL
        );
CREATE TABLE reaction_shadow_scores (
            turn_uuid              TEXT NOT NULL,
            model                  TEXT NOT NULL,
            model_sha256           TEXT NOT NULL,
            session_id             TEXT NOT NULL,
            project_dir            TEXT NOT NULL,
            ts                     TEXT,
            p_correction           REAL NOT NULL,
            p_acceptance           REAL NOT NULL,
            n_tokens               INTEGER NOT NULL,
            previous_human_request TEXT NOT NULL,
            assistant_tail         TEXT NOT NULL,
            human_turn             TEXT NOT NULL,
            scored_at              TEXT NOT NULL,
            PRIMARY KEY (turn_uuid, model_sha256)
        );
CREATE INDEX idx_reaction_shadow_session
            ON reaction_shadow_scores(session_id);
CREATE INDEX idx_reaction_shadow_ts
            ON reaction_shadow_scores(ts);
CREATE TABLE transcript_mirror (
            rel_path       TEXT PRIMARY KEY,
            source_bytes   INTEGER NOT NULL,
            tail_hash      TEXT NOT NULL,
            zst_bytes      INTEGER NOT NULL,
            frames         INTEGER NOT NULL,
            sealed         INTEGER NOT NULL DEFAULT 0,
            updated_at     TEXT NOT NULL,
            source_gone_at TEXT
        );
CREATE TABLE legacy_import_frontier (
            conversation_id TEXT PRIMARY KEY,
            after_seq       INTEGER NOT NULL,
            first_chunk     INTEGER NOT NULL,
            recorded_at     TEXT NOT NULL
        );
CREATE TABLE legacy_import_unplaced (
            conversation_id TEXT PRIMARY KEY,
            first_tried_at  TEXT NOT NULL,
            last_tried_at   TEXT NOT NULL,
            tries           INTEGER NOT NULL DEFAULT 1
        );
CREATE TABLE queued_prompt_chunks (
            chunk_id        TEXT PRIMARY KEY,
            conversation_id TEXT NOT NULL,
            line_offset     INTEGER NOT NULL,
            part            INTEGER NOT NULL,
            indexed_at      TEXT NOT NULL
        );
CREATE INDEX idx_queued_prompt_chunks_prompt
            ON queued_prompt_chunks(conversation_id, line_offset);
CREATE TABLE queued_prompt_scan (
            conversation_id TEXT PRIMARY KEY,
            scanned_at      TEXT NOT NULL,
            found           INTEGER NOT NULL,
            added           INTEGER NOT NULL
        );
CREATE TABLE codemap_repos (
        common_dir   TEXT PRIMARY KEY,
        main_path    TEXT,
        source       TEXT NOT NULL,
        enabled      INTEGER NOT NULL DEFAULT 1,
        added_at     INTEGER NOT NULL,
        last_poll_at INTEGER,
        status       TEXT NOT NULL DEFAULT 'ok'
    );
CREATE TABLE codemap_views (
        id             INTEGER PRIMARY KEY,
        common_dir     TEXT NOT NULL,
        worktree_path  TEXT NOT NULL UNIQUE,
        branch         TEXT,
        head_oid       TEXT,
        index_mtime_ns INTEGER,
        index_size     INTEGER,
        scanned_at     INTEGER,
        status         TEXT NOT NULL,
        files          INTEGER NOT NULL DEFAULT 0,
        truncated      INTEGER NOT NULL DEFAULT 0,
        scan_ms        INTEGER
    );
CREATE INDEX idx_codemap_views_common_dir ON codemap_views(common_dir);
CREATE TABLE codemap_view_files (
        view_id  INTEGER NOT NULL,
        path     TEXT NOT NULL,
        blob_oid TEXT NOT NULL,
        dirty    INTEGER NOT NULL DEFAULT 0,
        size     INTEGER,
        mtime_ns INTEGER,
        PRIMARY KEY (view_id, path)
    ) WITHOUT ROWID;
CREATE INDEX idx_codemap_view_files_blob ON codemap_view_files(blob_oid);
CREATE INDEX idx_codemap_view_files_path ON codemap_view_files(path);
CREATE TABLE codemap_blobs (
        blob_oid          TEXT NOT NULL,
        extractor_version TEXT NOT NULL,
        lang              TEXT,
        status            TEXT NOT NULL,
        defs              INTEGER NOT NULL DEFAULT 0,
        parsed_at         INTEGER NOT NULL,
        PRIMARY KEY (blob_oid, extractor_version)
    ) WITHOUT ROWID;
CREATE TABLE codemap_defs (
        blob_oid          TEXT NOT NULL,
        extractor_version TEXT NOT NULL,
        name              TEXT NOT NULL,
        fqname            TEXT,
        kind              TEXT NOT NULL,
        span_start        INTEGER NOT NULL,
        span_end          INTEGER NOT NULL,
        signature         TEXT
    );
CREATE INDEX idx_codemap_defs_blob ON codemap_defs(blob_oid, extractor_version);
CREATE INDEX idx_codemap_defs_name ON codemap_defs(name);
CREATE TABLE codemap_queue (
        path        TEXT PRIMARY KEY,
        enqueued_at INTEGER NOT NULL
    );
CREATE TABLE codemap_signals (
        cwd        TEXT PRIMARY KEY,
        last_at    INTEGER NOT NULL,
        source     TEXT NOT NULL,
        common_dir TEXT,
        status     TEXT
    );
CREATE VIRTUAL TABLE codemap_fts USING fts5(
        name,
        signature,
        path,
        blob_oid UNINDEXED,
        tokenize='porter unicode61'
    );
CREATE TABLE code_graph_project_coedit (
             project TEXT PRIMARY KEY,
             gen     INTEGER NOT NULL DEFAULT 0
         );
CREATE INDEX idx_code_nodes_basename ON code_nodes (substr(file, length(rtrim(file, replace(file, '/', ''))) + 1));
CREATE TRIGGER code_nodes_gen_ai AFTER INSERT ON code_nodes BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_nodes_gen_au AFTER UPDATE ON code_nodes BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_nodes_gen_ad AFTER DELETE ON code_nodes BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER repo_defs_gen_ai AFTER INSERT ON repo_defs BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER repo_defs_gen_au AFTER UPDATE ON repo_defs BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER repo_defs_gen_ad AFTER DELETE ON repo_defs BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER local_bindings_gen_ai AFTER INSERT ON local_bindings BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER local_bindings_gen_au AFTER UPDATE ON local_bindings BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER local_bindings_gen_ad AFTER DELETE ON local_bindings BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER edge_scope_chains_gen_ai AFTER INSERT ON edge_scope_chains BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER edge_scope_chains_gen_au AFTER UPDATE ON edge_scope_chains BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen) VALUES (NEW.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER edge_scope_chains_gen_ad AFTER DELETE ON edge_scope_chains BEGIN INSERT INTO code_graph_project_gen (project, gen) VALUES (OLD.project, 1)
     ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_edges_gen_ai AFTER INSERT ON code_edges BEGIN INSERT INTO code_graph_project_gen (project, gen)
           SELECT n.project, 1 FROM code_nodes n WHERE n.id = NEW.src_id
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen)
           SELECT d.project, 1 FROM code_nodes d
           WHERE d.id = NEW.dst_id
             AND NOT EXISTS (SELECT 1 FROM code_nodes s WHERE s.id = NEW.src_id)
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_edges_gen_au AFTER UPDATE ON code_edges BEGIN INSERT INTO code_graph_project_gen (project, gen)
           SELECT n.project, 1 FROM code_nodes n WHERE n.id = NEW.src_id
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen)
           SELECT d.project, 1 FROM code_nodes d
           WHERE d.id = NEW.dst_id
             AND NOT EXISTS (SELECT 1 FROM code_nodes s WHERE s.id = NEW.src_id)
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen)
           SELECT d.project, 1 FROM code_nodes d
           WHERE d.id = OLD.dst_id
             AND NOT EXISTS (SELECT 1 FROM code_nodes s WHERE s.id = OLD.src_id)
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_edges_gen_ad AFTER DELETE ON code_edges BEGIN INSERT INTO code_graph_project_gen (project, gen)
           SELECT n.project, 1 FROM code_nodes n WHERE n.id = OLD.src_id
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_gen (project, gen)
           SELECT d.project, 1 FROM code_nodes d
           WHERE d.id = OLD.dst_id
             AND NOT EXISTS (SELECT 1 FROM code_nodes s WHERE s.id = OLD.src_id)
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_evolution_gen_ai AFTER INSERT ON code_evolution BEGIN INSERT INTO code_graph_project_coedit (project, gen)
           SELECT n.project, 1 FROM code_nodes n
           WHERE substr(n.file, length(rtrim(n.file, replace(n.file, '/', ''))) + 1) = substr(NEW.file_path, length(rtrim(NEW.file_path, replace(NEW.file_path, '/', ''))) + 1)
             AND n.project IS NOT NULL AND n.project != ''
           GROUP BY n.project
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1;
         INSERT INTO code_graph_project_coedit (project, gen)
           SELECT NEW.project_name, 1 WHERE NEW.project_name IS NOT NULL AND NEW.project_name != ''
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_evolution_gen_au AFTER UPDATE ON code_evolution BEGIN INSERT INTO code_graph_project_coedit (project, gen)
           SELECT n.project, 1 FROM code_nodes n
           WHERE substr(n.file, length(rtrim(n.file, replace(n.file, '/', ''))) + 1) = substr(OLD.file_path, length(rtrim(OLD.file_path, replace(OLD.file_path, '/', ''))) + 1)
             AND n.project IS NOT NULL AND n.project != ''
           GROUP BY n.project
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1;
         INSERT INTO code_graph_project_coedit (project, gen)
           SELECT OLD.project_name, 1 WHERE OLD.project_name IS NOT NULL AND OLD.project_name != ''
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; INSERT INTO code_graph_project_coedit (project, gen)
           SELECT n.project, 1 FROM code_nodes n
           WHERE substr(n.file, length(rtrim(n.file, replace(n.file, '/', ''))) + 1) = substr(NEW.file_path, length(rtrim(NEW.file_path, replace(NEW.file_path, '/', ''))) + 1)
             AND n.project IS NOT NULL AND n.project != ''
           GROUP BY n.project
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1;
         INSERT INTO code_graph_project_coedit (project, gen)
           SELECT NEW.project_name, 1 WHERE NEW.project_name IS NOT NULL AND NEW.project_name != ''
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TRIGGER code_evolution_gen_ad AFTER DELETE ON code_evolution BEGIN INSERT INTO code_graph_project_coedit (project, gen)
           SELECT n.project, 1 FROM code_nodes n
           WHERE substr(n.file, length(rtrim(n.file, replace(n.file, '/', ''))) + 1) = substr(OLD.file_path, length(rtrim(OLD.file_path, replace(OLD.file_path, '/', ''))) + 1)
             AND n.project IS NOT NULL AND n.project != ''
           GROUP BY n.project
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1;
         INSERT INTO code_graph_project_coedit (project, gen)
           SELECT OLD.project_name, 1 WHERE OLD.project_name IS NOT NULL AND OLD.project_name != ''
           ON CONFLICT(project) DO UPDATE SET gen = gen + 1; END;
CREATE TABLE identifier_postings(
            term TEXT NOT NULL,
            kind INTEGER NOT NULL,
            chunk_rowid INTEGER NOT NULL,
            PRIMARY KEY(term, chunk_rowid)
         ) WITHOUT ROWID;
CREATE INDEX identifier_postings_chunk
            ON identifier_postings(chunk_rowid);
CREATE TRIGGER identifier_postings_ad AFTER DELETE ON chunks BEGIN
            DELETE FROM identifier_postings WHERE chunk_rowid = old.rowid;
         END;
INSERT INTO meta(key, value) VALUES ('chunks_fts_external_content_v1', 'complete');
INSERT INTO meta(key, value) VALUES ('graph_drain_heartbeat', '4102444800 1 csr-engine-coedit-counters');
INSERT INTO meta(key, value) VALUES ('graph_gen_triggers_rev', '3');
INSERT INTO meta(key, value) VALUES ('reflections_fts_v1', '1');
INSERT INTO meta(key, value) VALUES ('steer_noise_filter_v1', '1');
INSERT INTO meta(key, value) VALUES ('steer_noise_filter_v2', '1');
INSERT INTO meta(key, value) VALUES ('strip_csr_memory_tag_from_derived_reflections_v1', '0');
INSERT INTO meta(key, value) VALUES ('witness_verdicts_v2_floor', '0');
INSERT INTO meta(key, value) VALUES ('worktree_path_backfill_v1', 'done');
