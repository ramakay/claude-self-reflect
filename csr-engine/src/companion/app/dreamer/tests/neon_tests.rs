use super::*;
use crate::companion::{
    neon::{Seat, READER_BUSY},
    paths::Paths,
    private,
};
use fs2::FileExt;
use std::{fs, io::Write};
use tokio::time::Instant;

struct Trial {
    r: Rig,
    seat: Seat,
    canary: String,
}

impl Trial {
    fn new(enabled: bool) -> Self {
        let r = rig(replies(&[dream_reply()]));
        let paths = Paths::new(r.fx.dir.path().to_path_buf());
        fs::create_dir_all(paths.projects.join("repo")).unwrap();
        fs::create_dir_all(&paths.keep).unwrap();
        if enabled {
            fs::write(paths.keep.join("reader"), "neon").unwrap();
        }
        let binary = paths.home.join("stand-in");
        crate::exec_script::write_executable(
            &binary,
            include_str!("../../../../../tests/fixtures/companion/neon-agy.sh"),
        );
        let seat = Seat {
            paths: paths.clone(),
            binary,
        };
        *r.out.reader.lock().unwrap() = Seat::selected(paths).map(|_| seat.clone());
        let canary = format!("ghp_{}", "a".repeat(36));
        let trial = Self { r, seat, canary };
        trial.append(json!({"type":"user","message":{"content":"Before the boundary"}}));
        trial.append(json!({"type":"system","subtype":"compact_boundary"}));
        trial.append(
            json!({"type":"user","isCompactSummary":true,"message":{"content":"Kept summary"}}),
        );
        trial.append(
            json!({"type":"user","message":{"content":format!("Initial request {}",trial.canary)}}),
        );
        trial.append(json!({"type":"assistant","message":{"content":[
            {"type":"thinking","thinking":"PRIVATE THOUGHT"},{"type":"image","source":{"data":"IMAGE DATA"}},
            {"type":"text","text":"[[CSR:BRIDGE]] bridge body"},{"type":"tool_use","id":"x","name":"csr_bridge_pull","input":{}},
            {"type":"tool_use","id":"y","name":"Read","input":{"file_path":"demo.txt"}}
        ]}}));
        trial.append(json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"x","content":"CSR PAYLOAD"},
            {"type":"tool_result","tool_use_id":"y","content":format!("Tool receipt {}",trial.canary)}
        ]}}));
        trial.meter(0.41, 0.);
        trial
    }

    fn append(&self, row: Value) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(
                self.seat
                    .paths
                    .projects
                    .join("repo")
                    .join(format!("{SID}.jsonl")),
            )
            .unwrap();
        writeln!(file, "{row}").unwrap();
    }

    fn meter(&self, left: f64, age: f64) {
        let now = self.r.cx().clock.now() / 1000.;
        fs::write(self.seat.paths.keep.join("agy-usage.json"),json!({"at":now-age,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":left}]}]}).to_string()).unwrap();
    }

    fn output(&self, name: &str) -> String {
        fs::read_to_string(self.seat.paths.keep.join("neon").join(name)).unwrap_or_default()
    }

    fn hold_reader(&self) -> fs::File {
        let keep = &self.seat.paths.keep;
        let reader = private::open_private(&keep.join("neon/reader.lock"), true, keep).unwrap();
        reader.try_lock_exclusive().unwrap();
        reader
    }

    async fn look(&self) {
        let cx = self.r.cx();
        let outside: Arc<dyn outside::Outside> = self.r.out.clone();
        install(&cx, &outside);
        look::dream(&cx, 100., 6., None, look::Trigger::Main)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn approved_host_takes_over_from_neon_through_the_normal_look() {
    let t = Trial::new(true);
    let r = &t.r;
    let paths = &t.seat.paths;
    r.put(SID, "pace", json!({"session":SID,"claude":500_000}));
    let now = r.cx().clock.now() / 1000.;
    *r.out.folders.lock().unwrap() = Some(paths.clone());
    r.out
        .auto_reader
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fs::create_dir_all(paths.keep.join("neon")).unwrap();
    fs::write(paths.keep.join("neon/failover-consent.json"), r#"["host"]"#).unwrap();
    fs::write(
        paths.keep.join("bridge.json"),
        r#"{"on":true,"vendors":["claude"]}"#,
    )
    .unwrap();
    crate::companion::forecast::record(
        &paths.keep,
        now,
        &json!({
            "seven_day":{"used_percentage":10.,"resets_at":now + 3600.}
        }),
    );
    t.meter(0.139, 0.);
    t.look().await;
    assert_eq!(r.forks().len(), 1);
    assert!(!t.output("calls").contains("start"));
    let state = fs::read_to_string(paths.keep.join("neon/routing.json")).unwrap();
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["events"][0]["from"], "neon");
    assert_eq!(state["events"][0]["to"], "host");
}

#[tokio::test]
async fn host_selection_starts_zero_agy_children() {
    let t = Trial::new(false);
    t.r.go(12).await;
    assert!(t.r.band_has(NOTES_READ).await);
    assert_eq!(t.r.forks().len(), 1);
    assert_eq!(t.output("calls").lines().count(), 0);
}

#[tokio::test]
async fn budget_blocks_the_dream_fork_but_neon_still_reads() {
    let t = Trial::new(true);
    fs::write(t.seat.paths.keep.join("dream-writer"), "claude").unwrap();
    t.look().await;
    assert!(t.r.forks().is_empty());
    assert_eq!(t.output("calls").lines().count(), 1);
    let input = t.output("stdin");
    for wanted in [
        "Initial request",
        "Kept summary",
        "Tool receipt",
        "demo.txt",
    ] {
        assert!(input.contains(wanted), "{wanted}");
    }
    for absent in [
        t.canary.as_str(),
        "Before the boundary",
        "PRIVATE THOUGHT",
        "IMAGE DATA",
        "CSR PAYLOAD",
        "bridge body",
        "dream:",
        "## How to dream",
    ] {
        assert!(!input.contains(absent), "{absent}");
    }
    let args = t.output("argv");
    assert!(!args.contains("Initial request") && !args.contains("One session reading"));
    assert_eq!(t.output("child-env").trim(), "1 1");
    let record = t.r.looks().pop().unwrap();
    assert_eq!(record["reader"], "neon");
    assert_eq!(record["dreamer_outcome"], "budget");
    assert_eq!(record["model"], crate::companion::neon::MODEL);
    assert_eq!(record["same_page"]["line"], "You asked for a test.");
    assert_eq!(record["confusing_claude"][0]["line"], "A missed request");
    assert_eq!(record["tokens"], 19);
    assert_eq!(record["duration_seconds"], 2.75);
    let cards = crate::companion::same_page::card(
        &json!({"dream_records":[record]}),
        &json!({"id":SID}),
        vec![],
    );
    assert!(cards[0]["line"]
        .as_str()
        .unwrap()
        .contains("You asked for a test."));
    assert_eq!(pace::pace_of(&t.r.cx()).dreamer, 0.);
}

#[tokio::test]
async fn neon_writes_by_default_without_spending_the_host_share() {
    let t = Trial::new(true);
    t.r.put(SID, "pace", json!({"session":SID,"claude":500_000}));
    let dir = t.seat.paths.keep.join("neon");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("offer-dream"), "").unwrap();
    t.look().await;
    let input = t.output("stdin");
    assert!(input.contains("## Part 1 — Session reading"));
    assert!(input.contains("## Part 2 — What-if dream"));
    assert!(input.contains("dream_receipt:"));
    assert!(!input.contains("The bar is very high"));
    assert!(!input.contains("never cite this session"));
    assert!(input.contains("same_page:"));
    assert_eq!(t.output("calls").lines().count(), 1);
    assert!(t.r.forks().is_empty());
    let record = t.r.dreams().pop().unwrap();
    assert_eq!(record["dreamer"], "neon");
    assert_eq!(record["line"], t.r.row(SID, "view")["note"]["line"]);
    assert_eq!(pace::pace_of(&t.r.cx()).dreamer, 0.);
}

#[tokio::test]
async fn neon_reads_and_the_host_fork_alone_can_offer_a_dream() {
    let t = Trial::new(true);
    fs::write(t.seat.paths.keep.join("dream-writer"), "claude").unwrap();
    t.r.put(SID, "pace", json!({"session":SID, "claude":500_000}));
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 1);
    assert!(!t.output("stdin").contains("dream:"));
    let forks = t.r.forks();
    assert_eq!(forks.len(), 1);
    assert!(forks[0].contains("## How to dream"));
    for section in [
        "same_page:",
        "confusing_claude:",
        "should_be:",
        "threads_done:",
    ] {
        assert!(!forks[0].contains(section));
    }
    let record = t.r.dreams().pop().unwrap();
    assert_eq!(record["reader"], "neon");
    assert_eq!(record["dreamer"], "claude");
    assert_eq!(record["tokens"], 19);
    assert_eq!(record["dreamer_tokens"], num(LOOK));
    assert_eq!(record["same_page"]["line"], "You asked for a test.");
    assert_eq!(record["line"], DREAM_LINE);
    assert_eq!(t.r.row(SID, "view")["note"]["line"], DREAM_LINE);
    let pace = pace::pace_of(&t.r.cx());
    assert_eq!(pace.dreamer, LOOK);
    assert_eq!(pace.looks, 1.);
}

#[tokio::test]
async fn denied_looks_record_the_reason_and_start_neither_reader() {
    for (left, age, reason) in [
        (0.2, 0., "Gemini ≥80% used"),
        (0.41, 601., "stale meter"),
        (0.41, 0., "rate limit"),
    ] {
        let t = Trial::new(true);
        t.meter(left, age);
        if reason == "rate limit" {
            let path = t.seat.paths.kept_file("neon/sessions", SID).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                json!({"started":t.r.cx().clock.now()/1000.-179.,"thread":null}).to_string(),
            )
            .unwrap();
        }
        t.look().await;
        assert!(t.r.forks().is_empty());
        assert!(t.output("calls").is_empty());
        assert_eq!(
            t.r.looks().pop().unwrap()["outcome"],
            format!("neon-denied:{reason}")
        );
    }
}

#[tokio::test]
async fn busy_reader_retries_once_when_the_lock_is_released() {
    let t = Trial::new(true);
    let reader = t.hold_reader();
    let release = async {
        assert_eq!(t.r.of_kind("looking").len(), 1);
        assert!(t.r.looks().is_empty());
        assert!(t.output("calls").is_empty());
        drop(reader);
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(biased; t.look(), release)
    })
    .await
    .unwrap();

    assert!(t.r.forks().is_empty());
    assert_eq!(t.output("calls").lines().count(), 1);
    let records = t.r.looks();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record["reader_retry"], "attempted");
    assert_eq!(record["outcome"], "none");
    assert_eq!(record["same_page"]["line"], "You asked for a test.");
    let paths = &t.seat.paths;
    crate::companion::dreams::keep(paths, record).unwrap();
    let receipt = paths.kept_file("neon/looks", SID).unwrap();
    let receipt = crate::companion::paths::read_json(&receipt);
    assert_eq!(receipt["reader_retry"], "attempted");
    assert_eq!(receipt["outcome"], "none");
}

