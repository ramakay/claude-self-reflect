use anyhow::{anyhow, ensure};
use std::thread::{self, Builder};

pub(super) fn run(
    units: &[&str],
    batch: usize,
    score: impl Fn(usize, &[&str]) -> anyhow::Result<Vec<f32>> + Sync,
) -> anyhow::Result<Vec<f32>> {
    ensure!(batch > 0, "batch must be > 0");
    let eval = |lane: usize, slice: &[&str]| -> anyhow::Result<Vec<f32>> {
        let mut out = Vec::with_capacity(slice.len());
        for chunk in slice.chunks(batch) {
            let part = score(lane, chunk)?;
            ensure!(
                part.len() == chunk.len(),
                "lane {lane}: len {} != {}",
                part.len(),
                chunk.len()
            );
            out.extend(part);
        }
        Ok(out)
    };
    let batches = units.len().div_ceil(batch);
    if batches <= 1 {
        return eval(0, units);
    }
    let (left, right) = units.split_at(batches.div_ceil(2) * batch);
    thread::scope(|s| {
        match Builder::new()
            .name("ce-lane-1".into())
            .spawn_scoped(s, || eval(1, right))
        {
            Ok(h) => {
                let r0 = eval(0, left);
                let r1 = h.join().map_err(|_| anyhow!("lane 1 panicked"));
                let mut out = r0?;
                out.extend(r1??);
                Ok(out)
            }
            Err(_) => eval(0, units),
        }
    })
}
