use super::{dreams::DreamLog, paths::Paths};
use crate::bridge::{
    goals::{
        delivery::goals_changed,
        derive::{charter, Source},
        store::{Feedback, Proposal},
    },
    scope,
    store::{default_path, BridgeStore},
};
use anyhow::{ensure, Context, Result};
use clap::Subcommand;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(clap::Args, Debug)]
pub struct Args {
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,
    #[arg(long)]
    pub scope: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Select the release for this room and refresh its charter candidates.
    SelectRelease {
        version: String,
    },
    List,
    Show {
        id: i64,
    },
    Declare {
        title: String,
        #[arg(long)]
        private: bool,
    },
    /// Convert bridge:<item>, practice:<tool>, or dream:<id>.
    Convert {
        source: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, requires = "title")]
        share: bool,
    },
    Confirm {
        id: i64,
        #[arg(long)]
        revision: i64,
        /// Share only the current wording with the room.
        #[arg(long)]
        share: bool,
    },
    Reject {
        id: i64,
        #[arg(long)]
        revision: i64,
    },
    Correct {
        id: i64,
        #[arg(long)]
        revision: i64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        criterion: Option<String>,
        #[arg(long)]
        new_scope: Option<String>,
    },
}

pub(super) fn source(
    paths: &Paths,
    store: &BridgeStore,
    room: &str,
    root: &str,
    key: &str,
) -> Result<Source> {
    if let Some(id) = key.strip_prefix("dream:") {
        let mut log = DreamLog::default();
        log.poll(paths);
        let dream = log
            .dreams(root)
            .into_iter()
            .find(|d| d["id"] == id && d["repo"] == root)
            .context("dream missing from this worktree")?;
        return Ok(Source {
            alias: key.into(),
            origin: format!("Dreamer suggestion {id}"),
            wording: dream["line"]
                .as_str()
                .context("dream has no wording")?
                .into(),
        });
    }
    store.conversion_source(room, key)
}

pub fn run(args: &Args) -> Result<()> {
    let paths = Paths::from_env();
    ensure!(scope::is_enabled(&paths.keep), "bridge is off");
    let (room, root) = scope::resolve_room_in(
        &paths.keep,
        &args.repo,
        Instant::now() + Duration::from_secs(2),
    )
    .context("no bridge room for this folder")?;
    let db = default_path(&paths.keep);
    let selected = args
        .scope
        .clone()
        .unwrap_or_else(|| charter::selected_scope(&paths.keep, &room));
    let reading = matches!(args.command, Command::List | Command::Show { .. });
    if matches!(args.command, Command::List) && !db.try_exists()? {
        println!("[]");
        return Ok(());
    }
    let store = if reading {
        BridgeStore::open_read_only(&db)?
    } else {
        BridgeStore::open(&db)?
    };
    let goal = match &args.command {
        Command::SelectRelease { version } => {
            charter::select(&store, &paths.keep, &room, root.as_ref(), version)?;
            goals_changed(&paths.keep, &room);
            println!(
                "{}",
                serde_json::to_string(&store.goals(
                    &room,
                    &format!("release-{version}"),
                    false
                )?)?
            );
            return Ok(());
        }
        Command::List => {
            println!(
                "{}",
                serde_json::to_string(&store.goals(&room, &selected, false)?)?
            );
            return Ok(());
        }
        Command::Show { id } => store.goal(&room, *id)?,
        Command::Declare { title, private } => store.propose_goal(
            &room,
            &Proposal {
                scope: &selected,
                title,
                actor: "Owner",
                origin: "Declared by owner",
                alias: &format!("owner:{}", uuid::Uuid::new_v4()),
                shared: !*private,
                candidate: false,
                criterion: "",
            },
        )?,
        Command::Convert {
            source: key,
            title,
            share,
        } => {
            let src = source(&paths, &store, &room, &root, key)?;
            store.propose_goal(
                &room,
                &Proposal {
                    scope: &selected,
                    title: title.as_deref().unwrap_or(&src.wording),
                    actor: "Owner",
                    origin: &src.origin,
                    alias: &src.alias,
                    shared: *share,
                    candidate: false,
                    criterion: "",
                },
            )?
        }
        Command::Confirm {
            id,
            revision,
            share,
        } => {
            let feedback = if *share {
                Feedback::Share
            } else {
                Feedback::Confirm
            };
            store.goal_feedback(&room, *id, *revision, feedback)?
        }
        Command::Reject { id, revision } => {
            store.goal_feedback(&room, *id, *revision, Feedback::Reject)?
        }
        Command::Correct {
            id,
            revision,
            title,
            criterion,
            new_scope,
        } => {
            ensure!(
                title.is_some() || criterion.is_some() || new_scope.is_some(),
                "provide a correction"
            );
            store.goal_feedback(
                &room,
                *id,
                *revision,
                Feedback::Correct {
                    title: title.as_deref(),
                    criterion: criterion.as_deref(),
                    scope: new_scope.as_deref(),
                },
            )?
        }
    };
    if !reading {
        goals_changed(&paths.keep, &room);
    }
    println!("{}", serde_json::to_string(&goal)?);
    Ok(())
}
