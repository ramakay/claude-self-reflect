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