#[tokio::test(start_paused = true)]
async fn busy_reader_records_expiry_after_sixty_seconds() {
    let t = Trial::new(true);
    let _reader = t.hold_reader();
    let start = Instant::now();
    t.look().await;

    assert!((Duration::from_secs(60)..Duration::from_secs(61)).contains(&start.elapsed()));
    assert!(t.output("calls").is_empty());
    assert!(t.r.forks().is_empty());
    assert_eq!(t.r.looks().len(), 1);
    let record = t.r.looks().pop().unwrap();
    assert_eq!(record["reader_retry"], "expired");
    assert_eq!(record["outcome"], READER_BUSY);
}

#[tokio::test]
async fn neon_reply_without_duration_reaches_the_look_record() {
    let t = Trial::new(true);
    let dir = t.seat.paths.keep.join("neon");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("omit-duration"), "").unwrap();
    t.look().await;

    let record = t.r.looks().pop().unwrap();
    assert_eq!(record["reader"], "neon");
    assert_eq!(record["outcome"], "none");
    assert_eq!(record["tokens"], 19);
    assert!(record["duration_seconds"].is_null());
}

#[tokio::test]
async fn warm_resume_sends_delta_and_cold_rotation_seeds_chapter() {
    let t = Trial::new(true);
    let now = t.r.cx().clock.now() / 1000.;
    t.seat.read(SID, "Look", now).await.unwrap();
    assert!(t.output("argv").contains("--print-timeout\n120s"));
    t.append(json!({"type":"user","message":{"content":"Follow-up request"}}));
    let reply = t.seat.read(SID, "Look", now + 180.).await.unwrap();
    assert_eq!(reply["usage"]["cache_read_input_tokens"], 20);
    assert!(t.output("argv").contains("--resume\ntrial-thread"));
    assert!(t.output("argv").contains("--print-timeout\n60s"));
    assert!(t.output("stdin").contains("Follow-up request"));
    assert!(!t.output("stdin").contains("Initial request"));
    t.seat.read(SID, "Look", now + 480.).await.unwrap();
    assert!(!t.output("argv").contains("--resume"));
    assert!(t.output("stdin").contains("Initial request"));
    assert!(t.output("stdin").contains("Follow-up request"));
}

