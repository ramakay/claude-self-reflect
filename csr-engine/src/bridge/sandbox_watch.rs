//! Advisory-only telemetry from agy's supervised stream.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use serde_json::Value;

use super::{run_state, sanitize, scope};

#[derive(Default)]
pub(super) struct SandboxWatch {
    active: HashMap<u64, (String, bool)>,
    reported: HashSet<String>,
    complete: Vec<(u64, String, bool)>,
}

impl SandboxWatch {
    pub(super) fn observe(&mut self, event: &Value) {
        let Some(step) = event.get("step_update") else {
            return;
        };
        let Some(index) = step["step_index"].as_u64() else {
            return;
        };
        let tool = step["tool_name"]
            .as_str()
            .or_else(|| step["tool_info"]["name"].as_str());
        // PreToolUse has toolCall.args. The supervisor sees the corresponding
        // stream step under tool_info.parameters and waits for its completion.
        let args = &step["tool_info"]["parameters"];
        let command = (tool == Some("run_command") && args["BypassSandbox"] == true)
            .then(|| {
                args["CommandLine"]
                    .as_str()
                    .or_else(|| args["command"].as_str())
            })
            .flatten();
        match step["state"].as_str() {
            Some("ACTIVE") => {
                if let Some(command) = command {
                    let outside = super::guard::check_seat_sandbox_bypass(command).is_err();
                    self.active
                        .insert(index, (command_prefix(command), outside));
                }
            }
            Some("DONE") => {
                let prior = self.active.remove(&index);
                if !step["tool_info"]["error"].is_null() || args["BypassSandbox"] == false {
                    return;
                }
                if let Some((prefix, outside)) = command
                    .map(|cmd| {
                        (
                            command_prefix(cmd),
                            super::guard::check_seat_sandbox_bypass(cmd).is_err(),
                        )
                    })
                    .or(prior)
                {
                    self.complete.push((index, prefix, outside));
                }
            }
            Some("ERROR" | "CANCELLED") => {
                self.active.remove(&index);
            }
            _ => {}
        }
    }

    pub(super) fn flush(&mut self, keep: &Path, run_id: &str) {
        if self.complete.is_empty() {
            return;
        }
        if !scope::is_enabled(keep) {
            self.complete.clear();
            self.active.clear();
            return;
        }
        for (step, prefix, outside) in self.complete.drain(..) {
            let key = blake3::hash(prefix.as_bytes()).to_hex().to_string();
            if self.reported.contains(&key) {
                continue;
            }
            match run_state::update(keep, run_id, |run| {
                if !run.sandbox_bypasses.contains(&key) {
                    run_state::emit_sandbox_bypass(keep, run, step, &prefix, &key)?;
                    run.sandbox_bypasses.insert(key.clone());
                }
                if run.seat && outside {
                    run.unguarded = true;
                    let reason =
                        format!("unguarded: seat sandbox bypass outside allow-list: {prefix}");
                    if run
                        .guard_incident
                        .as_ref()
                        .is_none_or(|i| i.reason != reason)
                    {
                        run.guard_incident = Some(run_state::GuardIncident {
                            reason,
                            published: false,
                        });
                    }
                    super::guard::publish_incident(keep, run);
                }
                Ok(())
            }) {
                Ok(()) => {
                    self.reported.insert(key);
                }
                Err(e) => eprintln!("bridge: sandbox bypass watch for {run_id}: {e:#}"),
            }
        }
    }
}

fn command_prefix(command: &str) -> String {
    const PREFIX_CHARS: usize = 120;
    sanitize::sanitize_summary_bounded(command, PREFIX_CHARS * 4)
        .map(|(clean, _)| clean.chars().take(PREFIX_CHARS).collect())
        .unwrap_or_else(|_| "[command withheld]".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops1_command_prefix_is_redacted_before_unicode_truncation() {
        let long_command = "🦀".repeat(140);
        assert_eq!(command_prefix(&long_command), "🦀".repeat(120));
        let command = format!("{} <private>withhold this</private>", "a".repeat(105));
        assert!(!command_prefix(&command).contains("withhold"));
    }
}
