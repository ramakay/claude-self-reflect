use crate::bridge::goals::store::Goal;
use crate::companion::{
    bridge_view::BridgeSnapshot,
    handed::{Look, Row, Section, View},
};
use serde_json::{json, Value};

pub const ID: &str = "derived-goals";
pub const TITLE: &str = "Derived goals";

#[derive(Debug, Default)]
pub(crate) enum Mode {
    #[default]
    Browse,
    Actions,
    Sources,
    Edit,
}

#[derive(Debug)]
pub(crate) enum Edit {
    Declare,
    Correct(i64, i64),
    Check(i64, i64),
    Scope(i64, i64),
    Convert(String),
}

#[derive(Debug, Default)]
pub(crate) struct Screen {
    pub mode: Mode,
    pub selected: Option<i64>,
    pub target: Option<(i64, i64)>,
    pub action: usize,
    pub edit: Option<Edit>,
    pub text: String,
    pub sources: Vec<(String, String)>,
    pub source: usize,
    pub notice: String,
    #[cfg(feature = "rune-native")]
    pub answers: crate::companion::goal_yes::Answers,
}

/// What the goal's last receipt measured, line by line.
fn receipt(g: &Goal) -> Vec<String> {
    let Some(o) = &g.observation else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if o.replay.historical() {
        lines.push("Historical receipt · MiniLM 384 default".into());
    } else if g.status == crate::bridge::goals::receipt::Status::Unknown {
        lines.push(format!(
            "Last measured · {}",
            o.status_for(&g.criterion).words()
        ));
    }
    if g.criterion == crate::bridge::goals::derive::charter::SIZE_CHECK {
        lines.push(format!("Release size · {} bytes", o.bytes));
    } else {
        let r = &o.replay;
        lines.extend(
            [
                ("Default", r.default),
                ("10.1.5 control", r.baseline),
                ("Gemma 256", r.gemma256),
                ("Gemma 768", r.gemma768),
            ]
            .map(|(label, n)| format!("{label} · {n}/{}", r.total)),
        );
    }
    lines.push(format!("{} · {}", o.producer, &o.tip[..8]));
    lines
}

/// The goal's latest check for its own page: when it ran, and what it said.
#[cfg(feature = "rune-native")]
pub(crate) fn latest_check(g: &Goal) -> (Option<String>, Vec<String>) {
    let at = g.observation.as_ref().map(|o| {
        chrono::DateTime::parse_from_rfc3339(&o.completed).map_or_else(
            |_| o.completed.clone(),
            |t| {
                let here = t.with_timezone(&chrono::Local);
                here.format("%-d %b %Y, %H:%M").to_string()
            },
        )
    });
    let mut lines = Vec::new();
    if !g.reason.is_empty() && g.reason != crate::bridge::goals::store::NO_RECEIPT {
        lines.push(g.reason.clone());
    }
    lines.extend(receipt(g));
    if let Some(o) = &g.observation {
        lines.push(o.source.clone());
    }
    (at, lines)
}

pub(crate) fn summary(b: &BridgeSnapshot) -> Option<String> {
    b.room.as_ref()?;
    Some(match b.goals.as_deref() {
        None => "G Goals unavailable".into(),
        Some([]) => "G Goals · No goals yet".into(),
        Some([g, ..]) => {
            let label = if g.criterion == crate::bridge::goals::derive::charter::RETRIEVAL_CHECK {
                "Retrieval".into()
            } else {
                super::text::one_line(&g.title, 15)
            };
            let value = g
                .observation
                .as_ref()
                .filter(|_| {
                    g.status != crate::bridge::goals::receipt::Status::Unknown
                        && g.criterion == crate::bridge::goals::derive::charter::RETRIEVAL_CHECK
                })
                .map(|o| format!(" {}/{}", o.replay.default, o.replay.total))
                .unwrap_or_default();
            format!("G Goals · {label} {}{value}", g.status.words())
        }
    })
}

impl Screen {
    pub fn current<'a>(&self, goals: &'a [Goal]) -> Option<&'a Goal> {
        self.selected
            .and_then(|id| goals.iter().find(|g| g.id == id))
            .or(goals.first())
    }

    pub fn actions(&self, goal: Option<&Goal>) -> Vec<&'static str> {
        let mut actions = Vec::new();
        if let Some(g) = goal {
            actions.extend(["Confirm", "Correct", "Reject"]);
            if !g.shared {
                actions.push("Share with room");
            }
            actions.extend(["Edit check", "Change scope"]);
        }
        actions.extend(["Declare a goal", "Make goal from source"]);
        actions
    }

    pub fn item(&self, goals: Option<&[Goal]>) -> Value {
        let list = goals.unwrap_or_default();
        let selected = self.current(list);
        let mut lines = Vec::<String>::new();
        let heading = match self.mode {
            Mode::Browse => {
                if let Some(g) = selected {
                    lines.push(format!("This build · {}", g.status.words()));
                    if !g.reason.is_empty() {
                        lines.push(g.reason.clone());
                    }
                    lines.extend(receipt(g));
                    if let Some(o) = &g.observation {
                        lines.extend([o.completed.clone(), o.source.clone()]);
                    }
                    lines.push(g.origin.clone());
                    lines.push(if g.criterion.is_empty() {
                        "No acceptance rule".into()
                    } else {
                        g.criterion.clone()
                    });
                    lines.push(if g.shared {
                        "Shared with room".into()
                    } else {
                        "Local to this machine".into()
                    });
                    lines.push(format!(
                        "Goal {} · revision {} · {}",
                        g.id, g.revision, g.feedback
                    ));
                    g.title.clone()
                } else {
                    lines.push("Declare a goal".into());
                    if goals.is_some() {
                        "No goals yet"
                    } else {
                        "Goals unavailable"
                    }
                    .into()
                }
            }
            Mode::Actions => {
                let actions = self.actions(selected);
                for (i, action) in actions.iter().enumerate() {
                    lines.push(format!(
                        "{} {}",
                        if i == self.action { "›" } else { " " },
                        action
                    ));
                }
                "Goal actions".into()
            }
            Mode::Sources => {
                if let Some((key, title)) = self.sources.get(self.source) {
                    lines.extend([title.clone(), key.clone()]);
                } else {
                    lines.push("No eligible sources in this room".into());
                }
                "Make goal".into()
            }
            Mode::Edit => {
                lines.push(self.text.clone());
                if matches!(self.edit, Some(Edit::Declare)) {
                    lines.push("Save to the room".into());
                } else if matches!(self.edit, Some(Edit::Convert(_))) {
                    lines.push("Save locally".into());
                }
                match self.edit {
                    Some(Edit::Check(..)) => "Acceptance rule",
                    Some(Edit::Scope(..)) => "Goal scope",
                    _ => "Goal wording",
                }
                .into()
            }
        };
        if !self.notice.is_empty() {
            lines.push(self.notice.clone());
        }
        json!({"id":ID,"kind":"goals","line":format!("{:?}",self.mode),"heading":heading,"rows":lines})
    }
}

pub(crate) fn view(item: &Value) -> View {
    let rows = item["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|s| Row {
            label: None,
            text: s.into(),
        })
        .collect();
    View {
        kicker: String::new(),
        caption: "".into(),
        sections: vec![Section {
            heading: item["heading"].as_str().unwrap_or("No goals yet").into(),
            meta: String::new(),
            look: Look::Plain,
            rows,
        }],
    }
}
