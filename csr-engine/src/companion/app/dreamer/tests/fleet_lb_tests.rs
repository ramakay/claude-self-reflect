use super::*;
use crate::companion::pages;
use crate::extraction::provenance;

const FIXTURE_A_SNAPSHOT: &str = "\
Lead: claude e8804001-d74f-4f6f-b26c-076834a921a4
Lanes (live 2/4):
- astra (codex, model=gpt-5.4): 1/2 live [gates: codex, studio_disk]
- claude (claude, model=sonnet): 0/1 live [gates: claude, studio_disk]
- neon (agy, model=gemini-4-neon-high): 0/1 live [gates: gemini, studio_disk]
- orch (agy, model=gemini-pro-orchestrator-neon): 1/1 live FULL [gates: gemini, studio_disk]
Gates:
- claude: 62.0% left, 45s old (floor 15%) [OK]
- codex: 40% left (60% used), 30s old [OK]
- gemini: 99.0% left, 12s old (floor 15%) [OK]
- studio_disk: 180 GB free (floor 30 GB) [OK]
Runs:
- LIVE astra label=r11 id=0bb10434 (codex/gpt-5.4) state=running age=18m wt=.testbed/feat/bridge-r11 files=[csr-engine/src/bridge/launch.rs, csr-engine/src/bridge/recipe.rs] last_note=\"Wiring recipe checks\" (4m ago)
- LIVE orch label=r11t id=9a06e583 (agy/gemini-pro-orchestrator-neon) state=running age=11m wt=.testbed/feat/pane-render files=[csr-engine/src/companion/render/instrument.rs] last_note=\"Fixing stopped card tests\" (3m ago)";

#[test]
fn no_bridge_path_is_byte_identical_across_all_prompts() {
    let seen = vec!["What if A? — Title A".to_string()];
    let known = vec!["What if B? — Title B".to_string()];
    let asked = vec!["keep it simple".to_string()];
    let threads = vec![("k1".to_string(), "thread text".to_string())];

    assert_eq!(
        dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, None),
        dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, Some("   \n")),
        dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        neon_dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, None),
        neon_dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        what_if_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", None),
        what_if_prompt(BRIEF, &seen, &known, &asked, "")
    );
    assert_eq!(with_fleet_orders(YSK_PROMPT, ""), YSK_PROMPT);
    assert_eq!(with_fleet_orders(YSK_PROMPT, "  \t\n "), YSK_PROMPT);
}

#[test]
fn both_producers_carry_fleet_snapshot_and_load_balancing_orders() {
    let claude_p = dream_prompt_with_fleet(BRIEF, &[], &[], &[], "", &[], Some(FIXTURE_A_SNAPSHOT));
    let neon_p =
        neon_dream_prompt_with_fleet(BRIEF, &[], &[], &[], "", &[], Some(FIXTURE_A_SNAPSHOT));
    let what_if_p = what_if_prompt_with_fleet(BRIEF, &[], &[], &[], "", Some(FIXTURE_A_SNAPSHOT));
    let ysk_p = with_fleet_orders(
        &with_csr_facts(YSK_PROMPT, &ysk_facts(YSK_BRIEF)),
        FIXTURE_A_SNAPSHOT,
    );

    for (label, prompt) in [
        ("claude_dream", &claude_p),
        ("neon_dream", &neon_p),
        ("what_if", &what_if_p),
        ("ysk", &ysk_p),
    ] {
        for required in [
            "## Bridge fleet (read-only live state)",
            "## Load-balancing order for the lead",
            "Assign:",
            "When:",
            "Watch:",
            "Step in if:",
            "Command:",
            "Never assign a lane marked `[BLOCKED]`",
            "Never run two implementers on overlapping files",
            "csr-engine/src/bridge/launch.rs",
            "gemini: 99.0% left",
        ] {
            assert!(prompt.contains(required), "{label} missing {required}");
        }
    }

    // Claude combined prompt keeps fleet instructions before the trailing JSON observation section.
    assert!(
        claude_p.find("## Bridge fleet").unwrap()
            < claude_p
                .find("## Two optional session observations")
                .unwrap()
    );
    // YSK prompt places the fleet section before `## Conclusion` and is idempotent.
    assert!(ysk_p.find("## Bridge fleet").unwrap() < ysk_p.find("## Conclusion").unwrap());
    assert_eq!(with_fleet_orders(&ysk_p, FIXTURE_A_SNAPSHOT), ysk_p);
}

