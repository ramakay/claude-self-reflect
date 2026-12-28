//! Synthetic fixtures only, as in the parent file: every transcript here is
//! written by its test.

use super::*;
use crate::import::scrub::skill_rows::lower::{
    apply_planned, plan, restore, run, Hold, LowerBounds, LowerReport, Mode, RestoreReport,
};
use crate::maintenance::MaintenanceLock;

const RECORD_MADE: &str = "SELECT name FROM sqlite_master WHERE name = 'skill_row_repairs'";

/// The maintenance lock the caller of an apply holds, in the lab's own folder.
/// Take it once in a test: a second one would wait for the first.
fn locked(lab: &Lab) -> MaintenanceLock {
    MaintenanceLock::acquire(lab._temp.path()).unwrap()
}

/// One run of the module on the lab's connection, inside `bounds`.
fn run_in(lab: &Lab, bounds: &LowerBounds, mode: Mode<'_>) -> Result<LowerReport> {
    let storage = &lab.storage;
    storage.with_connection(|conn| run(conn, &lab.root, bounds, mode))
}

fn dry(lab: &Lab) -> LowerReport {
    run_in(lab, &LowerBounds::default(), Mode::DryRun).unwrap()
}

fn apply(lab: &Lab, lock: &MaintenanceLock) -> LowerReport {
    apply_within(lab, lock, &LowerBounds::default())
}

fn apply_within(lab: &Lab, lock: &MaintenanceLock, bounds: &LowerBounds) -> LowerReport {
    run_in(lab, bounds, Mode::Apply(lock)).unwrap()
}

/// The first column of each row of a query, in the query's order.
fn column<T: rusqlite::types::FromSql>(lab: &Lab, sql: &str) -> Vec<T> {
    let read = |conn: &rusqlite::Connection| -> Result<Vec<T>> {
        let mut statement = conn.prepare(sql)?;
        let rows = statement
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<Vec<T>, _>>()?;
        Ok(rows)
    };
    lab.storage.with_connection(read).unwrap()
}

/// Every event tier and every chunk floor, each in id order.
fn tiers(lab: &Lab) -> (Vec<i64>, Vec<i64>) {
    let events = "SELECT trust_tier FROM provenance_events ORDER BY event_id";
    let floors = "SELECT min_trust FROM chunks ORDER BY id";
    (column(lab, events), column(lab, floors))
}

fn tier_of(lab: &Lab, event: &ProvenanceEvent) -> i64 {
    let id = &event.event_id;
    let sql = format!("SELECT trust_tier FROM provenance_events WHERE event_id = '{id}'");
    column::<i64>(lab, &sql)[0]
}

fn floors_of(lab: &Lab, chunks: &[String]) -> Vec<i64> {
    let floor = |id: &String| {
        let sql = format!("SELECT min_trust FROM chunks WHERE id = '{id}'");
        column::<i64>(lab, &sql)[0]
    };
    chunks.iter().map(floor).collect()
}

/// Every stored event, span and chunk, without the two columns a lowering
/// moves. A lowering leaves all of this as it is.
fn the_rest(lab: &Lab) -> Vec<String> {
    let events = "SELECT event_id || '|' || conversation_id || '|' || message_key || '|' || seq
                      || '|' || channel || '|' || COALESCE(parent_event_id, '') || '|'
                      || receipt_kind || '|' || COALESCE(receipt_ref, '') || '|' || observed_at
                    FROM provenance_events ORDER BY event_id";
    let spans = "SELECT chunk_id || '|' || event_id || '|' || start_char || '|' || end_char
                     || '|' || content_hash
                   FROM chunk_spans ORDER BY 1";
    let chunks = "SELECT id || '|' || conversation_id || '|' || project_name || '|' || content
                      || '|' || COALESCE(tool_result_share, -1) || '|' || is_sidechain
                    FROM chunks ORDER BY id";
    let mut rows: Vec<String> = column(lab, events);
    rows.extend(column::<String>(lab, spans));
    rows.extend(column::<String>(lab, chunks));
    rows
}

fn record_made(lab: &Lab) -> bool {
    !column::<String>(lab, RECORD_MADE).is_empty()
}

/// The record's rows as `event|chunk|prior|applied`, or nothing when no run
/// has made the record.
fn kept(lab: &Lab) -> Vec<String> {
    if !record_made(lab) {
        return Vec::new();
    }
    let rows = "SELECT event_id || '|' || chunk_id || '|' || prior_tier || '|' || applied_tier
                  FROM skill_row_repairs ORDER BY event_id, chunk_id";
    column(lab, rows)
}

/// Every row of the record, whole.
fn whole_record(lab: &Lab) -> Vec<String> {
    let rows = "SELECT event_id || '|' || chunk_id || '|' || prior_tier || '|' || applied_tier
                    || '|' || state || '|' || applied_at
                  FROM skill_row_repairs ORDER BY event_id, chunk_id";
    column(lab, rows)
}

/// A restore inside the bounds a run has when it is given none.
fn put_back(lab: &Lab, lock: &MaintenanceLock) -> RestoreReport {
    put_back_within(lab, lock, &LowerBounds::default())
}

