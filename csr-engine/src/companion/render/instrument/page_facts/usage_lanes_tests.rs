//! The data rules of the usage picture: an old number keeps its age and gets no forecast, the pace
//! is the old page's, and the advice is what the load balancer does with the same readings.
use super::*;
use crate::bridge::item::Provider;
use crate::bridge::{routing, schema::Config, store};
use serde_json::json;

const NOW: f64 = 1_792_320_000.;
const HOUR: f64 = 3600.;

fn read(c: &Composition, keep: &Path) -> Lanes {
    super::read(c, keep, super::super::limits::reads(c, keep))
}

/// A home with readings of each plan's week (and the 5 hours of Antigravity's), written the way the
/// panel, the daemon and Claude Code write them.
struct Home {
    dir: tempfile::TempDir,
    claude: Value,
    agy: Vec<Value>,
    agy_at: f64,
}
impl Home {
    fn new() -> Self {
        Home {
            dir: tempfile::tempdir().unwrap(),
            claude: json!({}),
            agy: vec![],
            agy_at: NOW - 120.,
        }
    }
    fn keep(&self) -> &Path {
        self.dir.path()
    }
    /// A line of the shared history.
    fn past(self, kind: &str, used: f64, at: f64, resets: f64) -> Self {
        forecast::record_one(self.keep(), at, kind, used, resets);
        self
    }
    /// Two readings of the week, the last one `age` ago, `left` before its reset.
    fn week(self, kind: &str, used: f64, age: f64, left: f64) -> Self {
        let resets = NOW + left;
        self.past(kind, used / 2., NOW - age - 9. * HOUR, resets)
            .past(kind, used, NOW - age, resets)
    }
    /// This session's own Claude window.
    fn session(mut self, kind: &str, used: f64, left: f64) -> Self {
        self.claude[kind] = json!({"used_percentage": used, "resets_at": NOW + left});
        self
    }
    fn agy(mut self, group: &str, window: &str, used: f64, resets: Option<f64>) -> Self {
        let bucket = json!({"window": window, "left": 1. - used / 100.,
            "resets": resets.map(|left| NOW + left)});
        match self.agy.iter_mut().find(|g| g["name"] == group) {
            Some(g) => g["buckets"].as_array_mut().unwrap().push(bucket),
            None => self.agy.push(json!({"name": group, "buckets": [bucket]})),
        }
        self
    }
    /// The frame as the panel builds it from those files.
    fn frame(&self) -> Composition {
        let keep = self.keep();
        let agy = json!({"at": self.agy_at, "groups": self.agy});
        if !self.agy.is_empty() {
            std::fs::write(keep.join(agy::FILE), agy.to_string()).unwrap();
            crate::companion::vendor_meter::record_agy(keep, &agy);
        }
        // The frame leaves an old report of the Antigravity CLI out (`agy::with`).
        let shown = if NOW - self.agy_at < HOUR && !self.agy.is_empty() {
            agy
        } else {
            Value::Null
        };
        let out = forecast::outlook_with_for(
            keep,
            &self.claude,
            &json!({"agy": shown}),
            NOW,
            Provider::Claude,
        );
        let quota = |code: &str, kind: &str| {
            crate::companion::masthead::quota_slot(code, &self.claude[kind], NOW)
        };
        let mut c = Composition::build(&Value::Null, &json!({"id": "s"}), NOW);
        c.figure = json!({
            "at": NOW - 60.,
            "quotas": [quota("5H", "five_hour"), quota("7D", "seven_day")],
            "outlook": out,
            "vendors": out["vendors"],
            "series": out["series"],
            "agy": shown,
        });
        c
    }
    fn lanes(&self) -> Lanes {
        read(&self.frame(), self.keep())
    }
}

const CLAUDE: &str = "seven_day";

/// The lanes of a bridge.toml, one for each vendor's meter, with the owner's floors.
const BRIDGE: &str = r#"
schema = 1
[defaults]
timezone = "Etc/UTC"
watch_poll_secs = 30
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 9
[gates.claude]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
[gates.codex]
kind = "reading"
group = "Codex"
window = "weekly"
min_left_pct = 10
max_age_secs = 3600
[gates.gemini]
kind = "reading"
group = "Gemini Models"
window = "weekly"
min_left_pct = 25
max_age_secs = 3600
[gates.other]
kind = "reading"
group = "Claude and GPT models"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
"#;
fn lane_of(name: &str, provider: &str, gate: &str) -> String {
    let model = match name {
        "sol" => "gpt-6-sol",
        "neon" => "gemini-4-neon-high",
        _ => "claude-sonnet-5-5",
    };
    format!(
        "[lanes.{name}]\nprovider = \"{provider}\"\njob = \"builder\"\nbinary = \"/usr/bin/true\"\n\
         model = \"{model}\"\ngates = [\"{gate}\"]\nkit = \"k\"\nmax_live = 3\n"
    )
}

