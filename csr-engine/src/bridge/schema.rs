use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Named<T> = BTreeMap<String, T>;
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: u32,
    pub defaults: Defaults,
    pub safety: Safety,
    #[serde(default)]
    pub gates: Named<Gate>,
    #[serde(default)]
    pub builders: Named<Builder>,
    #[serde(default)]
    pub kits: Named<Kit>,
    pub lanes: Named<Lane>,
    #[serde(default)]
    pub recipes: Named<Recipe>,
    /// Where an API lane finds its key when the Keychain has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<Api>,
}
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Api {
    pub api_key_env_file: Option<String>,
    pub api_key_var: Option<String>,
}
/// Which meter a Claude lane bills: the subscription or the API key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Billing {
    #[default]
    Plan,
    Api,
}
fn plan(b: &Billing) -> bool {
    *b == Billing::Plan
}
/// An unset `model`: a plan lane must name one; an API lane gets the default.
fn no_model() -> Model {
    Model::Literal(String::new())
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    pub timezone: String,
    pub watch_poll_secs: u64,
    #[serde(default = "auto_handoff_default")]
    pub auto_handoff: bool,
    #[serde(default = "auto_handoff_margin")]
    pub auto_handoff_margin_pct: f64,
}

fn auto_handoff_default() -> bool {
    true
}

pub(super) fn auto_handoff_margin() -> f64 {
    5.
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Safety {
    pub forbid_args: Vec<String>,
    pub forbid_grants: Vec<String>,
    pub deny: Vec<Deny>,
    pub agy_workdir_without_env: bool,
    pub one_implementer_per_worktree: bool,
    pub stop_only_own_pid: bool,
    pub max_live_runs: usize,
    #[serde(default)]
    pub loop_guard: LoopLimits,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoopLimits {
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub repeated_lines: usize,
}

impl Default for LoopLimits {
    fn default() -> Self {
        Self {
            output_tokens: 32_000,
            input_tokens: 150_000,
            repeated_lines: 20,
        }
    }
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Deny {
    Contains {
        argv_contains: String,
    },
    Prefix {
        argv_prefix: Vec<String>,
        unless_arg_prefix: Option<String>,
    },
    Env {
        env_assign: String,
    },
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Gate {
    Command {
        argv: Vec<String>,
        block_exit: i32,
        unknown_exit: i32,
        on_unknown: Unknown,
        when: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_left_pct: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
    },
    Reading {
        group: String,
        window: String,
        min_left_pct: f64,
        max_age_secs: u64,
    },
    BuilderFree {
        builder: String,
        min_free_gb: u64,
    },
    /// The API credit left by the api-lanes ledger, less the caps of running API workers.
    Credit {
        #[serde(default = "five_usd")]
        min_left_usd: f64,
    },
}
fn five_usd() -> f64 {
    5.
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Unknown {
    Warn,
    Block,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Builder {
    pub host: String,
    pub fallback_host: Option<String>,
    pub remote_root: String,
    pub sync: Vec<String>,
    pub slot: Vec<String>,
    #[serde(default)]
    pub slot_env: Named<String>,
    pub commit_repo: String,
    pub commit_branch_prefix: String,
    pub release_dir: String,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Kit {
    pub rules: String,
    pub studio: String,
    pub kickoff: String,
}
#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Agy,
    Claude,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Model {
    Literal(String),
    Resolve { resolve: Vec<String> },
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lane {
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<super::routing::Job>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_class: Option<super::routing::HelperClass>,
    #[serde(default)]
    pub allow_unguarded: bool,
    pub binary: String,
    #[serde(default = "no_model")]
    pub model: Model,
    #[serde(default, skip_serializing_if = "plan")]
    pub billing: Billing,
    /// Most one run of an API lane may spend (`--max-budget-usd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_usd: Option<f64>,
    /// The advisor model of an API lane; `"none"` turns it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_var: Option<String>,
    pub effort: Option<String>,
    pub sandbox: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env_unset: Vec<String>,
    pub gates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<f64>,
    #[serde(default)]
    pub builder: Option<String>,
    pub kit: String,
    pub max_live: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_guard: Option<LoopLimits>,
    #[serde(default)]
    pub grants: Grants,
}
#[derive(Default, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Grants {
    pub mcp: Vec<String>,
    pub command: Vec<String>,
    pub read_file: Vec<String>,
    pub write_file: Vec<String>,
    pub read_url: Vec<String>,
}
impl Grants {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        [
            ("mcp", &self.mcp),
            ("command", &self.command),
            ("read_file", &self.read_file),
            ("write_file", &self.write_file),
            ("read_url", &self.read_url),
        ]
        .into_iter()
        .flat_map(|(kind, items)| items.iter().map(move |s| (kind, s.as_str())))
    }
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    #[serde(default)]
    pub known_red: Vec<String>,
    pub from_builder: String,
    pub artifact: String,
    pub verify_sha256: String,
    pub verify_embedded_sha: bool,
    pub backup_dir: String,
    pub backup_name: String,
    pub codesign_identity: String,
    pub codesign_id: String,
    pub mode: String,
    pub target: String,
    pub restart: Vec<String>,
    pub wait_reload: Reload,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reload {
    pub process: String,
    pub timeout_secs: u64,
}