/// A restore on the lab's connection, inside `bounds`.
fn put_back_within(lab: &Lab, lock: &MaintenanceLock, bounds: &LowerBounds) -> RestoreReport {
    let storage = &lab.storage;
    let back = storage.with_connection(|conn| restore(conn, bounds, lock));
    back.unwrap()
}

/// The plan judged one event and left it as it is: the reason.
fn only_hold(report: &LowerReport) -> Hold {
    assert_eq!((report.examined, report.eligible), (1, 0), "{report:?}");
    assert!(report.skips.is_empty(), "{report:?}");
    let reasons: Vec<Hold> = report.holds.keys().copied().collect();
    assert_eq!(reasons.len(), 1, "{report:?}");
    assert_eq!(report.held(reasons[0]), 1, "{report:?}");
    reasons[0]
}

/// Applies in a lab whose one listed event must be left as it is. Gives the
/// reason, after checking that no tier or floor moved.
fn held_in(lab: &Lab) -> Hold {
    let before = tiers(lab);
    let lock = locked(lab);
    let report = apply(lab, &lock);
    assert_eq!((report.lowered_events, report.lowered_chunks), (0, 0));
    assert_eq!(tiers(lab), before);
    assert!(!record_made(lab));
    only_hold(&report)
}

/// Loads one skill body into a new lab, lets `build` put something on it, and
/// applies. Gives why the event was left as it is.
fn held_after(build: impl FnOnce(&Lab, &Stored)) -> Hold {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    build(&lab, &stored);
    held_in(&lab)
}

/// Gives the stored event a child event in another session.
fn give_child(lab: &Lab, stored: &Stored) {
    let mut child = imported(OTHER_SESSION, KEY, "unused");
    child.parent_event_id = Some(stored.event.event_id.clone());
    lab.storage.insert_provenance_event(&child).unwrap();
}

/// Puts a resolution ledger row on one chunk of the stored event. The
/// ledger's own key is the chunk: a row can name it and no event.
fn ledger_on_chunk(lab: &Lab, stored: &Stored) {
    lab.sql(
        "INSERT INTO resolution_ledger (chunk_id, status, evidence)
         VALUES (?1, 'resolved', 'fixture')",
        &[stored.chunks[2].as_str()],
    );
}

/// Puts a span of the stored event in a chunk of another conversation. The
/// span table does not tie a span to its event's conversation.
fn span_elsewhere(lab: &Lab, stored: &Stored) {
    lab.chunk("chunk-elsewhere", OTHER_SESSION, "another session's text");
    lab.sql(
        "INSERT INTO chunk_spans (chunk_id, event_id, start_char, end_char, content_hash)
         VALUES ('chunk-elsewhere', ?1, 0, 1, 'fixture')",
        &[stored.event.event_id.as_str()],
    );
}

/// Gives the stored event a parent event in another session.
fn give_parent(lab: &Lab, stored: &Stored) {
    let parent = imported(OTHER_SESSION, KEY, "unused");
    lab.storage.insert_provenance_event(&parent).unwrap();
    let sql = "UPDATE provenance_events SET parent_event_id = ?2 WHERE event_id = ?1";
    let ids = [stored.event.event_id.as_str(), parent.event_id.as_str()];
    lab.sql(sql, &ids);
}

/// Makes the stored event's conversation a subagent session of another one.
fn make_subagent(lab: &Lab, stored: &Stored) {
    let chunk = stored.chunks[0].as_str();
    let sql = "UPDATE chunks SET is_sidechain = 1 WHERE id = ?1";
    lab.sql(sql, &[chunk]);
    let sql = "UPDATE chunk_provenance SET source_conv_id = ?2 WHERE chunk_id = ?1";
    lab.sql(sql, &[chunk, OTHER_SESSION]);
}

#[test]
fn the_default_is_a_dry_run_that_writes_nothing() {
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    let (before, changes) = (tiers(&lab), lab.changes());
    assert!(matches!(Mode::default(), Mode::DryRun));
    let report = dry(&lab);
    assert_eq!((report.examined, report.eligible), (1, 1));
    assert_eq!((report.eligible_chunks, report.lowered_events), (4, 0));
    assert!(!report.applied && !report.stopped_early);
    assert!(report.skips.is_empty() && report.holds.is_empty());
    assert_eq!(tiers(&lab), before);
    assert_eq!(changes, lab.changes(), "a dry run changed the database");
    assert!(!record_made(&lab));
}

#[test]
fn an_apply_lowers_the_event_and_its_chunk_floors_and_nothing_else() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    // A typed prompt in another session: the person's own words stay theirs.
    let typed = "Please read the demo notes, then go on.";
    let at = lab.transcript(OTHER_SESSION, typed_row(OTHER_KEY, typed));
    let own = lab.store(imported(OTHER_SESSION, OTHER_KEY, &at), typed);
    let rest = the_rest(&lab);
    let lock = locked(&lab);
    let report = apply(&lab, &lock);
    assert!(report.applied && !report.stopped_early);
    assert_eq!((report.examined, report.eligible, report.stale), (1, 1, 0));
    assert_eq!((report.lowered_events, report.lowered_chunks), (1, 4));
    assert!(report.skips.is_empty() && report.holds.is_empty());

    assert_eq!(tier_of(&lab, &stored.event), 1);
    assert_eq!(floors_of(&lab, &stored.chunks), [1, 1, 1, 1]);
    assert_eq!(tier_of(&lab, &own.event), 3);
    assert_eq!(floors_of(&lab, &own.chunks), [3]);
    // The id, channel, key and receipt, every span and every chunk's text.
    assert_eq!(the_rest(&lab), rest);

    // The record holds what each lowered row held before: the event's own row
    // first, then its chunks in id order.
    let id = &stored.event.event_id;
    let mut chunks = stored.chunks.clone();
    chunks.sort();
    let mut expected = vec![format!("{id}||3|1")];
    expected.extend(chunks.iter().map(|chunk| format!("{id}|{chunk}|3|1")));
    assert_eq!(kept(&lab), expected);
}

