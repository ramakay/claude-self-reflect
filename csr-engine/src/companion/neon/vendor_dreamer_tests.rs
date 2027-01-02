use super::*;
use crate::companion::{bridge_view::BridgeSnapshot, work_name};
use crate::daemon::dream_cadence::env_test_guard;
use clap::Parser;
use std::fs;

const NOW: f64 = 1_797_100_000.;
const AGY: &str = r#"#!/bin/sh
set -eu
[ "$1" != login ] || exit 0
printf '%s\n' "$@" > ../argv
printf '%s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_NEON" > ../child-env
cat > ../stdin
echo start >> ../calls
while [ -f ../hold ]; do sleep 0.05; done
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","duration_seconds":2.75,"conversation_id":"fixture-reader","response":"session name: Side branch notes\ndream: What if the notes followed work on side branches?\nexplain:\n**Notes could follow side branches**\nTry the notes on the branch.\nsame_page: {\"asks\":1,\"missed\":0,\"unclear\":0,\"line\":\"You asked for a test.\"}","usage":{"input_tokens":10,"cache_read_tokens":5,"output_tokens":4}}}'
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
        let cwd = home.path().join("project");
        fs::create_dir(&cwd).unwrap();
        fs::create_dir_all(paths.home.join(".gemini/antigravity-cli/log")).unwrap();
        fs::create_dir_all(paths.home.join(".local/bin")).unwrap();
        let rig = Self {
            _home: home,
            paths,
            cwd,
        };
        let binary = rig.paths.home.join(".local/bin/agy");
        crate::exec_script::write_executable(&binary, AGY);
        rig.write("reader", "neon");
        rig.write(
            "bridge.json",
            r#"{"on":true,"vendors":["codex","agy","claude"]}"#,
        );
        rig.quota(NOW, 0.9);
        rig
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.paths.keep.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn quota(&self, at: f64, gemini: f64) {
        let group = |name, left| {
            json!({"name":name,"buckets":[
                {"window":"weekly","left":left,"resets":at + 3600.},
                {"window":"five_hour","left":1.,"resets":at + 3600.}
            ]})
        };
        self.write(super::super::super::agy::FILE,
            &json!({"at":at,"groups":[group("Gemini Models", gemini),group("Claude and GPT models", 0.9)]}).to_string());
    }

    fn transcript(&self, sid: &str, rows: &[(&str, &str)]) {
        let (provider, id) = paths::vendor_session(sid).unwrap();
        let dir = crate::mirror::transcripts_dir(self.paths.db.parent().unwrap())
            .join(format!("agent-{}", provider.as_str()));
        fs::create_dir_all(&dir).unwrap();
        let mut text = String::new();
        for (role, content) in rows {
            text.push_str(&json!({"type":role,"message":{"content":content}}).to_string());
            text.push('\n');
        }
        fs::write(
            dir.join(format!("{id}.jsonl.zst")),
            zstd::stream::encode_all(text.as_bytes(), 1).unwrap(),
        )
        .unwrap();
    }

    fn calls(&self) -> usize {
        fs::read_to_string(self.paths.keep.join("neon/calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn wait_for_calls(&self, calls: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.calls() < calls && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.calls(), calls);
    }

    fn rows(&self) -> Vec<Value> {
        fs::read_to_string(self.paths.keep.join("dreams.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn card(&self, sid: &str, now: f64, look: &Value, own: &Value) -> String {
        let data = json!({"look":look,"session_look":own,
            "reader":super::super::pane_reader(&self.paths,&self.cwd,sid,&self.rows())});
        BridgeSnapshot::default()
            .with_card(&self.paths, &self.cwd, sid, &data, &Value::Null, now)
            .card
            .nodes
            .iter()
            .find(|n| n.role.as_deref() == Some("dreamer"))
            .expect("reader node")
            .state
            .clone()
    }

    fn start(&self, sid: &str, now: f64) -> Watch {
        #[derive(Parser)]
        struct Args {
            #[command(flatten)]
            pane: PaneArgs,
        }
        let args = Args::parse_from(["pane", "--watch", "--sid", sid]).pane;
        assert!(Watch::new(&self.paths, &self.cwd, &args, false).is_none());
        let mut watch = Watch::new(&self.paths, &self.cwd, &args, true).unwrap();
        watch.tick(now);
        watch
    }
}

#[test]
fn vendor_watch_reads_only_its_session_and_paints_each_state() {
    let _env = env_test_guard();
    let r = Rig::new();
    for (index, sid, other) in [
        (1, "codex:shared", "agy:shared"),
        (2, "agy:shared", "codex:untouched"),
    ] {
        let now = NOW + (index as f64 - 1.) * 10.;
        r.transcript(
            sid,
            &[(
                "user",
                &format!("only {sid} <private>mock-private</private>\nAPI_TOKEN=mock-secret-value"),
            )],
        );
        assert_eq!(
            r.card(sid, now, &Value::Null, &Value::Null),
            "waiting to read"
        );
        r.write("neon/hold", "");
        let mut watch = r.start(sid, now);
        r.wait_for_calls(index);
        let row = r.rows().pop().unwrap();
        let reading_at = row["at"].as_f64().unwrap() + 1.;
        assert_eq!(row["kind"], "looking");
        assert_eq!(row["reader"], "neon");
        assert_eq!(row["session"], sid);
        assert_eq!(
            r.card(sid, reading_at, &json!({"session":other}), &row),
            "reading project"
        );
        assert_eq!(
            r.card(other, reading_at, &row, &Value::Null),
            "waiting to read"
        );
        let input = fs::read_to_string(r.paths.keep.join("neon/stdin")).unwrap();
        assert!(input.contains(&format!("only {sid}")));
        assert!(!input.contains(&format!("only {other}")));
        for private in ["mock-private", "mock-secret-value"] {
            assert!(!input.contains(private));
        }
        let mut second_pane = r.start(sid, now);
        let task = second_pane.task.take().unwrap();
        second_pane
            .runtime
            .as_ref()
            .unwrap()
            .block_on(task)
            .unwrap();
        assert_eq!(r.calls(), index);
        fs::remove_file(r.paths.keep.join("neon/hold")).unwrap();
        let task = watch.task.take().unwrap();
        watch.runtime.as_ref().unwrap().block_on(task).unwrap();
        let rows = r.rows();
        assert_eq!(rows.len(), index * 3);
        assert_eq!(rows[rows.len() - 2]["kind"], "dream");
        let look = rows.last().unwrap();
        assert_eq!(look["kind"], "look");
        assert_eq!(look["session"], sid);
        assert_eq!(look["same_page"]["asks"], 1);
        assert_eq!(look["tokens"], 19.);
        assert_eq!(look["duration_seconds"], 2.75);
        assert_eq!(r.card(sid, now + 2., &row, look), "Read 0m ago");
        assert_eq!(
            work_name::held(&r.paths.keep, sid).unwrap().name,
            "Side branch notes"
        );
    }
    assert!(work_name::held(&r.paths.keep, "shared").is_none());
    assert_eq!(
        fs::read_to_string(r.paths.keep.join("neon/child-env")).unwrap(),
        "1 1\n"
    );
}
