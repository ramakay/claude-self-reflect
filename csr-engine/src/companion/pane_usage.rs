use super::super::{api_credit, faults, paths::Paths};
use serde_json::Value;

const FAULT_REFRESH: f64 = 60.;

/// The slow Usage inputs, refreshed before building the pane's composition.
#[derive(Default)]
pub(super) struct Usage {
    credit: Option<(f64, api_credit::Usage)>,
    faults_at: Option<f64>,
    fault_lines: Vec<String>,
}

impl Usage {
    pub(super) fn next_fault_refresh(&self) -> Option<f64> {
        self.faults_at.map(|at| at + FAULT_REFRESH)
    }

    pub(super) fn refresh(&mut self, paths: &Paths, data: &mut Value, now: f64) -> &[String] {
        if self
            .credit
            .as_ref()
            .is_none_or(|(at, _)| now - at >= 30. || now < *at)
        {
            let dir = api_credit::dir(&paths.home, std::env::var_os("API_LANES_HOME"));
            self.credit = Some((now, api_credit::read_live(&dir, &paths.home, now)));
        }
        if let Some((_, usage)) = &self.credit {
            usage.write_into(data);
        }
        if self.next_fault_refresh().is_none_or(|at| now >= at) {
            let logs = paths.home.join(".claude-self-reflect/logs");
            self.fault_lines = faults::read(&paths.keep, &logs, now)
                .iter()
                .map(faults::Fault::needs_you_line)
                .collect();
            self.faults_at = Some(now);
        }
        &self.fault_lines
    }
}