#[test]
fn an_event_a_backfill_made_is_lowered_the_same_way() {
    let lab = Lab::new();
    let body = awkward(OPENING);
    let at = lab.transcript(SESSION, skill_row(KEY, &body));
    let stored = lab.store(replayed(SESSION, KEY, &at, &body), &body);
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    assert_eq!(tier_of(&lab, &stored.event), 1);
    assert_eq!(floors_of(&lab, &stored.chunks), [1, 1, 1, 1]);
}

#[test]
fn a_second_apply_finds_nothing_to_do() {
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    let (before, record, changes) = (tiers(&lab), kept(&lab), lab.changes());
    let second = apply(&lab, &lock);
    assert_eq!((second.already_low, second.examined), (1, 0));
    assert_eq!((second.eligible, second.lowered_events), (0, 0));
    assert!(second.applied && !second.stopped_early);
    assert_eq!((tiers(&lab), kept(&lab)), (before, record));
    assert_eq!(changes, lab.changes(), "the second run wrote");
    assert_eq!(dry(&lab).already_low, 1);
}

#[test]
fn an_event_some_other_rule_lowered_is_not_judged() {
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    lab.sql("UPDATE provenance_events SET trust_tier = 0", &[]);
    let before = tiers(&lab);
    let lock = locked(&lab);
    let report = apply(&lab, &lock);
    assert_eq!((report.already_low, report.examined), (1, 0));
    assert_eq!(tiers(&lab), before);
    assert!(!record_made(&lab));
}

#[test]
fn only_an_event_at_the_tier_of_the_persons_own_words_is_lowered() {
    for tier in [2, 4] {
        let moved = |lab: &Lab, _: &Stored| {
            let sql = format!("UPDATE provenance_events SET trust_tier = {tier}");
            lab.sql(&sql, &[]);
        };
        assert_eq!(held_after(moved), Hold::OtherTier, "tier {tier}");
    }
}

#[test]
fn an_event_without_its_source_is_never_lowered() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    std::fs::remove_file(lab.file(SESSION)).unwrap();
    let lock = locked(&lab);
    let report = apply(&lab, &lock);
    assert_eq!(report.skipped(Skip::SourceMissing), 1);
    assert_eq!((report.eligible, report.lowered_events), (0, 0));
    assert_eq!(tier_of(&lab, &stored.event), 3);
    assert_eq!(floors_of(&lab, &stored.chunks), [3, 3, 3, 3]);
}

#[test]
fn a_source_row_that_names_another_session_is_left_as_it_is() {
    let body = awkward(OPENING);
    let named = |session: Value| {
        let lab = Lab::new();
        let mut row = skill_row(KEY, &body);
        row["sessionId"] = session;
        let at = lab.transcript(SESSION, row);
        lab.store(imported(SESSION, KEY, &at), &body);
        lab
    };
    for other in [json!(OTHER_SESSION), json!(7), json!([SESSION])] {
        assert_eq!(held_in(&named(other)), Hold::OtherSession);
    }
    for same in [json!(SESSION), Value::Null] {
        assert_eq!(dry(&named(same)).eligible, 1);
    }
}

#[test]
fn a_parent_link_in_either_direction_holds_the_event() {
    assert_eq!(held_after(give_child), Hold::IsParent);
    assert_eq!(held_after(give_parent), Hold::HasParent);
}

#[test]
fn an_event_in_a_subagent_session_is_left_as_it_is() {
    // Its tiers follow its parent's conversation: they are not ours to move.
    assert_eq!(held_after(make_subagent), Hold::InSubagent);
}

#[test]
fn a_ledger_row_on_the_event_or_on_a_chunk_of_it_holds_the_event() {
    let by_event = |lab: &Lab, stored: &Stored| {
        lab.sql(
            "INSERT INTO resolution_ledger (chunk_id, status, evidence, event_id)
             VALUES ('fixture', 'resolved', 'fixture', ?1)",
            &[stored.event.event_id.as_str()],
        );
    };
    assert_eq!(held_after(by_event), Hold::InLedger);
    assert_eq!(held_after(ledger_on_chunk), Hold::InLedger);
}

