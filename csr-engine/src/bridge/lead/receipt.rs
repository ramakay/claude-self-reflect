//! Who leads a room, since when and after whom, in the words the picture panel shows.
use crate::bridge::{
    lead::record,
    team::{LeadReceipt, TeamMember},
};
use std::path::Path;

pub(crate) fn native_receipt(
    keep: &Path,
    room: &str,
    session: &str,
    vendor: &str,
    model: &str,
    team: &[TeamMember],
) -> Option<LeadReceipt> {
    let r = record(keep, room).ok()??;
    if r.ended || r.lead.session != session || r.term == 0 {
        return None;
    }
    let name = if model.is_empty() {
        vendor.into()
    } else {
        format!("{vendor} ({model})")
    };
    let previous = (|| {
        let d = &r.announcement_data.as_ref()?["lead_move"];
        if d["term"].as_u64() != Some(r.term) || d["to_session"].as_str() != Some(session) {
            return None;
        }
        let prior = d["from_session"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != session)?;
        let old = team.iter().find(|m| m.session == prior)?;
        let transition = format!("{} → {vendor}", old.vendor());
        let line = r
            .announcement
            .strip_prefix("lead moved from ")
            .or_else(|| r.announcement.strip_prefix("Lead moved from "))?;
        let Some((a, b)) = line.split_once(" to ") else {
            return Some(transition);
        };
        let pct = |s: &str| {
            s.strip_suffix("% left)")
                .and_then(|s| s.rsplit(['(', ',', ' ']).next()?.parse::<u8>().ok())
                .filter(|x| *x <= 100)
        };
        let pair = pct(a).zip(b.split_once(" at ").and_then(|(s, _)| pct(s)));
        Some(if let Some((x, y)) = pair {
            format!("{} {x}% → {vendor} {y}% left", old.vendor())
        } else {
            transition
        })
    })();
    let worker = team
        .iter()
        .find(|m| m.role == "worker")
        .map(|m| m.vendor().to_owned());
    let election = r
        .election
        .as_ref()
        .filter(|e| e.at.is_finite() && e.at > 0.)
        .map(|e| {
            (
                e.at,
                r.automatic && e.reason.contains(" low on weekly quota"),
            )
        });
    Some((r.term, name, previous, worker, election))
}
