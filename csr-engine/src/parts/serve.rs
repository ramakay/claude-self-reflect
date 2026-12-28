//! One process holds the question models: the daemon, on its own small socket.
//!
//! An MCP server that works through the daemon reads the index itself and asks
//! here for the two things that need a model: the vectors of a question and the
//! scores of its pool. The models are loaded on the first question and let go
//! [`IDLE`] after the last one, so a machine where nobody searches holds none of
//! them. A server of such a daemon never loads a model and never fetches one:
//! without an answer from here the chunk search answers.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

use super::models::{self, Embedder, Loaded, Reranker};
use super::PartSettings;

/// The models go this long after the last question. With the check every
/// [`CHECK_EVERY`] their memory is back within a minute.
pub const IDLE: Duration = Duration::from_secs(45);
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// The longest one request may take: loading the models, and a full pool on a
/// machine without a GPU.
const PATIENCE: Duration = Duration::from_secs(40);
/// How long to wait for a daemon that may not be there.
const HELLO: Duration = Duration::from_millis(800);
/// Requests at work at once; the models take one at a time in any case.
const AT_ONCE: usize = 4;
/// A pool of long pieces is about 60 kB.
const MOST_BYTES: usize = 8 << 20;
const SOCKET: &str = "parts.sock";

/// The line a reply carries when the daemon did not answer.
pub const NO_ANSWER: &str =
    "Message search did not answer through the daemon, so this is the chunk search.";
/// The line said once while the daemon has no model files to answer with.
pub const NO_MODELS: &str = "Message search has no model files yet, so this is the chunk search.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ask {
    /// Whether the models are on this machine, and which re-ranker runs.
    State,
    Vectors {
        texts: Vec<String>,
    },
    Scores {
        question: String,
        texts: Vec<String>,
        /// The small model of a two-step search, not the big one.
        first: bool,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    State {
        ready: bool,
        ranker: String,
        two_steps: bool,
    },
    Vectors(Vec<Vec<f32>>),
    Scores(Vec<f32>),
    Failed(String),
}

pub fn socket_path(data_dir: &Path) -> PathBuf {
    crate::search::vector_ipc::socket_path(data_dir).with_file_name(SOCKET)
}

fn write_frame(stream: &mut UnixStream, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(
        bytes.len() <= MOST_BYTES,
        "a message of {} bytes",
        bytes.len()
    );
    stream.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
    stream.write_all(&bytes)?;
    Ok(())
}

fn read_frame<T: serde::de::DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    ensure!(len <= MOST_BYTES, "a message of {len} bytes");
    let mut bytes = vec![0u8; len];
    stream.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

// ---------------------------------------------------------------- daemon

/// Where the daemon's models come from. Tests put small stand-ins here.
#[derive(Clone, Copy)]
struct Source {
    ready: fn(&PartSettings) -> bool,
    loaded: fn(&PartSettings) -> Result<Loaded>,
    release: fn(Duration) -> bool,
}

const MODELS: Source = Source {
    ready: models::ready,
    loaded: models::loaded,
    release: models::release_if_idle,
};

fn answer(ask: Ask, data_dir: &Path, source: Source) -> Result<Answer> {
    // The model is the one the index holds vectors of. Before there is an index
    // no model is named, and so none is ready.
    let settings = PartSettings::for_questions(data_dir)?;
    let held = || -> Result<Loaded> {
        ensure!((source.ready)(&settings), "the models are not here");
        (source.loaded)(&settings)
    };
    Ok(match ask {
        Ask::State => {
            let (ranker, two_steps) = models::plan(&settings, models::gpu().is_ok());
            Answer::State {
                ready: (source.ready)(&settings),
                ranker,
                two_steps,
            }
        }
        Ask::Vectors { texts } => {
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            Answer::Vectors(held()?.embedder.questions(&texts)?)
        }
        Ask::Scores {
            question,
            texts,
            first,
        } => {
            let held = held()?;
            let model = if first { held.first } else { held.reranker };
            let model = model.context("no such re-ranker is set")?;
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            Answer::Scores(model.score(&question, &texts)?)
        }
    })
}

fn serve_one(mut stream: UnixStream, data_dir: &Path, source: Source) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let ask: Ask = read_frame(&mut stream)?;
    let reply = answer(ask, data_dir, source).unwrap_or_else(|error| {
        tracing::warn!("message parts, a request failed: {error:#}");
        Answer::Failed(format!("{error:#}"))
    });
    write_frame(&mut stream, &reply)
}

