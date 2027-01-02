//! S12 part 2: the lease by vendor cache TTL (WP1). See DESIGN.md 5.

use std::path::Path;

use super::{
    identity,
    policy::{LeasePolicy, Policy},
    Provider,
};

#[cfg(test)]
#[path = "lease_tests.rs"]
mod lease_tests;

/// Prompt-cache retention class observed for a Claude session, or `Unknown`.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CacheClass {
    OneHour,
    FiveMin,
    #[default]
    Unknown,
}

/// Resolved headless-lead lease duration and the human-readable reason for its length.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lease {
    pub secs: f64,
    pub source: &'static str,
}

/// Pure lease length lookup from policy, vendor, and observed prompt-cache class.
#[allow(dead_code)]
pub(crate) fn length(policy: &Policy, provider: Provider, class: CacheClass) -> Lease {
    match provider {
        Provider::Claude => match class {
            CacheClass::OneHour => Lease {
                secs: policy.lease.claude_1h as f64,
                source: if policy.lease.claude_1h != LeasePolicy::DEFAULT_CLAUDE_1H {
                    "policy override (claude_1h)"
                } else {
                    "transcript: 1h cache"
                },
            },
            CacheClass::FiveMin => Lease {
                secs: policy.lease.claude_5m as f64,
                source: if policy.lease.claude_5m != LeasePolicy::DEFAULT_CLAUDE_5M {
                    "policy override (claude_5m)"
                } else {
                    "transcript: 5m cache"
                },
            },
            CacheClass::Unknown => Lease {
                secs: policy.lease.claude_5m as f64,
                source: if policy.lease.claude_5m != LeasePolicy::DEFAULT_CLAUDE_5M {
                    "policy override (claude_5m)"
                } else {
                    "default: claude 5m cache"
                },
            },
        },
        Provider::Codex => Lease {
            secs: policy.lease.codex as f64,
            source: if policy.lease.codex != LeasePolicy::DEFAULT_CODEX {
                "policy override (codex)"
            } else {
                "default: no published TTL"
            },
        },
        Provider::Pi => Lease {
            secs: 0.0,
            source: "Pi receiver only",
        },
        Provider::Agy => Lease {
            secs: policy.lease.agy as f64,
            source: if policy.lease.agy != LeasePolicy::DEFAULT_AGY {
                "policy override (agy)"
            } else {
                "default: no published TTL"
            },
        },
    }
}

/// Read the Claude session's transcript tail for the newest non-zero cache creation split.
#[allow(dead_code)]
pub(crate) fn claude_cache_class(keep: &Path, session: &str) -> CacheClass {
    identity::transcript_facts_now(keep, session).cache_class
}
