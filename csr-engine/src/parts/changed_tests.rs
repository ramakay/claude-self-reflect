//! Passes that look only at what changed. None of them takes conversations in their
//! turn unless the test says so: what a pass finds, the marks told it.
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use serde_json::json;

use super::super::build::tests::Rig;
use super::super::build::{run_at_mode, Pace, Report};
use super::super::models::stand_ins::WordVectors;
use super::super::models::Embedder;
use super::super::PartSettings;
use super::*;
use crate::provenance::Speaker;

const LONG_AGO: &str = "2026-10-01T08:00:00Z";

fn paced_pass(rig: &Rig, now: DateTime<Utc>, paced: bool) -> Report {
    let stop = AtomicBool::new(false);
    let pace = Pace {
        rest: 0.,
        stop: &stop,
        say: &|_| {},
    };
    let words = |_: &PartSettings| Ok(Box::new(WordVectors) as Box<dyn Embedder>);
    let settings = PartSettings {
        embedder: "bge-small-en-v1.5".into(),
        ..PartSettings::default()
    };
    run_at_mode(
        &rig.storage,
        rig.dir.path(),
        &settings,
        &words,
        &pace,
        (now, 0, paced),
    )
    .unwrap()
    .unwrap()
}

fn grow_rollout(path: &Path, now: DateTime<Utc>, n: usize) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let message = json!({"timestamp":LONG_AGO,"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":format!("Synthetic warehouse request {n}.")}]}});
    writeln!(file, "{message}").unwrap();
    file.set_modified(now.into()).unwrap();
}

fn pad(path: &Path, mib: usize) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let mut line = vec![b' '; 1 << 16];
    *line.last_mut().unwrap() = b'\n';
    for _ in 0..mib * 16 {
        file.write_all(&line).unwrap();
    }
}

fn register(rig: &Rig, id: &str, path: &Path) {
    say(rig, id, 0, "Synthetic warehouse request.");
    imported(rig, id, path);
}

fn read_usage() -> (f64, u64) {
    unsafe {
        let mut time = std::mem::zeroed::<libc::rusage>();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut time), 0);
        let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
        #[cfg(target_os = "macos")]
        let read = {
            let mut io = std::mem::zeroed::<libc::rusage_info_v3>();
            assert_eq!(
                libc::proc_pid_rusage(
                    libc::getpid(),
                    libc::RUSAGE_INFO_V3,
                    (&mut io as *mut libc::rusage_info_v3).cast()
                ),
                0
            );
            io.ri_diskio_bytesread
        };
        #[cfg(target_os = "linux")]
        let read = std::fs::read_to_string("/proc/self/io")
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("read_bytes: "))
            .unwrap()
            .parse()
            .unwrap();
        (secs(time.ru_utime) + secs(time.ru_stime), read)
    }
}

#[test]
#[ignore = "isolated ten-minute synthetic parts I/O measurement"]
fn large_rollouts_ten_minute_read_receipt() {
    for paced in [false, true] {
        let rig = Rig::new();
        let big = rollout(&rig, &["Synthetic start."]);
        let medium = big.with_file_name("rollout-medium.jsonl");
        std::fs::write(&medium, "").unwrap();
        pad(&big, 500);
        pad(&medium, 170);
        let start = Utc::now();
        grow_rollout(&medium, start, 0);
        register(&rig, "codex:abc", &big);
        register(&rig, "codex:medium", &medium);
        assert!(paced_pass(&rig, start, paced).complete);
        let before = read_usage();
        let mut logical = 0;
        let mut reads = 0;
        for minute in 1..=10 {
            let now = start + Duration::minutes(minute);
            let paths = [&big, &medium];
            let stamps: Vec<_> = paths
                .iter()
                .map(|p| rig.store().source_stamp(&p.to_string_lossy()).unwrap())
                .collect();
            for path in paths {
                grow_rollout(path, now, minute as usize);
            }
            let report = paced_pass(&rig, now, paced);
            for (path, stamp) in paths.into_iter().zip(stamps) {
                if rig.store().source_stamp(&path.to_string_lossy()).unwrap() != stamp {
                    logical += path.metadata().unwrap().len();
                    reads += 1;
                }
            }
            assert_eq!(report.complete, report.deferred == 0);
        }
        let after = read_usage();
        println!("PARTS_IO paced={paced} reads={reads} logical_bytes={logical} disk_read_bytes={} cpu_seconds={:.4}", after.1 - before.1, after.0 - before.0);
        assert_eq!(reads, if paced { 1 } else { 20 });
    }
}

fn say(rig: &Rig, conversation: &str, seq: usize, words: &str) {
    rig.chunk(conversation, "doors", LONG_AGO, seq, Speaker::User, words);
}

fn rollout(rig: &Rig, texts: &[&str]) -> PathBuf {
    let path = rig.dir.path().join("rollout-2026-10-01T08-00-00-abc.jsonl");
    let lines: String = texts
        .iter()
        .map(|text| {
            let content = [json!({"type": "input_text", "text": text})];
            let payload = json!({"type": "message", "role": "user", "content": content});
            let row = json!({"timestamp": LONG_AGO, "type": "response_item", "payload": payload});
            format!("{row}\n")
        })
        .collect();
    std::fs::write(&path, lines).unwrap();
    path
}

fn imported(rig: &Rig, conversation: &str, file: &Path) {
    let file = file.to_string_lossy();
    rig.storage
        .upsert_import_state_explicit(&file, conversation, 1, "m")
        .unwrap();
}
