//! The MCP server on stdio, also when its store is not ready yet.
//!
//! A host gives a server a short time to answer `initialize` (Codex: 10 seconds unless it is told
//! otherwise) and drops one that does not. The store can need longer: another program, or this
//! one, is bringing it up to date after an upgrade, which takes minutes on a large store. So the
//! engine is made beside the protocol. When it is not there after a moment, the server answers
//! what needs no store (`initialize`, the tools, the resources), and a tool call waits a while and
//! then says in one line why there is no answer yet.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rmcp::model::*;
use rmcp::service::{RequestContext, RunningService};
use rmcp::{RoleServer, ServerHandler, ServiceExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;

use super::{opener_guard, server_info, server_resources, CsrServer, SUPPORTED_PROTOCOL_VERSIONS};
use crate::engine::Engine;

/// How long the engine may take before the server answers without it. An engine that cannot be
/// made says so within this time as a rule, and the host then sees a server that did not start.
const SOON: Duration = Duration::from_secs(2);
/// How long a call waits for the engine. Less than any host gives a tool (Codex: 60 seconds).
const CALL_WAIT: Duration = Duration::from_secs(20);

const NOT_READY: &str = "Self-Reflect is still preparing its store: another program is \
                         setting it up, or it is being upgraded. Nothing is lost. Try again \
                         in a few minutes.";

/// What a served engine leaves to be put away at the end.
pub struct ServerRun {
    pub(crate) background: Vec<tokio::task::JoinHandle<()>>,
    pub(crate) run_record_path: Option<PathBuf>,
}

impl ServerRun {
    fn end(self) {
        for handle in self.background {
            handle.abort();
        }
        if let Some(path) = self.run_record_path {
            crate::binary_identity::remove_run_record(&path);
        }
    }
}

/// How this process serves.
pub struct Start {
    /// fd 1, claimed for JSON-RPC by `main.rs` before any engine is made: `hnsw_rs` prints to
    /// fd 1, at an index rebuild and whenever the background loops or the watcher insert. What
    /// they print lands on stderr. `None` (not unix) serves on the process's own stdout.
    pub stdout: Option<crate::hooks::ClaimedStdout>,
    pub startup_identity: Option<crate::binary_identity::FileIdentity>,
    pub startup_exe_path: Option<PathBuf>,
    pub db_path: PathBuf,
    /// `--watch`: import new transcripts too, unless a daemon does.
    pub watch: bool,
}

impl Start {
    /// Make the engine and serve it until the host closes the connection.
    pub async fn serve(
        self,
        build: impl FnOnce() -> Result<Engine> + Send + 'static,
    ) -> Result<()> {
        let bridge = bridge_folder(&self.db_path);
        let (tell, ready) = watch::channel(None);
        let mut engine = tokio::spawn(make_ready(
            build,
            self.db_path,
            self.startup_identity,
            self.startup_exe_path,
            self.watch,
            tell,
        ));
        let mut run = None;
        if let Ok(done) = tokio::time::timeout(SOON, &mut engine).await {
            run = Some(done.context("the engine's start was stopped")??);
        }
        let serving = serve_stdio(LateServer { ready, bridge }, self.stdout);
        tokio::pin!(serving);
        let served = loop {
            tokio::select! {
                served = &mut serving => break served,
                done = &mut engine, if run.is_none() => {
                    run = Some(done.context("the engine's start was stopped")??);
                }
            }
        };
        match run {
            Some(run) => run.end(),
            None => {
                engine.abort();
                // An upgrade of the store that this process has begun is finished, although the
                // host is gone: a next start would have to begin it again.
                while crate::storage::setup::is_working() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
        served
    }
}

/// The engine, made off the async workers, then served through `tell`.
async fn make_ready(
    build: impl FnOnce() -> Result<Engine> + Send + 'static,
    db_path: PathBuf,
    startup_identity: Option<crate::binary_identity::FileIdentity>,
    startup_exe_path: Option<PathBuf>,
    watch: bool,
    tell: watch::Sender<Option<CsrServer>>,
) -> Result<ServerRun> {
    let engine = tokio::task::spawn_blocking(move || -> Result<Engine> {
        let engine = build()?;
        // Once, before the first request can read the assertions table.
        crate::storage::assertions::refresh_at_startup(engine.storage(), &db_path);
        Ok(engine)
    })
    .await
    .context("making the engine")??;
    let watcher = watch && !engine.is_proxied();
    if watch && !watcher {
        tracing::info!("daemon live: it imports transcripts, --watch not started");
    }
    let watcher = watcher.then(|| engine.start_watcher());
    let (server, mut run) = engine.into_server(startup_identity, startup_exe_path).await;
    run.background.extend(watcher);
    let _ = tell.send(Some(server));
    Ok(run)
}

async fn serve_stdio(
    server: LateServer,
    stdout: Option<crate::hooks::ClaimedStdout>,
) -> Result<()> {
    #[cfg(unix)]
    if let Some(claimed) = stdout {
        let service = serve_io(server, tokio::io::stdin(), claimed.into_async_writer()).await?;
        service.waiting().await?;
        return Ok(());
    }
    #[cfg(not(unix))]
    let _ = stdout;
    let (stdin, stdout) = rmcp::transport::io::stdio();
    let service = serve_io(server, stdin, stdout).await?;
    service.waiting().await?;
    Ok(())
}

/// Serve over a byte-stream pair, behind the guard for a client's first probe
/// (see [`CsrServer::serve_io`]).
pub(super) async fn serve_io<S, R, W>(
    server: S,
    read: R,
    write: W,
) -> Result<RunningService<RoleServer, S>>
where
    S: ServerHandler,
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let supported = server.supported_protocol_versions();
    let transport = opener_guard::LegacyOpenerGuard::new(
        rmcp::transport::async_rw::AsyncRwTransport::new_server(read, write),
        supported,
    );
    Ok(server.serve(transport).await?)
}

fn bridge_folder(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("csr-companion")
}

/// [`CsrServer`] as soon as there is one. Until then it answers for it.
#[derive(Clone)]
struct LateServer {
    ready: watch::Receiver<Option<CsrServer>>,
    bridge: PathBuf,
}

impl LateServer {
    /// The server, waited for. `None`: not ready in time.
    async fn server(&self) -> Option<CsrServer> {
        let mut ready = self.ready.clone();
        let made = async { ready.wait_for(Option::is_some).await.ok()?.clone() };
        tokio::time::timeout(CALL_WAIT, made).await.ok().flatten()
    }

    async fn needed(&self) -> Result<CsrServer, ErrorData> {
        let server = self.server().await;
        server.ok_or_else(|| ErrorData::internal_error(NOT_READY, None))
    }
}

impl ServerHandler for LateServer {
    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Borrowed(SUPPORTED_PROTOCOL_VERSIONS)
    }

    fn get_info(&self) -> ServerInfo {
        server_info()
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = CsrServer::router_for(&self.bridge).list_all();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(server_resources())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        match self.server().await {
            Some(server) => server.call_tool(request, context).await,
            None => Ok(CallToolResponse::Complete(CallToolResult::error(vec![
                ContentBlock::text(NOT_READY),
            ]))),
        }
    }

    async fn complete(
        &self,
        request: CompleteRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CompleteResult, ErrorData> {
        self.needed().await?.complete(request, context).await
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.needed().await?.read_resource(request, context).await
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        self.needed().await?.get_task(request, context).await
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.needed().await?.update_task(request, context).await
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.needed().await?.cancel_task(request, context).await
    }
}
