use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use clap::{Args, Subcommand};

use crate::mcp::bridge::{self, BridgeAckParams, BridgePublishParams, BridgePullParams};

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Publish a sanitized item from the current enrolled session.
    Publish(PublishArgs),
    /// List bridge items in the current session's room.
    Pull(PullArgs),
    /// Read an item and its optional paged body.
    Read {
        id: String,
        #[arg(long)]
        offset: Option<usize>,
    },
    /// Acknowledge items for the current enrolled session.
    Ack {
        #[arg(required = true)]
        ids: Vec<String>,
    },
}

#[derive(Args, Debug)]
pub struct PublishArgs {
    #[arg(long)]
    kind: String,
    #[arg(long)]
    summary: String,
    #[arg(long, default_value = "{}")]
    data: String,
    #[arg(long)]
    to: Option<String>,
    /// Request a wake of the addressed idle recipient.
    #[arg(long, requires = "to")]
    wake: bool,
    /// Publish without waking the recipient.
    #[arg(long, conflicts_with = "wake")]
    no_wake: bool,
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    #[arg(long)]
    body_file: Option<PathBuf>,
    #[arg(long, value_parser = ["diff", "file", "transcript", "tool_output"])]
    body_kind: Option<String>,
    #[arg(long)]
    caused_by: Option<String>,
    #[arg(long)]
    event_key: Option<String>,
    #[arg(long)]
    ttl_secs: Option<f64>,
}

#[derive(Args, Debug)]
pub struct PullArgs {
    /// Comma-separated item kinds.
    #[arg(long, value_delimiter = ',')]
    kinds: Option<Vec<String>>,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// Return items above this sequence in ascending sequence order.
    #[arg(long)]
    since_seq: Option<i64>,
    /// Inclusive start of the history window, in Unix seconds.
    #[arg(long)]
    since: Option<f64>,
    /// Exclusive end of the history window, in Unix seconds.
    #[arg(long)]
    before: Option<f64>,
    /// Root item id or data.thread value.
    #[arg(long)]
    thread: Option<String>,
}

fn parse_publish(args: &PublishArgs) -> Result<BridgePublishParams> {
    let body = match &args.body_file {
        Some(path) => {
            let mut text = String::new();
            std::fs::File::open(path)
                .context("opening bridge body file")?
                .take(super::MAX_BODY_BYTES as u64 + 1)
                .read_to_string(&mut text)
                .context("reading bridge body file as UTF-8")?;
            Some(text)
        }
        None => args.body.clone(),
    };
    Ok(BridgePublishParams {
        kind: args.kind.clone(),
        summary: args.summary.clone(),
        data: Some(serde_json::from_str(&args.data).context("parsing --data JSON")?),
        to: args.to.clone(),
        wake: if args.wake {
            Some(true)
        } else if args.no_wake {
            Some(false)
        } else {
            None
        },
        body,
        body_kind: args.body_kind.clone(),
        caused_by: args.caused_by.clone(),
        event_key: args.event_key.clone(),
        ttl_secs: args.ttl_secs,
    })
}

pub(super) fn run(keep: &Path, command: &Commands) -> Result<()> {
    let error =
        |e: rmcp::ErrorData| anyhow!("{}", bridge::redact_cli_output(e.message.into_owned()));
    let (store, caller) = bridge::open_bound(keep, None).map_err(error)?;
    let output = match command {
        Commands::Publish(args) => bridge::publish(keep, &store, caller, parse_publish(args)?),
        Commands::Pull(args) => bridge::pull(
            &store,
            &caller,
            BridgePullParams {
                since_seq: args.since_seq,
                since: args.since,
                before: args.before,
                thread: args.thread.clone(),
                kinds: args.kinds.clone(),
                limit: Some(args.limit),
                ..Default::default()
            },
        ),
        Commands::Read { id, offset } => bridge::pull(
            &store,
            &caller,
            BridgePullParams {
                id: Some(id.clone()),
                offset: *offset,
                ..Default::default()
            },
        ),
        Commands::Ack { ids } => {
            bridge::ack(keep, &store, &caller, BridgeAckParams { ids: ids.clone() })
        }
    }
    .map_err(error)?;
    println!("{}", bridge::redact_cli_output(output));
    Ok(())
}

#[cfg(test)]
#[path = "message_cli_tests.rs"]
mod tests;
