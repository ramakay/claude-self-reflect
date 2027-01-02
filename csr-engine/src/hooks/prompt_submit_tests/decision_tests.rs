/// Restore the process policy even when an assertion fails.
pub(super) struct Policy(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl Policy {
    /// Search and selection only. The send gate is off here: it has its own
    /// tests in `send_gate_tests`.
    pub(super) fn content_only() -> Self {
        Self::set(&[
            ("CSR_NO_ANTI_PATTERNS", "1"),
            ("CSR_NO_GRAPH_SLICES", "1"),
            ("CSR_SEARCH_MODE", "vector"),
            (crate::injection::send_gate::OFF_SWITCH, "1"),
        ])
    }

    pub(super) fn set(vars: &[(&'static str, &str)]) -> Self {
        let mut saved = Vec::new();
        for &(name, value) in vars {
            saved.push((name, std::env::var_os(name)));
            std::env::set_var(name, value);
        }
        Self(saved)
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        for (name, value) in &self.0 {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}
