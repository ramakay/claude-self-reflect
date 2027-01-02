"""Guard default discovery and execute the opt-in library regressions by exact name."""

import json
import subprocess
import sys

CARGO = ["--manifest-path", "csr-engine/Cargo.toml", "--locked"]
CORE = {
    "mirror::tests::recovery_tests::mirror_recovery_preserves_the_only_copy_and_reconciles_returning_sources",
    "mcp::tools::tests::mixed_tests::project_scope_boosts_aliases_globally_and_excludes_foreign_hits_locally",
    "hooks::prompt_submit::tests::mixed_tests::hybrid_prompt_search_surfaces_a_keyword_hit_below_the_cosine_floor",
    "import::watcher::tests::wake_on_retry_without_new_notify_event",
    "storage::migrations::tests::witness_tests::worktree_backfill_is_idempotent",
}

# Explicit names make a removed, renamed or ignored case fail the job.
PHRASE = {
    "a_conversation_already_on_the_page_is_shown_once",
    "a_copy_no_other_lane_can_read_is_found",
    "a_failed_read_is_no_hit_and_other_modes_never_read",
    "a_pasted_path_the_identifier_lane_also_holds_is_shown_once",
    "a_phrase_is_split_where_the_index_splits",
    "a_pick_takes_one_slot_and_the_rows_it_beat_leave",
    "a_resolved_or_live_copy_gives_way_to_the_next_one",
    "a_row_the_filters_take_is_never_lifted",
    "a_scoped_search_lifts_only_its_own_projects_copy",
    "an_exact_copy_leads_the_page_it_was_missing_from",
    "nothing_changes_when_no_row_or_too_many_conversations_hold_the_phrase",
    "only_a_phrase_that_few_conversations_hold_counts",
    "paging_neither_repeats_nor_drops_a_row",
    "promotion_keeps_one_row_per_session_and_the_order_of_the_rest",
    "the_lane_and_the_inline_read_find_the_same_rows",
    "the_switch_gemma_and_the_legacy_policy_turn_it_off",
}
EXTENDED = {"mcp::tools::exact_phrase::tests::" + name for name in PHRASE} | {
    "bridge::integrity::tests::missing_backup_keeps_corrupt_family_quarantined_and_leaves_blocker_marker",
    "bridge::store::tests::archive_import_preserves_timestamps_explicit_ttls_and_bodies_without_fanout",
    "uninstall::explicit_purge_waits_for_bridge_clients_before_unlinking_data",
    "storage::integrity::fts_totals::tests::interrupted_totals_repair_is_atomic",
    "storage::migrations::tests::mixed_tests::failed_legacy_fts_upgrade_rolls_back_to_the_searchable_old_index",
    "storage::migrations::tests::mixed_tests::interrupted_post_vacuum_rebuild_is_repaired_before_reopen_returns",
    "mcp::tool_guards::tests::an_error_envelope_is_scrubbed_before_the_cut",
    "mcp::tool_guards::tests::a_long_error_message_is_scrubbed_and_bounded",
    "mcp::tool_guards::tests::cap_keeps_small_text_and_bounds_large_text_with_a_notice",
}


def check_default():
    cmd = ["cargo", "nextest", "list", *CARGO, "--cargo-profile", "gate", "--message-format", "json"]
    inventory = json.loads(subprocess.check_output(cmd))
    count = inventory["test-count"]
    print(f"Engine tests including ignored cases: {count}", flush=True)
    if not 0 < count < 1000:
        sys.exit(f"Expected 1 to 999 tests on this platform, found {count}")
    cases = inventory["rust-suites"]["csr-engine"]["testcases"]
    missing = CORE - {name for name, case in cases.items() if not case["ignored"]}
    leaked = EXTENDED.intersection(cases)
    if missing or leaked:
        sys.exit(f"Missing or ignored core cases {sorted(missing)}, extended cases in default {sorted(leaked)}")


def run_extended():
    cmd = ["cargo", "test", *CARGO, "--profile", "gate", "--lib",
           "--features", "extended-regression", "--", "--exact", *sorted(EXTENDED)]
    # The harness exits successfully for an unmatched filter. Require every
    # selected test to have run, even when only a single name has changed.
    run = subprocess.run(cmd, stdout=subprocess.PIPE, text=True, check=False)
    print(run.stdout, end="")
    run.check_returncode()
    if f"test result: ok. {len(EXTENDED)} passed; 0 failed; 0 ignored;" not in run.stdout:
        sys.exit(f"Expected all {len(EXTENDED)} extended tests to pass")


if __name__ == "__main__":
    if sys.argv[1:] == ["default"]:
        check_default()
    elif sys.argv[1:] == ["extended"]:
        run_extended()
    else:
        sys.exit("Choose default or extended")