#[tokio::test]
async fn truncating_child_sees_full_prompt_and_input_fits_wire_budget() {
    let t = Trial::new(true);
    fs::create_dir_all(t.seat.paths.keep.join("neon")).unwrap();
    fs::write(t.seat.paths.keep.join("neon/truncate"), "").unwrap();
    let row = format!("{} Newest words", "文\t\"\\".repeat(30_000));
    t.append(json!({"type":"assistant","message":{"content":row}}));
    let prompt = "Read the newest turn and give the receipt. END OF QUESTION";
    t.seat
        .read(SID, prompt, t.r.cx().clock.now() / 1000.)
        .await
        .unwrap();
    let input = t.output("stdin");
    assert!(input.len() <= 150_000 && input.len() > 100_000);
    assert!(input.contains("Newest words"));
    let received = fs::read(t.seat.paths.keep.join("neon/received")).unwrap();
    let received = String::from_utf8_lossy(&received);
    assert!(received.contains(prompt));
    assert!(received.contains("Answer from the transcript below only. Do not call tools."));
}

#[tokio::test]
async fn denied_tool_finishes_the_look_and_completed_tool_kills_the_child() {
    for state in ["ERROR", "DONE"] {
        let t = Trial::new(true);
        let dir = t.seat.paths.keep.join("neon");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tool-state"), state).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), t.look())
            .await
            .unwrap();
        let record = t.r.looks().pop().unwrap();
        assert!(t.r.forks().is_empty());
        if state == "DONE" {
            assert_eq!(record["outcome"], "neon-error:tool ran");
        } else {
            assert!(record["same_page"].is_object());
        }
    }
}

