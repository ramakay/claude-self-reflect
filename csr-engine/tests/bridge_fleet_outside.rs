//! Regression test for `Outside::bridge_enabled` default implementation:
//! an existing `Outside` implementation that overrides only `fleet_snapshot`
//! must inherit the real `scope::is_enabled` check instead of hardcoded `false`.

use async_trait::async_trait;
use csr_engine::bridge::{item::Provider, scope};
use csr_engine::companion::{
    app::{dreamer::outside::Outside, pace::Keep},
    lease::Step,
    paths::Paths,
    retire,
};
use std::collections::HashSet;
use std::sync::Arc;

struct FleetOnlyOutside;

#[async_trait]
impl Outside for FleetOnlyOutside {
    async fn lease(&self, _session: &str, _step: Step, _busy: bool, _now: f64) -> bool {
        true
    }
    async fn brief(&self, _cwd: &str, _session: &str, _now: f64) -> Option<String> {
        Some(String::new())
    }
    async fn fleet_snapshot(&self, _cwd: &str, _session: &str, _now: f64) -> Option<String> {
        Some(
            "Lead: claude s1\nLanes (live 0/4):\n- neon (agy, model=m): 0/1 live\nRuns:\n- (none)"
                .into(),
        )
    }
    fn keep(&self) -> Keep {
        Arc::new(|_, _| Box::pin(async {}))
    }
    async fn dream_log(&self) -> Option<String> {
        Some(String::new())
    }
    async fn missing_commits(&self, _cwd: &str, _commits: &[String]) -> HashSet<String> {
        HashSet::new()
    }
    fn no_ysk_brief(&self) -> bool {
        false
    }
    async fn quiet_threads(&self, _session: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    async fn retire_threads(
        &self,
        _session: &str,
        _answers: &serde_json::Value,
        _now: f64,
    ) -> retire::Retired {
        retire::Retired::default()
    }
}

#[test]
fn outside_default_bridge_enabled_uses_real_scope_check() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_path_buf());
    std::fs::create_dir_all(&paths.keep).unwrap();
    std::env::set_var("HOME", tmp.path());
    std::env::remove_var("CSR_NO_BRIDGE");

    let outside = FleetOnlyOutside;
    assert!(!outside.bridge_enabled(), "bridge off before opt-in");

    scope::set_enabled(&paths.keep, true, "test", &[Provider::Claude]).unwrap();
    assert!(
        outside.bridge_enabled(),
        "Outside overriding only fleet_snapshot must inherit real scope::is_enabled (true when bridge is on)"
    );

    scope::set_enabled(&paths.keep, false, "test", &[Provider::Claude]).unwrap();
    assert!(
        !outside.bridge_enabled(),
        "default bridge_enabled must turn false immediately when bridge.json flips off"
    );
}
