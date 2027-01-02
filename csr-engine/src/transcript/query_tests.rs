use super::*;
use crate::transcript::{self, TranscriptRequest, ViewKind};
use std::io::Write;

fn base_req(view: ViewKind, session: &str) -> TranscriptRequest {
    TranscriptRequest {
        session: session.to_string(),
        view,
        ..Default::default()
    }
}

fn slice_req(path: &std::path::Path) -> TranscriptRequest {
    let mut req = base_req(ViewKind::Slice, &path.to_string_lossy());
    req.turns = Some((1, None));
    req
}

/// The number after `name=` in `hint`.
fn hint_number(hint: &str, name: &str) -> Option<usize> {
    let rest = hint.split(&format!("{name}=")).nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[path = "query_tests/slice_tests.rs"]
mod slice_tests;

#[path = "query_tests/slice_page_tests.rs"]
mod slice_page_tests;