#[tokio::test]
async fn asked_news_gate_respects_cooldown_quiet_and_host_unchanged() {
    let t = Trial::new(true);
    let t0 = t.r.cx().clock.now();
    t.r.put(SID, "asked", json!(["first ask"]));

    // Look 1 runs as the chapter's first look and records briefAsked + lastNeonLookAt.
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 1);

    // 20 minutes later with NO new prompt and NO new `* ` brief facts: still `quiet`.
    t.r.fx.clock.set(t0 + 20. * 60_000.);
    t.meter(0.41, 0.);
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 1);
    assert_eq!(t.r.looks().pop().unwrap()["outcome"], "quiet");

    // New prompt arrives only 10 minutes after Look 1 (< 15 min cooldown): still `quiet`.
    t.r.fx.clock.set(t0 + 10. * 60_000.);
    t.meter(0.41, 0.);
    t.r.put(SID, "asked", json!(["first ask", "second ask"]));
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 1);
    assert_eq!(t.r.looks().pop().unwrap()["outcome"], "quiet");

    // Once >= 15 minutes have passed since Look 1, the new prompt unlocks Look 2.
    t.r.fx.clock.set(t0 + look::ASKED_NEWS_COOLDOWN_MS);
    t.meter(0.41, 0.);
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 2);
    assert_eq!(t.r.looks().pop().unwrap()["outcome"], "none");

    // Another 20 minutes later with the same `asked` prompts: back to `quiet`.
    t.r.fx
        .clock
        .set(t0 + look::ASKED_NEWS_COOLDOWN_MS + 20. * 60_000.);
    t.meter(0.41, 0.);
    t.look().await;
    assert_eq!(t.output("calls").lines().count(), 2);
    assert_eq!(t.r.looks().pop().unwrap()["outcome"], "quiet");

    // When Neon is NOT the reader (host mode), a new `asked` prompt never overrides `quiet`.
    let host = Trial::new(false);
    host.r
        .put(SID, "pace", json!({"session":SID, "claude":2_000_000}));
    host.r.put(SID, "asked", json!(["first ask"]));
    host.look().await;
    assert_eq!(host.r.forks().len(), 1);
    host.r.put(SID, "view", Value::Null);
    host.r.fx.clock.set(host.r.cx().clock.now() + 20. * 60_000.);
    host.r.put(SID, "asked", json!(["first ask", "second ask"]));
    host.look().await;
    assert_eq!(host.r.forks().len(), 1);
    assert_eq!(host.r.looks().pop().unwrap()["outcome"], "quiet");
}