#[tokio::test]
async fn ysk_propose_and_explain_forks_receive_fleet_only_when_bridge_snapshot_present() {
    let r = rig(world(Some(true)));
    r.out.set_brief(""); // No CSR facts, only fleet snapshot.
    r.out.set_fleet(Some(FIXTURE_A_SNAPSHOT));
    let ysk = "cc-plugin-you-should-know";
    let reply = json!({ "isAnswered": true, "text": "learn: Nine panes run old builds." });

    let propose = forked(&r, fork_event(ysk, YSK_PROMPT), json!({ "value": reply })).await;
    let sent = propose
        .next
        .expect("fleet snapshot rewrites propose prompt even without CSR facts");
    let prompt = sent["prompt"].as_str().unwrap();
    assert!(prompt.contains("## Bridge fleet (read-only live state)"));
    assert!(prompt.contains("Assign:"));
    assert!(prompt.find("## Bridge fleet").unwrap() < prompt.find("## Conclusion").unwrap());

    let explain = forked(
        &r,
        fork_event(ysk, "Explain this heads-up note."),
        json!({ "value": { "isAnswered": true, "text": "Details." } }),
    )
    .await;
    let sent_explain = explain
        .next
        .expect("fleet snapshot also reaches explain fork");
    assert!(sent_explain["prompt"]
        .as_str()
        .unwrap()
        .contains("## Bridge fleet (read-only live state)"));

    // CSR_NO_YSK_BRIEF disables fleet injection as well.
    r.out
        .no_ysk_brief
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let skipped = forked(&r, fork_event(ysk, YSK_PROMPT), json!({ "value": reply })).await;
    assert!(skipped.next.is_none());
}