/// Answer on the socket until `shutdown`, and let idle models go.
pub fn spawn_for_daemon(
    data_dir: PathBuf,
    shutdown: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    serve(data_dir, shutdown, super::enabled(), MODELS)
}

fn serve(
    data_dir: PathBuf,
    shutdown: Arc<AtomicBool>,
    enabled: bool,
    source: Source,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if !enabled {
            return;
        }
        let dir = data_dir.clone();
        let bound = tokio::task::spawn_blocking(move || {
            crate::hooks::prompt_transport::BoundSocket::bind_named(&dir, SOCKET, "parts.lock")
        });
        let bound = match bound.await.map_err(std::io::Error::other).flatten() {
            Ok(bound) => bound,
            Err(error) => {
                tracing::warn!(%error, "the message-part socket is not available");
                return;
            }
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
        let mut check = tokio::time::interval(CHECK_EVERY);
        while !shutdown.load(Ordering::SeqCst) {
            tokio::select! {
                accepted = bound.listener.accept() => {
                    let Ok(stream) = accepted.and_then(|(stream, _)| stream.into_std()) else {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let Ok(slot) = Arc::clone(&slots).acquire_owned().await else {
                        return;
                    };
                    let data_dir = data_dir.clone();
                    tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        if let Err(error) = serve_one(stream, &data_dir, source) {
                            tracing::debug!("message parts, a caller left: {error:#}");
                        }
                    });
                }
                _ = check.tick() => {
                    // Not awaited: letting go waits for a load that runs, and
                    // the next caller must be heard meanwhile.
                    drop(tokio::task::spawn_blocking(move || (source.release)(IDLE)));
                }
                () = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
        }
        let _ = tokio::task::spawn_blocking(move || (source.release)(Duration::ZERO)).await;
    })
}

// ---------------------------------------------------------------- server side

/// The daemon's models, from an MCP server.
struct Remote {
    socket: PathBuf,
    first: bool,
}

impl Remote {
    fn call(&self, ask: &Ask, patience: Duration) -> Result<Answer> {
        let mut stream = UnixStream::connect(&self.socket)
            .with_context(|| format!("connect {}", self.socket.display()))?;
        stream.set_read_timeout(Some(patience))?;
        stream.set_write_timeout(Some(patience))?;
        write_frame(&mut stream, ask)?;
        match read_frame(&mut stream)? {
            Answer::Failed(why) => bail!("the daemon: {why}"),
            answer => Ok(answer),
        }
    }
}

impl Embedder for Remote {
    fn passages(&self, _: &[&str]) -> Result<Vec<Vec<f32>>> {
        bail!("only the builder embeds passages")
    }

    fn questions(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let texts = texts.iter().map(|text| (*text).to_owned()).collect();
        match self.call(&Ask::Vectors { texts }, PATIENCE)? {
            Answer::Vectors(vectors) => Ok(vectors),
            _ => bail!("the daemon answered something else"),
        }
    }
}

impl Reranker for Remote {
    fn score(&self, question: &str, texts: &[&str]) -> Result<Vec<f32>> {
        let ask = Ask::Scores {
            question: question.to_owned(),
            texts: texts.iter().map(|text| (*text).to_owned()).collect(),
            first: self.first,
        };
        match self.call(&ask, PATIENCE)? {
            Answer::Scores(scores) => Ok(scores),
            _ => bail!("the daemon answered something else"),
        }
    }
}

/// The models of the daemon that serves `data_dir`, for a server behind it.
/// On `Err` the chunk search answers, with the line, if one is given, in the
/// reply: an absent or older daemon is named each time, missing model files
/// once.
pub fn behind(
    data_dir: &Path,
    settings: &PartSettings,
) -> std::result::Result<Loaded, Option<&'static str>> {
    static SAID: AtomicBool = AtomicBool::new(false);
    let ask = |first| Remote {
        socket: socket_path(data_dir),
        first,
    };
    match ask(false).call(&Ask::State, HELLO) {
        Ok(Answer::State {
            ready: true,
            ranker,
            two_steps,
        }) => Ok(Loaded {
            embedder: Arc::new(ask(false)),
            first: two_steps.then(|| Arc::new(ask(true)) as Arc<dyn Reranker>),
            reranker: (!settings.reranker.is_empty())
                .then(|| Arc::new(ask(false)) as Arc<dyn Reranker>),
            ranker,
        }),
        Ok(Answer::State { .. }) => Err((!SAID.swap(true, Ordering::Relaxed)).then_some(NO_MODELS)),
        _ => Err(Some(NO_ANSWER)),
    }
}

#[cfg(test)]
#[path = "serve_tests.rs"]
mod tests;