#[tokio::test]
async fn milestone_t2_2_pre_reader_exits_name_the_reader() {
    let neon_spent = Trial::new(true);
    let now_ms = neon_spent.r.cx().clock.now();
    neon_spent.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 5, "shown": 5, "adopted": 0}),
    );
    neon_spent.look().await;
    let spent = neon_spent.r.looks().pop().unwrap();
    assert_eq!(spent["outcome"], "spent");
    assert_eq!(spent["reader"], "neon");
    assert!(neon_spent.output("calls").is_empty());
    crate::companion::dreams::keep(&neon_spent.seat.paths, &spent).unwrap();
    assert!(!neon_spent
        .seat
        .paths
        .kept_file("neon/looks", SID)
        .unwrap()
        .exists());

    let neon_skip = Trial::new(true);
    let now_ms = neon_skip.r.cx().clock.now();
    neon_skip.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 1, "shown": 0, "adopted": 0}),
    );
    neon_skip.r.put(SID, "looksToSkip", json!(2));
    neon_skip.look().await;
    let skip = neon_skip.r.looks().pop().unwrap();
    assert_eq!(skip["outcome"], "skip");
    assert_eq!(skip["reader"], "neon");
    assert!(neon_skip.output("calls").is_empty());

    let neon_quiet = Trial::new(true);
    let now_ms = neon_quiet.r.cx().clock.now();
    neon_quiet.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 1, "shown": 0, "adopted": 0}),
    );
    neon_quiet.r.put(SID, "briefFacts", json!(facts(BRIEF)));
    neon_quiet.look().await;
    let quiet = neon_quiet.r.looks().pop().unwrap();
    assert_eq!(quiet["outcome"], "quiet");
    assert_eq!(quiet["reader"], "neon");
    assert!(neon_quiet.output("calls").is_empty());

    let claude_spent = Trial::new(false);
    let now_ms = claude_spent.r.cx().clock.now();
    claude_spent.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 5, "shown": 5, "adopted": 0}),
    );
    claude_spent.look().await;
    let spent = claude_spent.r.looks().pop().unwrap();
    assert_eq!(spent["outcome"], "spent");
    assert_eq!(spent["reader"], "claude");
    assert!(claude_spent.r.forks().is_empty());

    let claude_skip = Trial::new(false);
    let now_ms = claude_skip.r.cx().clock.now();
    claude_skip.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 1, "shown": 0, "adopted": 0}),
    );
    claude_skip.r.put(SID, "looksToSkip", json!(2));
    claude_skip.look().await;
    let skip = claude_skip.r.looks().pop().unwrap();
    assert_eq!(skip["outcome"], "skip");
    assert_eq!(skip["reader"], "claude");
    assert!(claude_skip.r.forks().is_empty());

    let claude_budget = Trial::new(false);
    claude_budget.look().await;
    let budget = claude_budget.r.looks().pop().unwrap();
    assert_eq!(budget["outcome"], "budget");
    assert_eq!(budget["reader"], "claude");
    assert!(claude_budget.r.forks().is_empty());

    let claude_quiet = Trial::new(false);
    let now_ms = claude_quiet.r.cx().clock.now();
    claude_quiet.r.put(
        SID,
        "chapter",
        json!({"session": SID, "started": now_ms, "steps": 10, "due": 6, "looks": 1, "shown": 0, "adopted": 0}),
    );
    claude_quiet
        .r
        .put(SID, "pace", json!({"session": SID, "claude": 2_000_000}));
    claude_quiet.r.put(SID, "briefFacts", json!(facts(BRIEF)));
    claude_quiet.look().await;
    let quiet = claude_quiet.r.looks().pop().unwrap();
    assert_eq!(quiet["outcome"], "quiet");
    assert_eq!(quiet["reader"], "claude");
    assert!(claude_quiet.r.forks().is_empty());
}

