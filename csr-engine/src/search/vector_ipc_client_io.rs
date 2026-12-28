//! Unix client framing for the daemon's vector socket.

use super::{connect_by, read_by, write_by, Op, Reply, Response, VectorClient, MAX_FRAME};
use anyhow::{bail, Context, Result};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const SESSION_START_PING_TIMEOUT: Duration = Duration::from_millis(100);

impl VectorClient {
    pub(super) fn send_reply(&self, request: &[u8], deadline: Instant) -> Result<Reply> {
        let mut stream = self.write_request(request, deadline)?;
        let mut header = [0u8; 4];
        read_by(&mut stream, deadline, &mut header).context("reading reply")?;
        let size = u32::from_be_bytes(header) as usize;
        if size > MAX_FRAME {
            bail!("reply of {size} bytes exceeds the frame cap");
        }
        let mut body = vec![0; size];
        read_by(&mut stream, deadline, &mut body).context("reading reply")?;
        let response: Response = serde_json::from_slice(&body)?;
        response.for_database(&self.database)
    }

    /// Keep-warm counts a validated Ping on receipt. The hook needs no Pong.
    pub(crate) fn notify_session_start(&self) -> Result<()> {
        let deadline = Instant::now() + SESSION_START_PING_TIMEOUT;
        let request = self.encode(Op::Ping)?;
        self.write_request(&request, deadline)?;
        Ok(())
    }

    fn write_request(&self, request: &[u8], deadline: Instant) -> Result<UnixStream> {
        let mut stream = connect_by(&self.socket, deadline)
            .with_context(|| format!("connecting {}", self.socket.display()))?;
        let mut frame = Vec::with_capacity(4 + request.len());
        frame.extend_from_slice(&(request.len() as u32).to_be_bytes());
        frame.extend_from_slice(request);
        write_by(&mut stream, deadline, &frame).context("writing request")?;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::vector_ipc::{socket_path, Request, VERSION};
    use std::io::Read;
    use std::os::unix::net::UnixListener;

    #[test]
    fn session_start_writes_ping_without_waiting_for_pong() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let socket = socket_path(dir.path());
        std::fs::create_dir(socket.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(socket).unwrap();
        let client = VectorClient::for_database(&dir.path().join("csr-engine.db")).unwrap();

        // The server only accepts after the client returns, so it cannot send a Pong.
        client.notify_session_start().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let expected = client.encode(Op::Ping).unwrap();
        assert_eq!(u32::from_be_bytes(header) as usize, expected.len());
        let mut body = vec![0; expected.len()];
        stream.read_exact(&mut body).unwrap();
        let request: Request = serde_json::from_slice(&body).unwrap();
        assert_eq!(request.version, VERSION);
        assert_eq!(request.database, client.database);
        assert!(matches!(request.op, Op::Ping));
    }

    /// A socket that exists while the server still waits for the search lock takes
    /// connections that nobody serves: each client then waits out its whole limit.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_socket_appears_only_when_the_server_can_serve() {
        use crate::search::vector_ipc::{spawn_for_daemon, test_support::wait_accepting};
        use std::sync::{atomic::AtomicBool, atomic::Ordering, Arc};
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let index = crate::search::SearchEngine::new(16);
        let search = Arc::new(tokio::sync::RwLock::new(index));
        let shutdown = Arc::new(AtomicBool::new(false));
        let held = search.write().await;
        let server = spawn_for_daemon(
            Arc::new(crate::embeddings::EmbeddingEngine::new().unwrap()),
            search.clone(),
            &dir.path().join("csr-engine.db"),
            shutdown.clone(),
            Arc::new(tokio::sync::Notify::new()),
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!socket_path(dir.path()).exists(), "bound but not serving");
        drop(held);
        wait_accepting(dir.path(), &server).await;
        shutdown.store(true, Ordering::SeqCst);
        server.await.unwrap();
    }
}