#[test]
fn the_advice_is_what_the_load_balancer_does_with_the_same_readings() {
    let toml = [
        BRIDGE.to_owned(),
        lane_of("claude", "claude", "claude"),
        lane_of("sol", "codex", "codex"),
        lane_of("neon", "agy", "gemini"),
        lane_of("opus", "agy", "other"),
    ]
    .concat();
    let cfg: Config = toml::from_str(&toml).unwrap();
    let plans = [
        (Plan::Claude, "claude"),
        (Plan::Codex, "sol"),
        (Plan::Gemini, "neon"),
        (Plan::Antigravity, "opus"),
    ];
    let steps = [8., 40., 72., 80., 88., 96.];
    let (mut shut_seen, mut big_seen) = (0, 0);
    for (n, claude) in steps.into_iter().enumerate() {
        for (m, codex) in steps.into_iter().enumerate() {
            let (gemini, other) = (steps[(n + m) % 6], steps[(n * 2 + m + 1) % 6]);
            let home = Home::new()
                .session(CLAUDE, claude, 20. * HOUR)
                .week(CLAUDE, claude, 60., 20. * HOUR)
                .week(CODEX_KIND, codex, 60., 20. * HOUR)
                .agy(AGY_GEMINI, "weekly", gemini, Some(20. * HOUR))
                .agy(AGY_CLAUDE, "weekly", other, Some(20. * HOUR));
            std::fs::write(home.keep().join("bridge.toml"), &toml).unwrap();
            std::fs::write(
                home.keep().join("bridge.json"),
                r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
            )
            .unwrap();
            drop(store::BridgeStore::open(&store::default_path(home.keep())).unwrap());
            let (frame, all) = (home.frame(), home.lanes());
            let case = format!("{claude} {codex} {gemini} {other}: {:?}", all.advice);
            let row = |title: &str| {
                let found = all.advice.rows.iter().find(|r| r.0 == title);
                found.map(|r| r.1.clone()).unwrap_or_default()
            };
            // The gates: a lane that is refused for its quota is "Not now", and no other is.
            // The Bridge gets Codex's week from its session records, as the frame does.
            let codex_week =
                json!({"at": NOW - 60., "percent": codex, "resets_at": NOW + 20. * HOUR});
            let routes = routing::load(home.keep(), &cfg, "r", "s", &[], Some(&codex_week), NOW)
                .expect("the room");
            let capacity = capacity::read(None, home.keep(), NOW);
            for (plan, lane) in plans {
                let choice = routes
                    .choices
                    .iter()
                    .find(|c| c.lane.as_deref() == Some(lane));
                let refused = choice.unwrap().reason.as_deref();
                let refused = refused.is_some_and(|r| r.starts_with("quota"));
                let named = |title: &str| {
                    let list = row(title);
                    list.split(", ")
                        .map(|n| n.trim_start_matches("then "))
                        .any(|n| n == plan.name())
                };
                assert_eq!(named("Not now"), refused, "{lane} {case}");
                assert_eq!(floor(&capacity, plan).has_room(), Some(!refused), "{case}");
                if refused {
                    assert!(!named("Big jobs") && !named("Normal work"), "{lane} {case}");
                    assert!(!named("Small jobs"), "{lane} {case}");
                    shut_seen += 1;
                }
            }
            // The direction: big jobs go first where the load balancer sends them.
            let head = &frame.figure["outlook"]["head"];
            let said = head["direction"].as_str().unwrap();
            let first = row("Big jobs");
            let first = first.split(", then ").next().unwrap_or_default();
            let sent = [
                ("Send big jobs to agy (Gemini ", Plan::Gemini),
                ("Send big jobs to agy (Claude/GPT ", Plan::Antigravity),
                ("Send big jobs to Claude ", Plan::Claude),
                ("Send big jobs to Codex ", Plan::Codex),
                ("agy is near its limit. Send work to Claude ", Plan::Claude),
                ("agy is near its limit. Send work to Codex ", Plan::Codex),
                (
                    "agy runs out at this pace. Send work to Claude ",
                    Plan::Claude,
                ),
                (
                    "agy runs out at this pace. Send work to Codex ",
                    Plan::Codex,
                ),
            ];
            let sent = sent.iter().find(|(words, _)| said.starts_with(words));
            if let Some((_, plan)) =
                sent.filter(|(_, p)| floor(&capacity, *p).has_room() == Some(true))
            {
                assert_eq!(first, plan.name(), "{case}");
                big_seen += 1;
            }
            if said.starts_with("Every plan is near its limit") {
                assert!(
                    row("Big jobs").is_empty() || row("Big jobs") == "None lasts for them",
                    "{case}"
                );
            }
        }
    }
    assert!(shut_seen > 20 && big_seen > 10, "{shut_seen} {big_seen}");
}