#[test]
fn an_artifact_built_on_the_event_or_on_a_chunk_of_it_holds_the_event() {
    let by_event = |lab: &Lab, stored: &Stored| {
        lab.sql(
            "INSERT INTO artifact_derivations
                (artifact_kind, artifact_id, artifact_start_char, artifact_end_char,
                 support_event_id, support_start_char, support_end_char)
             VALUES ('fixture', 'fixture', 0, 1, ?1, 0, 1)",
            &[stored.event.event_id.as_str()],
        );
    };
    assert_eq!(held_after(by_event), Hold::InDerivation);

    let by_chunk = |lab: &Lab, stored: &Stored| {
        lab.sql(
            "INSERT INTO artifact_derivations
                (artifact_kind, artifact_id, artifact_start_char, artifact_end_char,
                 support_chunk_id, support_start_char, support_end_char)
             VALUES ('fixture', 'fixture', 0, 1, ?1, 0, 1)",
            &[stored.chunks[1].as_str()],
        );
    };
    assert_eq!(held_after(by_chunk), Hold::InDerivation);

    // An artifact that took the chunk as its input keeps the floor it saw.
    let as_input = |lab: &Lab, stored: &Stored| {
        let mut input = imported("artifact-input", OTHER_KEY, "unused");
        input.channel = "mixed_chunk".into();
        input.receipt_kind = "artifact_input".into();
        let named = json!({"kind": "chunk", "id": stored.chunks[3], "content_hash": "x"});
        input.receipt_ref = Some(named.to_string());
        lab.storage.insert_provenance_event(&input).unwrap();
    };
    assert_eq!(held_after(as_input), Hold::ArtifactInput);
}

#[test]
fn a_span_in_a_chunk_of_another_conversation_holds_the_event() {
    assert_eq!(held_after(span_elsewhere), Hold::SpanElsewhere);
}

#[test]
fn a_chunk_that_is_not_the_event_alone_holds_the_event() {
    let lab = Lab::new();
    let body = format!("{OPENING}A short body.");
    let reply = "Loaded the demo skill.";
    let at = lab.transcript(SESSION, skill_row(KEY, &body));
    let skill = imported(SESSION, KEY, &at);
    let mut other = imported(SESSION, OTHER_KEY, &at);
    other.channel = "assistant_message".into();
    lab.chunk("chunk-mixed", SESSION, &format!("{body}\n\n{reply}"));
    let first = span("chunk-mixed", &skill, 0, &body);
    let second = span("chunk-mixed", &other, 0, reply);
    lab.evidence("chunk-mixed", vec![skill, other], vec![first, second]);
    assert_eq!(held_in(&lab), Hold::MixedChunk);

    let longer = |lab: &Lab, stored: &Stored| {
        let sql = "UPDATE chunks SET content = content || ' and a tail' WHERE id = ?1";
        lab.sql(sql, &[stored.chunks[0].as_str()]);
    };
    assert_eq!(held_after(longer), Hold::UnmatchedChunk);

    // A floor the event's tier cannot have given the chunk.
    let higher = |lab: &Lab, stored: &Stored| {
        let sql = "UPDATE chunks SET min_trust = 4 WHERE id = ?1";
        lab.sql(sql, &[stored.chunks[0].as_str()]);
    };
    assert_eq!(held_after(higher), Hold::OtherFloor);
}

#[test]
fn a_record_that_is_kept_is_never_written_over() {
    // Something outside this module put the tiers back and left the record.
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    lab.sql("UPDATE provenance_events SET trust_tier = 3", &[]);
    lab.sql("UPDATE chunks SET min_trust = 3", &[]);
    let (before, record) = (tiers(&lab), whole_record(&lab));
    let report = apply(&lab, &lock);
    assert_eq!(only_hold(&report), Hold::Recorded);
    assert_eq!(report.lowered_events, 0);
    assert_eq!((tiers(&lab), whole_record(&lab)), (before, record));
}

#[test]
fn an_event_that_would_lower_a_subagent_floor_is_left_as_it_is() {
    // A subagent session of SESSION with no exact link to its parent: it takes
    // the lowest tier in SESSION as its floor.
    let subagent = |lab: &Lab| {
        lab.chunk("chunk-subagent", "agent-fixture", "a subagent's text");
        let sql = "UPDATE chunks SET is_sidechain = 1 WHERE id = 'chunk-subagent'";
        lab.sql(sql, &[]);
        let sql = "UPDATE chunk_provenance SET source_conv_id = ?1
                    WHERE chunk_id = 'chunk-subagent'";
        lab.sql(sql, &[SESSION]);
    };
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    subagent(&lab);
    assert_eq!(held_in(&lab), Hold::SidechainFloor);

    // Another event of SESSION is already that low: the floor does not move.
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    subagent(&lab);
    let mut fetched = imported(SESSION, OTHER_KEY, "unused");
    fetched.channel = "tool_result:WebFetch".into();
    fetched.trust_tier = TrustTier::External;
    lab.storage.insert_provenance_event(&fetched).unwrap();
    assert_eq!(dry(&lab).eligible, 1);
}

/// Plans in a new lab with one skill body, lets `change` touch the lab, then
/// writes. Gives the report, after checking that no tier or floor moved.
fn stale_after(change: impl FnOnce(&Lab, &Stored)) -> LowerReport {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let root = lab.root.canonicalize().unwrap();
    let bounds = LowerBounds::default();
    let storage = &lab.storage;
    let made = storage.with_connection(|conn| plan(conn, &root, &bounds));
    let (mut report, planned) = made.unwrap();
    assert_eq!(planned, std::slice::from_ref(&stored.event.event_id));
    change(&lab, &stored);
    let before = tiers(&lab);
    let write = |conn: &Connection| apply_planned(conn, &root, &bounds, &planned, &mut report);
    storage.with_connection(write).unwrap();
    assert_eq!(tiers(&lab), before);
    assert!(!record_made(&lab));
    report
}

