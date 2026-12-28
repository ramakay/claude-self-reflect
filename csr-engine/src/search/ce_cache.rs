use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 256;
const DEFAULT_TTL: Duration = Duration::from_secs(60);

struct Entry {
    scores: Vec<f32>,
    at: Instant,
    seq: u64,
}

#[derive(Default)]
struct State {
    map: HashMap<[u8; 32], Entry>,
    seq: u64,
}

pub struct BatchCache {
    state: Mutex<State>,
    ttl: Duration,
}

impl Default for BatchCache {
    fn default() -> Self {
        Self::with_ttl(DEFAULT_TTL)
    }
}

impl BatchCache {
    pub fn new() -> Self {
        Self::default()
    }
    fn with_ttl(ttl: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            ttl,
        }
    }

    pub fn score<E>(
        &self,
        query: &str,
        units: &[&str],
        compute: impl FnOnce() -> Result<Vec<f32>, E>,
    ) -> Result<Vec<f32>, E> {
        let key = digest(query, units);
        let now = Instant::now();
        {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let s = &mut *g;
            if let Some(e) = s.map.get_mut(&key) {
                if now.saturating_duration_since(e.at) < self.ttl {
                    s.seq += 1;
                    e.seq = s.seq;
                    return Ok(e.scores.clone());
                }
            }
            s.map.remove(&key);
        }
        let scores = compute()?;
        if scores.len() == units.len() && scores.iter().all(|v| v.is_finite()) {
            let at = Instant::now();
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let s = &mut *g;
            if s.map.len() >= MAX_ENTRIES && !s.map.contains_key(&key) {
                s.map
                    .retain(|_, e| at.saturating_duration_since(e.at) < self.ttl);
                if s.map.len() >= MAX_ENTRIES {
                    let old = s.map.iter().min_by_key(|(_, e)| e.seq).map(|(&k, _)| k);
                    if let Some(k) = old {
                        s.map.remove(&k);
                    }
                }
            }
            s.seq += 1;
            let seq = s.seq;
            s.map.insert(
                key,
                Entry {
                    scores: scores.clone(),
                    at,
                    seq,
                },
            );
        }
        Ok(scores)
    }
}

fn digest(query: &str, units: &[&str]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&(query.len() as u64).to_le_bytes());
    h.update(query.as_bytes());
    h.update(&(units.len() as u64).to_le_bytes());
    for u in units {
        h.update(&(u.len() as u64).to_le_bytes());
        h.update(u.as_bytes());
    }
    *h.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn order_framing_and_validation() {
        assert_ne!(digest("ab", &["c"]), digest("a", &["bc"]));
        assert_ne!(digest("q", &["ab", "c"]), digest("q", &["a", "bc"]));
        assert_ne!(digest("q", &["a", "b"]), digest("q", &["b", "a"]));
        let c = BatchCache::default();
        let mut calls = 0;
        assert_eq!(
            c.score::<()>("q", &["a", "b"], || {
                calls += 1;
                Ok(vec![1.0, 2.0])
            })
            .unwrap(),
            vec![1.0, 2.0]
        );
        assert_eq!(
            c.score::<()>("q", &["a", "b"], || {
                calls += 1;
                Ok(vec![9.0, 9.0])
            })
            .unwrap(),
            vec![1.0, 2.0]
        );
        assert_eq!(
            c.score::<()>("q", &["b", "a"], || {
                calls += 1;
                Ok(vec![2.0, 1.0])
            })
            .unwrap(),
            vec![2.0, 1.0]
        );
        assert_eq!(calls, 2);
        assert!(c.score("q", &["x"], || Err("fail")).is_err());
        let _ = c.score::<()>("q", &["x"], || Ok(vec![f32::NAN]));
        let _ = c.score::<()>("q", &["x"], || Ok(vec![f32::INFINITY]));
        let _ = c.score::<()>("q", &["x"], || Ok(vec![1.0, 2.0]));
        assert_eq!(
            c.score::<()>("q", &["x"], || Ok(vec![0.5])).unwrap(),
            vec![0.5]
        );
        for i in 0..270 {
            let _ = c.score::<()>(&i.to_string(), &["u"], || Ok(vec![i as f32]));
        }
        assert_eq!(c.state.lock().unwrap().map.len(), MAX_ENTRIES);
    }

    #[test]
    fn expiration_poison_and_concurrency() {
        let c = BatchCache::with_ttl(Duration::from_millis(20));
        assert_eq!(
            c.score::<()>("q", &["a"], || Ok(vec![1.0])).unwrap(),
            vec![1.0]
        );
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            c.score::<()>("q", &["a"], || Ok(vec![2.0])).unwrap(),
            vec![2.0]
        );
        let p = Arc::new(BatchCache::default());
        let p2 = Arc::clone(&p);
        assert!(thread::spawn(move || {
            let _g = p2.state.lock().unwrap();
            panic!();
        })
        .join()
        .is_err());
        assert!(p.state.is_poisoned());
        assert_eq!(
            p.score::<()>("q", &["a"], || Ok(vec![3.0])).unwrap(),
            vec![3.0]
        );
        assert_eq!(
            p.score::<()>("q", &["a"], || Ok(vec![9.0])).unwrap(),
            vec![3.0]
        );
        let bar = Arc::new(Barrier::new(2));
        let (p3, b2) = (Arc::clone(&p), Arc::clone(&bar));
        let t = thread::spawn(move || {
            p3.score::<()>("c1", &["u"], || {
                b2.wait();
                Ok(vec![4.0])
            })
        });
        assert_eq!(
            p.score::<()>("c2", &["u"], || {
                bar.wait();
                Ok(vec![5.0])
            })
            .unwrap(),
            vec![5.0]
        );
        assert_eq!(t.join().unwrap().unwrap(), vec![4.0]);
    }
}
