use super::*;
use clap::Parser;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Parser)]
struct BridgeCli {
    #[command(flatten)]
    args: crate::bridge::cli::BridgeArgs,
}

#[test]
fn bridge_wake_setting_command_accepts_show_on_and_off() {
    use crate::bridge::cli::BridgeCmd;
    for (argument, expected) in [
        (None, None),
        (Some("on"), Some("on")),
        (Some("off"), Some("off")),
    ] {
        let cli =
            BridgeCli::try_parse_from(["bridge", "wake"].into_iter().chain(argument)).unwrap();
        let BridgeCmd::Wake { state } = cli.args.command else {
            panic!("wake");
        };
        assert_eq!(state.as_deref(), expected);
    }
    assert!(BridgeCli::try_parse_from(["bridge", "wake", "invalid"]).is_err());
}

#[test]
fn cli_defaults_to_unspecified_wake_and_accepts_both_explicit_flags() {
    let base = [
        "bridge",
        "publish",
        "--kind",
        "ask",
        "--summary",
        "check",
        "--to",
        "peer",
    ];
    for (flag, expected) in [
        (None, None),
        (Some("--wake"), Some(true)),
        (Some("--no-wake"), Some(false)),
    ] {
        let cli = Cli::try_parse_from(base.into_iter().chain(flag)).unwrap();
        let Commands::Publish(args) = cli.command else {
            panic!("publish");
        };
        assert_eq!(parse_publish(&args).unwrap().wake, expected);
    }
    assert!(Cli::try_parse_from(base.into_iter().chain(["--wake", "--no-wake"])).is_err());
}

#[test]
fn mcp_and_cli_answers_without_to_route_to_the_asker() {
    use crate::bridge::{
        item::{Origin, Provider},
        scope,
        store::{self, BridgeStore},
    };
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    scope::set_enabled(keep, true, "test", &[Provider::Claude]).unwrap();
    let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let room = "r_123456789abc";
    let now = store::now_secs();
    let caller = |session: &str| scope::BoundCaller {
        room: room.into(),
        origin: Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: keep.to_string_lossy().into_owned(),
        },
    };
    for session in ["asker", "helper", "bystander"] {
        store::explicit_join(&db, room, &caller(session).origin, None, now).unwrap();
    }
    let ask_params = serde_json::from_value(json!({
        "kind":"ask", "summary":"check", "to":"helper", "wake":false
    }))
    .unwrap();
    let ask: Value =
        serde_json::from_str(&bridge::publish(keep, &db, caller("asker"), ask_params).unwrap())
            .unwrap();
    let parent = ask["id"].as_str().unwrap();

    let mcp_params = serde_json::from_value(json!({
        "kind":"answer", "summary":"MCP reply", "caused_by":parent, "event_key":"mcp-answer"
    }))
    .unwrap();
    let mcp_reply = bridge::publish(keep, &db, caller("helper"), mcp_params).unwrap();
    let cli = Cli::try_parse_from([
        "bridge",
        "publish",
        "--kind",
        "answer",
        "--summary",
        "CLI reply",
        "--caused-by",
        parent,
        "--event-key",
        "cli-answer",
    ])
    .unwrap();
    let Commands::Publish(args) = cli.command else {
        panic!("publish");
    };
    let cli_params = parse_publish(&args).unwrap();
    assert_eq!(cli_params.to, None);
    assert_eq!(cli_params.wake, None);
    // The CLI passes its parsed arguments to the same bound publisher.
    let cli_reply = bridge::publish(keep, &db, caller("helper"), cli_params).unwrap();
    for reply in [mcp_reply, cli_reply] {
        let value: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(value["recipients"], 1);
        assert!(value.get("wake").is_none());
        let id = value["id"].as_str().unwrap();
        let (target, inbox, claimed) = db
            .with_conn(|conn| {
                let target: String = conn.query_row(
                    "SELECT to_session FROM bridge_items WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )?;
                let mut stmt = conn.prepare(
                    "SELECT recipient FROM bridge_inbox WHERE item_id = ?1 ORDER BY recipient",
                )?;
                let inbox = stmt
                    .query_map([id], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                let claimed: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_herdr_wakes WHERE item_id = ?1)",
                    [id],
                    |row| row.get(0),
                )?;
                Ok((target, inbox, claimed))
            })
            .unwrap();
        assert_eq!(target, "asker");
        assert_eq!(inbox, ["asker"]);
        assert!(!claimed);
    }
}

#[test]
fn cli_and_mcp_record_codex_wait_candidates_with_only_codex_enabled() {
    use crate::bridge::{
        item::{Origin, Provider},
        scope,
        store::{self, BridgeStore},
    };
    use serde_json::{json, Value};
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    scope::set_enabled(keep, true, "test", &[Provider::Codex]).unwrap();
    let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let room = "r_123456789abc";
    let now = store::now_secs();
    let caller = |session: &str| scope::BoundCaller {
        room: room.into(),
        origin: Origin {
            provider: Provider::Codex,
            session: session.into(),
            worktree: keep.to_string_lossy().into_owned(),
        },
    };
    for session in ["sender", "peer"] {
        store::explicit_join(&db, room, &caller(session).origin, None, now).unwrap();
    }
    let publish = |params| {
        let reply = bridge::publish(keep, &db, caller("sender"), params).unwrap();
        serde_json::from_str::<Value>(&reply).unwrap()
    };
    let mcp = publish(
        serde_json::from_value(json!({"kind":"ask", "summary":"MCP", "to":"peer"})).unwrap(),
    );
    for (flag, expected) in [
        (None, true),
        (Some("--wake"), true),
        (Some("--no-wake"), false),
    ] {
        let cli = Cli::try_parse_from(
            [
                "bridge",
                "publish",
                "--kind",
                "task",
                "--summary",
                "CLI",
                "--to",
                "peer",
            ]
            .into_iter()
            .chain(flag),
        )
        .unwrap();
        let Commands::Publish(args) = cli.command else {
            panic!("publish");
        };
        let reply = publish(parse_publish(&args).unwrap());
        let recorded: bool = db
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_wait_candidates WHERE item_id = ?1)",
                    [reply["id"].as_str().unwrap()],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(recorded, expected);
    }
    let recorded: bool = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_wait_candidates WHERE item_id = ?1)",
                [mcp["id"].as_str().unwrap()],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert!(recorded);
}