#[test]
fn an_event_that_changed_after_the_plan_is_not_lowered() {
    let stale = |report: LowerReport| (report.eligible, report.stale, report.lowered_events);

    // The transcript was edited: same row, same length, one letter.
    let body = awkward(OPENING);
    let edited = |lab: &Lab, _: &Stored| {
        lab.transcript(SESSION, skill_row(KEY, &body.replacen("xxxx", "xxXx", 1)));
    };
    assert_eq!(stale(stale_after(edited)), (1, 1, 0));

    let gone = |lab: &Lab, _: &Stored| std::fs::remove_file(lab.file(SESSION)).unwrap();
    assert_eq!(stale(stale_after(gone)), (1, 1, 0));

    let built_on = |lab: &Lab, stored: &Stored| {
        lab.sql(
            "INSERT INTO resolution_ledger (chunk_id, status, evidence)
             VALUES (?1, 'resolved', 'fixture')",
            &[stored.chunks[0].as_str()],
        );
    };
    assert_eq!(stale(stale_after(built_on)), (1, 1, 0));

    // The ledger's link by event is read once, inside the write transaction.
    let ledgered = |lab: &Lab, stored: &Stored| {
        lab.sql(
            "INSERT INTO resolution_ledger (chunk_id, status, evidence, event_id)
             VALUES ('fixture', 'resolved', 'fixture', ?1)",
            &[stored.event.event_id.as_str()],
        );
    };
    assert_eq!(stale(stale_after(ledgered)), (1, 1, 0));

    let unsourced = |lab: &Lab, _: &Stored| {
        let sql = "UPDATE provenance_events SET receipt_kind = 'source_missing'";
        lab.sql(sql, &[]);
    };
    assert_eq!(stale(stale_after(unsourced)), (1, 1, 0));

    let lowered = |lab: &Lab, _: &Stored| {
        lab.sql("UPDATE provenance_events SET trust_tier = 0", &[]);
    };
    assert_eq!(stale(stale_after(lowered)), (1, 1, 0));
}

#[test]
fn a_failed_write_leaves_every_row_as_it_was() {
    let lab = two_loads();
    let lock = locked(&lab);
    // The event judged last: one of its chunks refuses a lower floor, after
    // the first event and the last event's own row were lowered.
    let last = "SELECT chunk_id FROM chunk_spans ORDER BY event_id DESC, chunk_id LIMIT 1";
    let chunk = column::<String>(&lab, last).remove(0);
    let refusal = format!(
        "CREATE TRIGGER fixture_refusal BEFORE UPDATE OF min_trust ON chunks
           WHEN OLD.id = '{chunk}'
         BEGIN SELECT RAISE(ABORT, 'fixture refusal'); END"
    );
    let made = |conn: &rusqlite::Connection| -> Result<()> {
        conn.execute_batch(&refusal)?;
        Ok(())
    };
    lab.storage.with_connection(made).unwrap();
    let (before, rest) = (tiers(&lab), the_rest(&lab));
    let failed = run_in(&lab, &LowerBounds::default(), Mode::Apply(&lock));
    assert!(failed.is_err());
    assert_eq!((tiers(&lab), the_rest(&lab)), (before, rest));
    assert!(!record_made(&lab));
}

#[test]
fn a_bound_stops_a_run_and_the_next_run_goes_on() {
    // Two runs in a lab with two events: what each lowered, whether it stopped
    // early, and what the second found already done.
    let two_runs = |bounds: &LowerBounds| {
        let lab = two_loads();
        let lock = locked(&lab);
        let first = apply_within(&lab, &lock, bounds);
        let second = apply_within(&lab, &lock, bounds);
        let done = |report: &LowerReport| (report.lowered_events, report.stopped_early);
        (done(&first), done(&second), second.already_low)
    };
    let unbounded = LowerBounds::default;
    assert_eq!(two_runs(&unbounded()), ((2, false), (0, false), 2));

    let one_event = LowerBounds {
        max_lowered: 1,
        ..unbounded()
    };
    assert_eq!(two_runs(&one_event), ((1, true), (1, false), 1));

    // Eight spans hold both events, five the first only.
    let five_spans = LowerBounds {
        scan: SkillRowBounds {
            max_spans: 5,
            ..SkillRowBounds::default()
        },
        ..unbounded()
    };
    assert_eq!(two_runs(&five_spans), ((1, true), (1, false), 1));
}

