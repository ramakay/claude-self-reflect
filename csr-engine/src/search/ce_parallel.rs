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

#[cfg(test)]
mod tests {
    use super::run;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    };

    #[test]
    fn order_boundaries_and_lanes_0_to_40() {
        let main_id = std::thread::current().id();
        let pool: Vec<String> = (0..40).map(|i| i.to_string()).collect();
        for batch in [1, 2, 3, 4, 7, 16] {
            for n in 0..40 {
                let units: Vec<&str> = pool[..n].iter().map(String::as_str).collect();
                let (l0, l1) = (AtomicUsize::new(0), AtomicUsize::new(0));
                let chunks = Mutex::new(Vec::new());
                let got = run(&units, batch, |lane, c| {
                    if lane == 0 {
                        assert_eq!(std::thread::current().id(), main_id);
                    }
                    (if lane == 0 { &l0 } else { &l1 }).fetch_add(1, Ordering::Relaxed);
                    chunks
                        .lock()
                        .unwrap()
                        .push((c[0].parse::<usize>().unwrap(), c.len()));
                    Ok(c.iter().map(|s| s.parse::<f32>().unwrap()).collect())
                })
                .unwrap();
                let exp: Vec<f32> = (0..n).map(|i| i as f32).collect();
                assert_eq!(got, exp, "n={n} batch={batch}");
                let mut seen = chunks.into_inner().unwrap();
                seen.sort_by_key(|&(start, _)| start);
                let exp_c: Vec<(usize, usize)> = (0..n)
                    .step_by(batch)
                    .map(|s| (s, (n - s).min(batch)))
                    .collect();
                assert_eq!(seen, exp_c, "chunks n={n} batch={batch}");
                let batches = n.div_ceil(batch);
                assert_eq!(
                    l0.load(Ordering::Relaxed),
                    if batches <= 1 {
                        batches
                    } else {
                        batches.div_ceil(2)
                    }
                );
                assert_eq!(
                    l1.load(Ordering::Relaxed),
                    batches.saturating_sub(batches.div_ceil(2))
                );
            }
        }
    }

    #[test]
    fn errors_join_and_bad_lengths() {
        assert!(run(&["a"], 0, |_, _| Ok(vec![0.0])).is_err());
        let u = ["0", "1", "2", "3"];
        let joined = AtomicBool::new(false);
        let err = run(&u, 2, |lane, c| {
            if lane == 0 {
                anyhow::bail!("lane 0 fail")
            }
            std::thread::yield_now();
            joined.store(true, Ordering::SeqCst);
            Ok(vec![0.0; c.len()])
        });
        assert!(err.is_err() && joined.load(Ordering::SeqCst));
        assert!(run(&u, 2, |lane, c| if lane == 1 {
            anyhow::bail!("lane 1 fail")
        } else {
            Ok(vec![0.0; c.len()])
        })
        .is_err());
        assert!(run(&u, 2, |lane, c| Ok(vec![
            0.0;
            if lane == 0 {
                c.len() - 1
            } else {
                c.len()
            }
        ]))
        .is_err());
        assert!(run(&u, 2, |lane, c| Ok(vec![
            0.0;
            if lane == 1 {
                c.len() + 1
            } else {
                c.len()
            }
        ]))
        .is_err());
    }
}