#[test]
fn assignment_block_survives_parse_pane_detail_band_and_pane_injection_verbatim() {
    let reply = "\
dream: What if bridge recipe ran the Studio full-suite check and stamped the tip, so install-csr-engine blocks unverified binaries automatically?
explain:
**Gate installs on a Studio test stamp**
* Twice today the lead sed-patched a shell script to run the full Studio suite before installing.
* Earlier installs shipped with three red tests because partial runs slipped past manual checks.
* Adding a verify-csr-engine recipe that writes a commit-and-sha256 stamp lets install refuse untested builds.
* First step: add the verify recipe and stamp check. Cost: $0, ~20 min.
Assign: neon — free capacity (0/1 live), Gemini 99% left, and clean fit for recipe/CLI work.
When: after r11 lands (astra is currently editing csr-engine/src/bridge/recipe.rs and launch.rs).
Watch: `csr-engine companion bridge watch <run> --until note` — expect Studio full-suite green note within ~20 min.
Step in if: no note for 40 minutes, state `stalled-background` or `denied`, gemini gate drops under 15%, or edits touch files outside `bridge/`.
Command: `csr-engine companion bridge run neon --brief .plans/bridge-card/verify-stamp.md --new-worktree feat/verify-stamp --from <sha>`";

    let parsed = parse_dream(reply).expect("dream parses cleanly");
    for line in [
        "Assign: neon",
        "When: after r11 lands",
        "Watch: `csr-engine companion bridge watch <run> --until note`",
        "Step in if: no note for 40 minutes",
        "Command: `csr-engine companion bridge run neon --brief .plans/bridge-card/verify-stamp.md --new-worktree feat/verify-stamp --from <sha>`",
    ] {
        assert!(parsed.text.contains(line), "parsed dream dropped: {line}");
    }

    // Band forward carries every line verbatim.
    let band_fill = ask_claude(&parsed.line, &parsed.title, &parsed.text);
    for needle in [
        "Assign: neon",
        "When: after r11 lands",
        "Watch: `csr-engine companion bridge watch <run> --until note`",
        "Step in if: no note for 40 minutes",
        "Command: `csr-engine companion bridge run neon",
    ] {
        assert!(band_fill.contains(needle), "band handoff dropped: {needle}");
    }
    assert_eq!(words_beside(&band_fill), "");
    assert_eq!(
        provenance::strip_csr_forwards(&band_fill).as_deref(),
        Some("")
    );

    // Pane page_main keeps all assignment lines in `detail` (behind tap opens) and verbatim in `send`.
    let data = json!({
        "repo": "/repo",
        "dreams": [{
            "kind": "dream",
            "id": "dream:stamp:1",
            "at": 2000.0,
            "session": "s1",
            "line": parsed.line,
            "title": parsed.title,
            "text": parsed.text,
            "answer": null
        }],
        "chapter": { "at": 1000.0, "of": 5 }
    });
    let page = pages::page_main(&data, &json!({"id": "s1"}), 2010.0, &json!({}), None);
    let dream_item = page["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|sec| sec["items"].as_array().into_iter().flatten())
        .find(|item| item["dream"] == "dream:stamp:1")
        .expect("starred dream item");

    let detail_joined = dream_item["detail"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let send = dream_item["send"].as_str().unwrap();

    for needle in [
        "Assign: neon",
        "When: after r11 lands",
        "Watch: `csr-engine companion bridge watch <run> --until note`",
        "Step in if: no note for 40 minutes",
        "Command: `csr-engine companion bridge run neon --brief .plans/bridge-card/verify-stamp.md --new-worktree feat/verify-stamp --from <sha>`",
    ] {
        assert!(detail_joined.contains(needle), "pane detail dropped: {needle}\n{detail_joined}");
        assert!(send.contains(needle), "pane send dropped: {needle}\n{send}");
    }

    // Provenance and dreamer forward-strippers recognize the extended v2 pane send cleanly.
    assert!(send.ends_with('”'), "pane send must stay closed: {send}");
    let with_reply = format!("{send} Go ahead after r11.");
    assert_eq!(
        provenance::strip_csr_forwards(&with_reply).as_deref(),
        Some("Go ahead after r11.")
    );
    assert_eq!(words_beside(&with_reply), "Go ahead after r11.");
}

#[tokio::test]
async fn dreamer_look_passes_fleet_snapshot_into_host_fork_and_omits_when_bridge_off() {
    let off = rig(replies(&[dream_reply()]));
    off.go(12).await;
    assert_eq!(off.forks().len(), 1);
    assert!(!off.forks()[0].contains("## Bridge fleet"));

    let on = rig(replies(&[dream_reply()]));
    on.out.set_fleet(Some(FIXTURE_A_SNAPSHOT));
    on.go(12).await;
    assert_eq!(on.forks().len(), 1);
    assert!(on.forks()[0].contains("## Bridge fleet (read-only live state)"));
    assert!(on.forks()[0].contains("## Load-balancing order for the lead"));
    assert!(on.forks()[0].contains("csr-engine/src/bridge/launch.rs"));
}

#[tokio::test]
async fn ysk_cache_checks_bridge_opt_in_before_serving_cached_snapshot() {
    let r = rig(world(Some(true)));
    r.out.set_brief("");
    r.out.set_fleet(Some(FIXTURE_A_SNAPSHOT));
    let ysk = "cc-plugin-you-should-know";
    let reply = json!({ "isAnswered": true, "text": "learn: Nine panes run old builds." });

    // First fork warms the per-session fleet cache while bridge is opted in.
    let first = forked(&r, fork_event(ysk, YSK_PROMPT), json!({ "value": reply })).await;
    let first_prompt = first.next.expect("first fork gets fleet snapshot")["prompt"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(first_prompt.contains("## Bridge fleet (read-only live state)"));

    // Turn the bridge off and fire another fork in the SAME session only 10 seconds later
    // (well inside the 30-second YSK_FLEET_MS cache TTL).
    r.out.set_bridge_on(false);
    r.fx.clock.set(r.cx().clock.now() + 10_000.0);
    let second = forked(&r, fork_event(ysk, YSK_PROMPT), json!({ "value": reply })).await;
    assert!(
        second.next.is_none(),
        "cached fleet snapshot must NOT be served after bridge is turned off"
    );
}

#[test]
fn instrument_strip_ask_agent_preserves_2000_char_v2_command_block() {
    use crate::companion::render::instrument::{acts, Composition};

    let padding =
        "Details about the live bridge room, overlapping files, and verification receipts. "
            .repeat(10);
    assert!(padding.len() > 800);
    let command_line = "Command: `csr-engine companion bridge run neon --brief .plans/bridge-card/lb1.md --new-worktree feat/lb1 --from 1d137ab1`";
    let body = format!(
        "{padding}\nAssign: neon — idle worker lane (0/1 live), gemini 99% left.\nWhen: after r11 lands.\nWatch: `csr-engine companion bridge watch <run> --until note`\nStep in if: no note for 40 minutes or denied.\n{command_line}"
    );
    assert!(body.find("Command:").unwrap() > 800);

    let data = json!({
        "repo": "/repo",
        "dreams": [{
            "kind": "dream",
            "id": "dream:strip:1",
            "at": 2000.0,
            "session": "s1",
            "line": "What if every instrument strip click kept the full load-balancing command?",
            "title": "Keep full strip command",
            "text": body,
            "answer": null
        }],
        "chapter": { "at": 1000.0, "of": 5 }
    });
    let comp = Composition::build(&data, &json!({"id": "s1"}), 2010.0);
    let rows = acts(&comp, 80);
    let send = rows
        .values()
        .find_map(|v| v["send"].as_str())
        .expect("instrument strip dream send");

    assert!(
        send.contains(command_line),
        "instrument strip send truncated Command: after 700 chars:\n{send}"
    );
    assert!(send.ends_with('”'), "strip send must stay closed: {send}");
    let with_reply = format!("{send} Ship it.");
    assert_eq!(
        provenance::strip_csr_forwards(&with_reply).as_deref(),
        Some("Ship it.")
    );
    assert_eq!(words_beside(&with_reply), "Ship it.");
}
