const DOMAIN_PREFIX: &[u8] = b"csr-prompt-suppression-trial-v1\0";
const STALE_AGE_DAYS: u32 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assignment {
    pub suppress: bool,
    pub chunk: usize,
    pub graph: usize,
    pub fresh: usize,
    pub stale: usize,
    pub unknown: usize,
}

fn is_unset_key(secret: &[u8; 32]) -> bool {
    secret.iter().fold(0u8, |acc, &b| acc | b) == 0
}

fn should_suppress(secret: &[u8; 32], session: &str) -> bool {
    let mut hasher = blake3::Hasher::new_keyed(secret);
    hasher.update(DOMAIN_PREFIX);
    hasher.update(session.as_bytes());
    let digest = hasher.finalize();
    (digest.as_bytes()[0] & 1) == 1
}

/// Count only reflections by age. Missing timestamps never count as fresh.
pub fn assign(
    secret: &[u8; 32],
    session: &str,
    types: &[(&str, Option<u32>)],
) -> Option<Assignment> {
    if session.trim().is_empty() || is_unset_key(secret) {
        return None;
    }
    let mut a = Assignment {
        suppress: should_suppress(secret, session),
        chunk: 0,
        graph: 0,
        fresh: 0,
        stale: 0,
        unknown: 0,
    };
    for &(kind, days) in types {
        match (kind, days) {
            ("chunk", _) => a.chunk += 1,
            ("code_graph", _) => a.graph += 1,
            ("reflection", Some(n)) if n > STALE_AGE_DAYS => a.stale += 1,
            ("reflection", Some(_)) => a.fresh += 1,
            ("reflection", None) => a.unknown += 1,
            _ => return None, // protect mixed prompts, e.g. warnings and pickup
        }
    }
    (!types.is_empty()).then_some(a)
}