#[test]
fn a_run_with_no_time_lowers_nothing() {
    // No time to hold the write lock: the plan stands, nothing is lowered.
    let lab = two_loads();
    let lock = locked(&lab);
    let no_lock = LowerBounds {
        lock: Duration::ZERO,
        ..LowerBounds::default()
    };
    let (before, changes) = (tiers(&lab), lab.changes());
    let report = apply_within(&lab, &lock, &no_lock);
    assert_eq!((report.eligible, report.lowered_events), (2, 0));
    assert!(report.stopped_early && !record_made(&lab));
    assert_eq!(tiers(&lab), before);
    assert_eq!(changes, lab.changes(), "a run with no time wrote");

    // No time to plan: nothing is judged.
    let no_plan = LowerBounds {
        scan: SkillRowBounds {
            budget: Duration::ZERO,
            ..SkillRowBounds::default()
        },
        ..LowerBounds::default()
    };
    let report = apply_within(&lab, &lock, &no_plan);
    assert_eq!((report.examined, report.lowered_events), (0, 0));
    assert!(report.stopped_early);
    assert_eq!(tiers(&lab), before);
}

#[test]
fn a_restore_puts_back_what_each_row_held_before() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    // One floor is already under the person's tier, and one is already under
    // the tier the lowering goes to. The first comes back to where it was; the
    // second never moves.
    let sql = "UPDATE chunks SET min_trust = 2 WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[1].as_str()]);
    let sql = "UPDATE chunks SET min_trust = 0 WHERE id = ?1";
    lab.sql(sql, &[stored.chunks[2].as_str()]);
    let (before, rest) = (tiers(&lab), the_rest(&lab));
    let lock = locked(&lab);
    let report = apply(&lab, &lock);
    assert_eq!((report.lowered_events, report.lowered_chunks), (1, 3));
    assert_eq!(floors_of(&lab, &stored.chunks), [1, 1, 0, 1]);

    let back = put_back(&lab, &lock);
    assert_eq!((back.recorded, back.restored_events), (1, 1));
    assert_eq!((back.restored_chunks, back.left_events()), (3, 0));
    assert!(!back.stopped_early);
    assert_eq!(tier_of(&lab, &stored.event), 3);
    assert_eq!(floors_of(&lab, &stored.chunks), [3, 2, 0, 3]);
    assert_eq!((tiers(&lab), the_rest(&lab)), (before, rest));
    assert!(record_made(&lab) && kept(&lab).is_empty());

    // The rows can be lowered again, and a second restore finds no record.
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    assert_eq!(put_back(&lab, &lock).restored_events, 1);
    assert_eq!(put_back(&lab, &lock), RestoreReport::default());
}

/// How many events a restore left, by reason: its record is not one this
/// module writes, a row of it changed, something is built on it.
type Left = (usize, usize, usize);
const BAD_RECORD: Left = (1, 0, 0);
const CHANGED: Left = (0, 1, 0);
const BUILT_ON: Left = (0, 0, 1);

/// Lowers one skill body in a new lab, lets `change` touch the lab, then
/// restores. Gives why the event was left, after checking that the restore
/// put nothing back: no tier, no floor, and the whole record still there.
fn left_after(change: impl FnOnce(&Lab, &Stored)) -> Left {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    change(&lab, &stored);
    let (before, record) = (tiers(&lab), whole_record(&lab));
    let back = put_back(&lab, &lock);
    assert_eq!((back.recorded, back.restored_events), (1, 0));
    assert_eq!((back.restored_chunks, back.left_events()), (0, 1));
    assert_eq!((tiers(&lab), whole_record(&lab)), (before, record));
    (back.left_bad_record, back.left_changed, back.left_built_on)
}

#[test]
fn a_restore_leaves_the_whole_event_when_a_row_of_it_changed() {
    // The event moved again after the lowering.
    let lower_still = |lab: &Lab, _: &Stored| {
        lab.sql("UPDATE provenance_events SET trust_tier = 0", &[]);
    };
    assert_eq!(left_after(lower_still), CHANGED);

    // One chunk floor moved again: the event and the other floors stay too.
    let one_floor = |lab: &Lab, stored: &Stored| {
        let sql = "UPDATE chunks SET min_trust = 0 WHERE id = ?1";
        lab.sql(sql, &[stored.chunks[2].as_str()]);
    };
    assert_eq!(left_after(one_floor), CHANGED);

    // The same ids, other text: a chunk and its span were written again.
    let other_text = |lab: &Lab, stored: &Stored| {
        let chunk = stored.chunks[1].as_str();
        let text = "Other words under the same ids.";
        let sql = "UPDATE chunks SET content = ?2 WHERE id = ?1";
        lab.sql(sql, &[chunk, text]);
        let sql = "UPDATE chunk_spans SET content_hash = ?2 WHERE chunk_id = ?1";
        lab.sql(sql, &[chunk, content_hash(text).as_str()]);
    };
    assert_eq!(left_after(other_text), CHANGED);

    // A span is at another place in its chunk.
    let other_place = |lab: &Lab, stored: &Stored| {
        let sql = "UPDATE chunk_spans SET start_char = start_char + 1, end_char = end_char + 1
                    WHERE chunk_id = ?1";
        lab.sql(sql, &[stored.chunks[0].as_str()]);
    };
    assert_eq!(left_after(other_place), CHANGED);

    // The receipt points somewhere else.
    let other_receipt = |lab: &Lab, _: &Stored| {
        let sql = "UPDATE provenance_events SET receipt_ref = receipt_ref || '0'";
        lab.sql(sql, &[]);
    };
    assert_eq!(left_after(other_receipt), CHANGED);

    // A span of the event is in a chunk of another conversation since.
    assert_eq!(left_after(span_elsewhere), CHANGED);
}

