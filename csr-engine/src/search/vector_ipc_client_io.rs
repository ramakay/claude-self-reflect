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