#[tokio::test]
async fn milestone_t2_2_weekly_reset_past_allows_neon_look() {
    let future = Trial::new(true);
    let now = future.r.cx().clock.now() / 1000.;
    fs::write(
        future.seat.paths.keep.join("agy-usage.json"),
        json!({
            "at": now - 60.,
            "groups": [{
                "name": "Gemini Models",
                "buckets": [{"window": "weekly", "left": 0.15, "resets": now + 3600.}]
            }]
        })
        .to_string(),
    )
    .unwrap();
    future.look().await;
    assert!(future.output("calls").is_empty());
    assert_eq!(
        future.r.looks().pop().unwrap()["outcome"],
        "neon-denied:Gemini ≥80% used"
    );

    let past = Trial::new(true);
    let now = past.r.cx().clock.now() / 1000.;
    fs::write(
        past.seat.paths.keep.join("agy-usage.json"),
        json!({
            "at": now - 60.,
            "groups": [{
                "name": "Gemini Models",
                "buckets": [{"window": "weekly", "left": 0.15, "resets": now - 1.}]
            }]
        })
        .to_string(),
    )
    .unwrap();
    past.look().await;
    assert_eq!(past.output("calls").lines().count(), 1);
    let record = past.r.looks().pop().unwrap();
    assert_eq!(record["reader"], "neon");
    assert_eq!(record["outcome"], "none");
    assert_eq!(record["same_page"]["line"], "You asked for a test.");
}