#[test]
fn a_restore_checks_a_floor_that_the_lowering_did_not_move() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let unmoved = [stored.chunks[2].as_str()];
    lab.sql("UPDATE chunks SET min_trust = 0 WHERE id = ?1", &unmoved);
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_chunks, 3);
    lab.sql("UPDATE chunks SET min_trust = 1 WHERE id = ?1", &unmoved);
    let before = tiers(&lab);
    let back = put_back(&lab, &lock);
    assert_eq!((back.restored_events, back.left_changed), (0, 1));
    assert_eq!(tiers(&lab), before);
}

#[test]
fn a_restore_leaves_an_event_with_something_built_on_it_since() {
    // Each of these holds a lowering, so each holds the way back too. A
    // relink can give the event a parent event, or make its conversation a
    // subagent session: its tier follows that parent now.
    assert_eq!(left_after(give_parent), BUILT_ON);
    assert_eq!(left_after(make_subagent), BUILT_ON);
    assert_eq!(left_after(give_child), BUILT_ON);
    assert_eq!(left_after(ledger_on_chunk), BUILT_ON);
}

#[test]
fn a_restore_leaves_an_event_whose_record_is_not_as_written() {
    // A floor in the record is not the floor the lowering saw.
    let other_floor = |lab: &Lab, stored: &Stored| {
        let sql = "UPDATE skill_row_repairs SET prior_tier = 2 WHERE chunk_id = ?1";
        lab.sql(sql, &[stored.chunks[0].as_str()]);
    };
    assert_eq!(left_after(other_floor), CHANGED);

    // A row of the record is gone.
    let row_gone = |lab: &Lab, stored: &Stored| {
        let sql = "DELETE FROM skill_row_repairs WHERE chunk_id = ?1";
        lab.sql(sql, &[stored.chunks[3].as_str()]);
    };
    assert_eq!(left_after(row_gone), CHANGED);

    // The event's own row is not a move from the person's tier.
    let other_move = |lab: &Lab, _: &Stored| {
        let sql = "UPDATE skill_row_repairs SET prior_tier = 2 WHERE chunk_id = ''";
        lab.sql(sql, &[]);
    };
    assert_eq!(left_after(other_move), BAD_RECORD);

    // The record has a row for a chunk that does not hold the event.
    let extra_row = |lab: &Lab, stored: &Stored| {
        let sql = "INSERT INTO skill_row_repairs
                       (event_id, chunk_id, prior_tier, applied_tier, state, applied_at)
                   VALUES (?1, 'chunk-elsewhere', 3, 1, '', 'fixture')";
        lab.sql(sql, &[stored.event.event_id.as_str()]);
    };
    assert_eq!(left_after(extra_row), BAD_RECORD);
}

#[test]
fn a_restore_never_puts_back_a_floor_above_the_events_tier() {
    // The table this module makes refuses such a row.
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    let raise = |conn: &rusqlite::Connection| -> Result<usize> {
        Ok(conn.execute("UPDATE skill_row_repairs SET prior_tier = 5", [])?)
    };
    assert!(lab.storage.with_connection(raise).is_err());

    // So this record is in a table that another hand made: the same columns
    // and no rule. The restore reads the row and leaves the event.
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let loose = "CREATE TABLE skill_row_repairs (
                     event_id TEXT NOT NULL, chunk_id TEXT NOT NULL,
                     prior_tier INTEGER NOT NULL, applied_tier INTEGER NOT NULL,
                     state TEXT NOT NULL, applied_at TEXT NOT NULL,
                     PRIMARY KEY (event_id, chunk_id))";
    let made = |conn: &rusqlite::Connection| -> Result<()> {
        conn.execute_batch(loose)?;
        Ok(())
    };
    lab.storage.with_connection(made).unwrap();
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 1);
    let sql = "UPDATE skill_row_repairs SET prior_tier = 5 WHERE chunk_id = ?1";
    lab.sql(sql, &[stored.chunks[0].as_str()]);
    let before = tiers(&lab);
    let back = put_back(&lab, &lock);
    assert_eq!((back.restored_events, back.left_bad_record), (0, 1));
    assert_eq!(tiers(&lab), before);
}

#[test]
fn a_bound_stops_a_restore_and_the_next_one_goes_on() {
    let lab = two_loads();
    let lock = locked(&lab);
    assert_eq!(apply(&lab, &lock).lowered_events, 2);
    let lowered = tiers(&lab);

    // No time to hold the write lock: nothing goes back.
    let no_lock = LowerBounds {
        lock: Duration::ZERO,
        ..LowerBounds::default()
    };
    let back = put_back_within(&lab, &lock, &no_lock);
    assert_eq!((back.restored_events, back.stopped_early), (0, true));
    assert!(back.format_text().contains("a bound ran out"));
    assert_eq!(tiers(&lab), lowered);

    let one_event = LowerBounds {
        max_lowered: 1,
        ..LowerBounds::default()
    };
    let first = put_back_within(&lab, &lock, &one_event);
    assert_eq!((first.restored_events, first.stopped_early), (1, true));
    let second = put_back_within(&lab, &lock, &one_event);
    assert_eq!((second.recorded, second.restored_events), (1, 1));
    assert!(!second.stopped_early && kept(&lab).is_empty());
}

