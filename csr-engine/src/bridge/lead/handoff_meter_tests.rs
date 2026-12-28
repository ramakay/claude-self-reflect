//! How often the daemon's lead check runs a gate command.
use super::*;

/// The daemon checks every room's lead once a minute. On 2026-12-23 five rooms ran
/// `codex-job.sh usage` five times a minute, about 5,000 times a day, for one account-wide meter.
#[test]
fn all_rooms_share_one_answer_of_a_gate_command_for_five_minutes() {
    let h = Harness::new();
    let lead = h.origin(Provider::Claude, "meter-lead");
    h.join_live(&lead, store::Mode::Interactive, h.now);
    h.save_lead(&lead, h.now - 1_200., false, false);
    let mut rooms = vec![h.room.clone()];
    for other in ["r_meter_two", "r_meter_three"] {
        let mut state = h.state();
        state.room = other.into();
        save(&h.keep, other, &state).unwrap();
        rooms.push(other.into());
    }

    let ran = h._tmp.path().join("ran");
    let script = h._tmp.path().join("usage");
    let says = |answer: &str| {
        let text = format!("echo ran >> '{}'\necho '{answer}'\n", ran.display());
        fs::write(&script, text).unwrap();
    };
    says("Codex 96% left; resets Tue");
    let toml = fs::read_to_string(h.keep.join("bridge.toml")).unwrap();
    let gate = format!(
        r#"
[gates.fixture]
kind="command"
argv=["/bin/sh","{}"]
block_exit=75
unknown_exit=69
on_unknown="block"
when=["before","after"]
[builders.fixture]
host="fixture"
remote_root="/tmp/fixture"
sync=["/usr/bin/true"]
slot=["/usr/bin/true"]
commit_repo="/tmp/fixture"
commit_branch_prefix="{{name}}-base"
release_dir="/tmp/fixture/out"
[kits.fixture]
rules="/tmp/fixture"
studio="builder"
kickoff="/tmp/fixture"
[lanes.fixture]
provider="agy"
model="fixture"
binary="/usr/bin/true"
args=[]
gates=["fixture"]
builder="fixture"
kit="fixture"
max_live=1
"#,
        script.display()
    );
    fs::write(
        h.keep.join("bridge.toml"),
        toml.replace("lanes = {}", "") + &gate,
    )
    .unwrap();

    let runs_after = |elapsed: f64| {
        let now = h.now + elapsed;
        poll_once(&h.keep, &h.projects, now);
        // Every room was checked to the end; a room that failed early would hide its call.
        for room in &rooms {
            let state = record(&h.keep, room).unwrap().unwrap();
            assert!((state.checked_at - now).abs() < 1., "{room} at {elapsed} s");
        }
        fs::read_to_string(&ran).unwrap().lines().count()
    };
    assert_eq!(runs_after(0.), 1, "three rooms, one check");
    for elapsed in [61., 122., 183., 244.] {
        assert_eq!(runs_after(elapsed), 1, "{elapsed} s after the answer");
    }
    says("Codex usage unknown");
    assert_eq!(runs_after(305.), 2, "asked again after five minutes");
    assert_eq!(runs_after(366.), 3, "an unread meter is asked every check");
    says("Codex 95% left; resets Tue");
    assert_eq!(runs_after(427.), 4, "read again");
    assert_eq!(runs_after(488.), 4, "and kept");
}
