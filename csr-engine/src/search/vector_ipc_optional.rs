//! Vector lookups a page can do without.
//!
//! The MCP layer drops a finished page for keyword answers when
//! [`VectorProxy::failures`] moved during the call. A lookup that only feeds an
//! extra block must not have that power, so the ones here try once, stop at the
//! caller's deadline and leave the daemon's state alone.
use super::*;

impl VectorProxy {
    /// [`Self::search_chunks`] with one attempt that ends at `deadline`. A
    /// failure is only this call's: it is not counted and does not mark the
    /// daemon down.
    fn search_chunks_once(
        &self,
        vector: &[f32],
        limit: usize,
        min_score: f32,
        deadline: Instant,
    ) -> Result<Vec<SearchResult>> {
        let op = Op::SearchChunks {
            vector: vector.to_vec(),
            limit,
            min_score,
            allowed: None,
        };
        let reply = off_worker(|| {
            let request = self.client.encode(op)?;
            self.client.send(&request, deadline)
        })?;
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Self::hits(Some(reply)))
    }
}

impl SearchEngine {
    /// [`Self::search_chunks`] for a block the page can do without: an error
    /// instead of an empty answer when a daemon serves this process and does not
    /// reply by `deadline`.
    pub(crate) fn search_chunks_once(
        &self,
        vector: &[f32],
        limit: usize,
        min_score: f32,
        deadline: Instant,
    ) -> Result<Vec<SearchResult>> {
        match &self.proxy {
            Some(proxy) => proxy.search_chunks_once(vector, limit, min_score, deadline),
            None => Ok(self.search_chunks(vector, limit, min_score)),
        }
    }
}