#[test]
fn milestone_t2_3_verdict_keeps_only_verbatim_words_and_flags_premise_on_built() {
    use crate::companion::{
        brief,
        dream_verdict::{
            answer_row, guard_words, load_refuted_premises, parse_verdict, prompt_for, record,
            RefutedFact, Verdict, VerdictBy, VerdictLabel,
        },
        dreams::{self, DreamLog},
    };

    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let now = 1_796_052_000.;
    let repo = "/repo";

    // 1. Dream dream:1si8ez8:tpa6lr + reply containing "already finished" -> rejected with words.
    let dream_text = "What if we gated output ceilings on git progress?";
    let reply = "Both Codex runs had already finished before we checked, because Codex reports usage once at turn end.";
    let verdict_prompt = prompt_for(dream_text, reply);
    assert!(verdict_prompt.contains(dream_text));
    assert!(verdict_prompt.contains(reply));
    assert!(verdict_prompt.contains("premise_wrong"));

    let model_rejected = r#"{"label":"rejected","premise_wrong":false,"words":"already finished","refuted_fact":null}"#;
    let rejected = parse_verdict(model_rejected, reply).unwrap();
    assert_eq!(rejected.label, VerdictLabel::Rejected);
    assert_eq!(rejected.words.as_deref(), Some("already finished"));
    assert!(!rejected.premise_wrong);

    dreams::keep(
        &paths,
        &json!({
            "kind": "dream",
            "id": "dream:1si8ez8:tpa6lr",
            "session": "s1",
            "repo": repo,
            "at": now - 600.,
            "line": dream_text,
        }),
    )
    .unwrap();
    dreams::keep(
        &paths,
        &json!({
            "kind": "answer",
            "id": "dream:1si8ez8:tpa6lr",
            "answer": "sent",
            "by": "prompt",
            "at": now - 500.,
        }),
    )
    .unwrap();
    let row = record(
        &paths,
        "dream:1si8ez8:tpa6lr",
        VerdictBy::Claude,
        &rejected,
        reply,
        Some(repo),
        now - 400.,
    )
    .unwrap();
    assert_eq!(row["kind"], "answer");
    assert_eq!(row["id"], "dream:1si8ez8:tpa6lr");
    assert_eq!(row["answer"], "claude_rejected");
    assert_eq!(row["by"], "claude");
    assert_eq!(row["label"], "rejected");
    assert_eq!(row["words"], "already finished");

    // 2. A `built` verdict with `premise_wrong: true` keeps its `refuted_fact`.
    let built_reply = "Built the split cache, though a key prefix cannot split the dashboard_snapshot_cache single row.";
    let fact = RefutedFact {
        fact: "a key prefix cannot split the dashboard_snapshot_cache single row".into(),
        source: "dream:1vgcbz2:tno97j".into(),
        date: "2026-11-29".into(),
    };
    let built = Verdict {
        label: VerdictLabel::Built,
        premise_wrong: true,
        words: Some("a key prefix cannot split the dashboard_snapshot_cache single row".into()),
        refuted_fact: Some(fact.clone()),
    };
    dreams::keep(
        &paths,
        &json!({
            "kind": "dream",
            "id": "dream:1vgcbz2:tno97j",
            "session": "s1",
            "repo": repo,
            "at": now - 300.,
            "line": "What if dashboard_snapshot_cache used a key prefix?",
        }),
    )
    .unwrap();
    let built_row = dreams::keep_verdict(
        &paths,
        "dream:1vgcbz2:tno97j",
        VerdictBy::Claude,
        &built,
        built_reply,
        Some(repo),
        now - 200.,
    )
    .unwrap();
    assert_eq!(built_row["answer"], "claude_built");
    assert_eq!(built_row["premise_wrong"], true);
    assert_eq!(built_row["refuted_fact"]["fact"], fact.fact);
    let stored_premises = load_refuted_premises(&paths, repo, now);
    assert_eq!(stored_premises.len(), 1);
    assert_eq!(stored_premises[0].fact, fact.fact);

    // 3. Words not in the reply become None; >300 chars also become None.
    assert_eq!(
        guard_words(reply, Some("invented words not in reply")),
        None
    );
    let hallucinated = parse_verdict(
        r#"{"label":"rejected","premise_wrong":false,"words":"invented words not in reply","refuted_fact":null}"#,
        reply,
    )
    .unwrap();
    assert_eq!(hallucinated.words, None);
    let hallucinated_row = answer_row("dream:1si8ez8:tpa6lr", VerdictBy::Codex, &hallucinated, now);
    assert_eq!(hallucinated_row["answer"], "codex_rejected");
    assert!(hallucinated_row["words"].is_null());

    // 4. DreamLog and brief::dream_rows surface the recorded verdict rows.
    let mut log = DreamLog::default();
    log.poll(&paths);
    let indexed = log.dreams(repo);
    let rendered = brief::dream_rows(&indexed).join("\n");
    assert!(rendered.contains("[rejected]"), "{rendered}");
    assert!(rendered.contains("already finished"), "{rendered}");
    assert!(rendered.contains("[built] (premise wrong)"), "{rendered}");
}

