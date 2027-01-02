use super::*;
use serde_json::json;
use std::fs;

const NOW: f64 = 1_797_100_000.;
const AGY: &str = include_str!("../../../tests/fixtures/companion/neon-agy.sh");
const CODEX: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > ../codex-argv
cat > ../codex-stdin
echo '{"type":"thread.started","thread_id":"isolated"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"dream: none"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":11,"cached_input_tokens":3,"output_tokens":5}}'
"#;

struct Rig {
    _home: tempfile::TempDir,
    paths: Paths,
    cwd: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_owned());
        let cwd = home.path().join("workspace-a");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(paths.projects.join("a")).unwrap();
        fs::create_dir_all(paths.keep.join("neon")).unwrap();
        fs::create_dir_all(paths.home.join(".gemini/antigravity-cli/log")).unwrap();
        fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        let rig = Self {
            _home: home,
            paths,
            cwd,
        };
        rig.write("reader", "neon");
        rig.write(
            "bridge.json",
            r#"{"on":true,"vendors":["agy","claude","codex"]}"#,
        );
        rig.allow(&[Lane::AgyClaude, Lane::CodexSol, Lane::Host]);
        for (name, body) in [("agy", AGY), ("codex", CODEX)] {
            let bin = rig.paths.home.join(".local/bin").join(name);
            crate::exec_script::write_executable(&bin, body);
        }
        fs::write(rig.paths.projects.join("a/session-a.jsonl"), format!("{}\n", json!({
            "type":"user","message":{"content":"fixture-visible <private>fixture-private</private>\nAPI_TOKEN=synthetic-canary-secret"}
        }))).unwrap();
        rig
    }

    fn write(&self, relative: &str, data: &str) {
        fs::write(self.paths.keep.join(relative), data).unwrap();
    }

    fn allow(&self, lanes: &[Lane]) {
        self.write(CONSENT, &serde_json::to_string(lanes).unwrap());
    }

    fn agy(&self, at: f64, gemini: f64, partners: f64, reset: f64) {
        let group = |name, left| {
            json!({"name": name, "buckets": [
                {"window":"weekly", "left": left, "resets":reset},
                {"window":"five_hour", "left": 1.0, "resets":reset}
            ]})
        };
        self.write(
            agy::FILE,
            &json!({"at":at, "groups":[
                group("Gemini Models", gemini), group(AGY_PARTNERS, partners)
            ]})
            .to_string(),
        );
    }

    fn plan(&self, at: f64) -> Plan {
        plan(self.paths.clone(), &self.cwd, "session-a", at, true)
    }
}

#[test]
fn stale_reset_consent_and_disabled_reader_fail_closed() {
    let r = Rig::new();
    r.agy(NOW - 601., 1., 1., NOW + 3600.);
    r.allow(&[]);
    assert!(r.plan(NOW).denied.contains("Gemini meter unavailable"));
    r.agy(NOW - 1., 1., 1., NOW);
    assert!(r.plan(NOW).denied.contains("reset"));
    r.agy(NOW, 1., 1., NOW + 3600.);
    assert_eq!(r.plan(NOW).lane, Some(Lane::Neon));
    r.agy(NOW, 0.139, 1., NOW + 3600.);
    r.allow(&[Lane::AgyClaude]);
    r.write("bridge.json", r#"{"on":true,"vendors":["agy","codex"]}"#);
    let missing_consent = r.plan(NOW);
    assert_eq!(missing_consent.lane, None);
    assert!(missing_consent.record(false).unwrap());
    assert_eq!(effective(&r.paths, &r.cwd, "session-a").unwrap().0, None);
    r.write("reader", "host");
    assert_eq!(r.plan(NOW + 181.).lane, None);

    r.write("reader", "neon");
    r.agy(NOW, 1., 1., NOW + 3600.);
    fs::write(
        r.paths.home.join(".gemini/antigravity-cli/settings.json"),
        r#"{"modelProvider":"gemini"}"#,
    )
    .unwrap();
    assert_eq!(r.plan(NOW + 181.).lane, None);
}