#[test]
fn a_link_table_read_a_few_rows_at_a_time_gives_the_same_answer() {
    // Eight spans hold the two events. One, three and seven rows to a
    // statement: no window may lose a row or give one twice.
    for window in [1, 3, 7] {
        let small = LowerBounds {
            window,
            ..LowerBounds::default()
        };
        let lab = two_loads();
        let lock = locked(&lab);
        let report = apply_within(&lab, &lock, &small);
        let lowered = (report.lowered_events, report.lowered_chunks);
        assert_eq!(lowered, (2, 8), "window {window}");
        assert!(!report.stopped_early, "window {window}");
        let back = put_back_within(&lab, &lock, &small);
        let restored = (back.restored_events, back.restored_chunks);
        assert_eq!(restored, (2, 8), "window {window}");

        // A span of the event in another conversation is counted too.
        let lab = Lab::new();
        let stored = lab.load(&awkward(OPENING));
        span_elsewhere(&lab, &stored);
        let lock = locked(&lab);
        let report = apply_within(&lab, &lock, &small);
        assert_eq!(only_hold(&report), Hold::SpanElsewhere, "window {window}");
    }
}

#[test]
fn a_row_at_the_lowest_or_the_highest_row_id_is_read_too() {
    // A row id can be any 64-bit number. Each read by row id starts at the
    // lowest one and ends at the highest, so a row at either end is not missed.
    for edge in [i64::MIN, i64::MAX] {
        let edge = edge.to_string();

        // A ledger row that names the event, and no chunk of it.
        let ledgered = |lab: &Lab, stored: &Stored| {
            let sql = "INSERT INTO resolution_ledger (id, chunk_id, status, evidence, event_id)
                       VALUES (CAST(?2 AS INTEGER), 'fixture', 'resolved', 'fixture', ?1)";
            lab.sql(sql, &[stored.event.event_id.as_str(), edge.as_str()]);
        };
        assert_eq!(held_after(ledgered), Hold::InLedger, "row {edge}");

        // A derivation that names a chunk of the event, and not the event.
        let derived = |lab: &Lab, stored: &Stored| {
            let sql = "INSERT INTO artifact_derivations
                           (rowid, artifact_kind, artifact_id, artifact_start_char,
                            artifact_end_char, support_chunk_id, support_start_char,
                            support_end_char)
                       VALUES (CAST(?2 AS INTEGER), 'fixture', 'fixture', 0, 1, ?1, 0, 1)";
            lab.sql(sql, &[stored.chunks[1].as_str(), edge.as_str()]);
        };
        assert_eq!(held_after(derived), Hold::InDerivation, "row {edge}");

        // One span of the event, then the chunk that opens with the skill's
        // words: the event is still found whole, and lowered.
        for moved in [
            "UPDATE chunk_spans SET rowid = CAST(?2 AS INTEGER) WHERE chunk_id = ?1",
            "UPDATE chunks SET rowid = CAST(?2 AS INTEGER) WHERE id = ?1",
        ] {
            let lab = Lab::new();
            let stored = lab.load(&awkward(OPENING));
            lab.sql(moved, &[stored.chunks[0].as_str(), edge.as_str()]);
            assert_eq!(lab.run().proven_events, 1, "{moved}, row {edge}");
            let lock = locked(&lab);
            let report = apply(&lab, &lock);
            let lowered = (report.lowered_events, report.lowered_chunks);
            assert_eq!(lowered, (1, 4), "{moved}, row {edge}");
        }
    }
}

#[test]
fn a_restore_with_no_record_writes_nothing() {
    let lab = Lab::new();
    lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    let (before, changes) = (tiers(&lab), lab.changes());
    let back = put_back(&lab, &lock);
    assert_eq!(back, RestoreReport::default());
    assert_eq!(tiers(&lab), before);
    assert_eq!(changes, lab.changes(), "a restore with no record wrote");
    assert!(!record_made(&lab));
}

#[test]
fn the_reports_hold_counts_only() {
    let lab = Lab::new();
    let stored = lab.load(&awkward(OPENING));
    let lock = locked(&lab);
    let planned = dry(&lab).format_text();
    assert!(planned.starts_with("skill rows lowering (dry run; nothing was written)\n"));
    assert!(planned.contains("events fit to lower: 1\n"));
    let applied = apply(&lab, &lock).format_text();
    assert!(applied.starts_with("skill rows lowering (applied)\n"));
    assert!(applied.contains("events lowered: 1\n"));
    assert!(applied.contains("chunk floors lowered: 4\n"));
    let restored = put_back(&lab, &lock).format_text();
    assert!(restored.contains("events restored: 1\n"));

    // Nothing that names a file, a session, a row or its text.
    let root = lab.root.display().to_string();
    let private = [
        root.as_str(),
        SESSION,
        KEY,
        "/skills/demo",
        stored.event.event_id.as_str(),
        stored.chunks[0].as_str(),
    ];
    for text in [planned, applied, restored] {
        for word in private {
            assert!(!text.contains(word), "a report holds {word}");
        }
    }
}