#[test]
fn milestone_t2_3_next_prompt_carries_verdict_words_and_refuted_premises() {
    use crate::companion::{
        brief,
        dream_verdict::{record, StoredPremise, Verdict, VerdictBy, VerdictLabel, REFUTED_FILE},
        dreams,
    };

    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let now = 1_796_052_000.;
    let repo = "/repo";

    // Seed 12 premises in <keep>/refuted-premises.json: 2 older than 30 days, 10 fresh.
    let mut seeded = vec![
        StoredPremise {
            fact: "stale premise older than 31 days".into(),
            source: "dream:old:1".into(),
            date: "2026-10-20".into(),
            repo: Some(repo.into()),
            dream_id: None,
            at: now - 31. * 86_400.,
        },
        StoredPremise {
            fact: "stale premise older than 45 days".into(),
            source: "dream:old:2".into(),
            date: "2026-10-05".into(),
            repo: Some(repo.into()),
            dream_id: None,
            at: now - 45. * 86_400.,
        },
    ];
    for i in 1_u32..=10 {
        seeded.push(StoredPremise {
            fact: format!("fresh refuted premise #{i:02}"),
            source: format!("dream:fresh:{i:02}"),
            date: format!("2026-11-{:02}", 20 + i),
            repo: Some(repo.into()),
            dream_id: None,
            at: now - f64::from(i) * 86_400.,
        });
    }
    fs::create_dir_all(&paths.keep).unwrap();
    fs::write(
        paths.keep.join(REFUTED_FILE),
        serde_json::to_string(&seeded).unwrap(),
    )
    .unwrap();

    // Seed 1 rejected dream with verbatim words via dreams.jsonl.
    let reply = "Declining: both runs had already finished before the ceiling check ran.";
    let verdict = Verdict {
        label: VerdictLabel::Rejected,
        premise_wrong: false,
        words: Some("both runs had already finished".into()),
        refuted_fact: None,
    };
    dreams::keep(
        &paths,
        &json!({
            "kind": "dream",
            "id": "dream:1si8ez8:tpa6lr",
            "session": "s1",
            "repo": repo,
            "at": now - 1200.,
            "line": "What if we gated output ceilings on git progress?",
        }),
    )
    .unwrap();
    record(
        &paths,
        "dream:1si8ez8:tpa6lr",
        VerdictBy::Claude,
        &verdict,
        reply,
        Some(repo),
        now - 600.,
    )
    .unwrap();

    let feedback = brief::feedback_rows(&paths, repo, now).join("\n");
    let full_brief = format!("{BRIEF}\n{feedback}");
    let claude_prompt = dream_prompt(&full_brief, &[], &[], &[], "", &[]);
    let neon_prompt = neon_dream_prompt(&full_brief, &[], &[], &[], "", &[]);

    for (reader, prompt) in [("claude", &claude_prompt), ("neon", &neon_prompt)] {
        assert!(
            prompt.contains("Refuted premises (do not reuse):"),
            "{reader} prompt missing refuted premises header"
        );
        assert!(
            prompt.contains("Learn from their no"),
            "{reader} prompt missing Learn from their no rule"
        );
        assert!(
            prompt.contains("[rejected]"),
            "{reader} prompt missing [rejected] label"
        );
        assert!(
            prompt.contains("both runs had already finished"),
            "{reader} prompt missing rejected dream words"
        );
        for i in 1_u32..=10 {
            let needle = format!(
                "“fresh refuted premise #{i:02}” (dream:fresh:{i:02}, 2026-11-{:02})",
                20 + i
            );
            assert!(prompt.contains(&needle), "{reader} prompt missing {needle}");
        }
        assert!(
            !prompt.contains("stale premise older than 31 days"),
            "{reader} prompt leaked 31d stale premise"
        );
        assert!(
            !prompt.contains("stale premise older than 45 days"),
            "{reader} prompt leaked 45d stale premise"
        );
    }
}

#[tokio::test]
async fn ysk_block_reaches_neons_prompt_when_opted_in() {
    use crate::companion::ysk;
    let t = Trial::new(true);
    let paths = t.seat.paths.clone();
    {
        let mut world = t.r.fx.host.world.lock().unwrap();
        let rows = json!([{ "key": "csr-companion.dreams", "value": true },
            { "key": "csr-companion.ysk_watch", "value": true }]);
        let list = world.script.entry("config.list".into()).or_default();
        list.clear();
        for _ in 0..3000 {
            list.push_back(Ok(rows.clone()));
        }
    }
    *t.r.out.folders.lock().unwrap() = Some(paths.clone());
    let store = paths.home.join(".claude/plugins/store");
    fs::create_dir_all(&store).unwrap();
    fs::write(
        store.join("cc-plugin-you-should-know_builtin-abc.json"),
        json!({ "sessions": [{ "id": SID }] }).to_string(),
    )
    .unwrap();
    let now = t.r.cx().clock.now() / 1000.;
    let note = "Here is a note offered by a side agent:\n\n> Heads up · NEON-BLOCK-NOTE\n";
    assert!(ysk::capture(&paths.keep, SID, note, now - 50.).unwrap());
    t.look().await;
    let input = t.output("stdin");
    assert!(input.contains(ysk::BLOCK_LABEL), "{input}");
    assert!(input.contains("NEON-BLOCK-NOTE"));
}
