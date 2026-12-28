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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payloads() {
        let types = [
            ("reflection", Some(21)),
            ("reflection", Some(22)),
            ("chunk", None),
            ("code_graph", None),
            ("reflection", None),
        ];
        let a = assign(&[3; 32], "s", &types).unwrap();
        assert_eq!(
            (a.chunk, a.graph, a.fresh, a.stale, a.unknown),
            (1, 1, 1, 1, 1)
        );
        assert_eq!(
            a.suppress,
            assign(&[3; 32], "s", &types[..1]).unwrap().suppress
        );
        assert!(assign(&[0; 32], "s", &types).is_none());
        assert!(assign(&[3; 32], "s", &[("chunk", None), ("anti_pattern", None)]).is_none());
        assert!(assign(&[3; 32], "", &types).is_none());
        assert!(assign(&[3; 32], "s", &[]).is_none());
    }
    #[test]
    fn balance() {
        let n = (0..4096)
            .filter(|i| {
                assign(&[7; 32], &i.to_string(), &[("chunk", None)])
                    .unwrap()
                    .suppress
            })
            .count();
        assert!((1900..2200).contains(&n));
    }
}
