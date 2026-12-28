use super::{
    array,
    db::Db,
    num,
    paths::{epoch, Paths},
    render::text::*,
    send, string,
};
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub fn where_it_stands(text: &str) -> String {
    let mut sentences = vec![];
    let mut at = 0;
    for (i, c) in text.char_indices() {
        if c.is_whitespace()
            && i > 0
            && text[..i].ends_with(['.', '!', '?'])
            && text[i..]
                .trim_start()
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase() || c == '`')
        {
            sentences.push(text[at..i].trim());
            at = i;
        }
    }
    sentences.push(text[at..].trim());
    let re = regex::Regex::new(r"(?i)\b(?:stands?|stood|standing)\b").unwrap();
    let first = sentences
        .iter()
        .rposition(|s| re.is_match(s))
        .unwrap_or(sentences.len().saturating_sub(2));
    sentences[first..].join(" ")
}
/// The prose of a stored session story, or None when it is not prose. A story synthesized from an
/// extraction before the fix in `extraction::story` carries the extraction's signature block
/// (`--- Signature: {"completion_status":…`), often cut mid-JSON by the story's length cap: the
/// block goes, and so does what follows a cut one, as nothing marks where it ends. Whatever still
/// holds raw JSON after that is dropped whole, never shown.
pub fn story_prose(text: &str) -> Option<String> {
    static SIGNATURE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:-{3,}\s*)?Signature:\s*[\{\[]").unwrap()
    });
    let mut prose = text.trim().to_owned();
    if let Some(found) = SIGNATURE.find(&prose) {
        let before = prose[..found.start()].trim_end().to_owned();
        let json = &prose[found.end() - 1..];
        let mut values = serde_json::Deserializer::from_str(json).into_iter::<Value>();
        let after = match values.next() {
            Some(Ok(_)) => json[values.byte_offset()..].trim_start().to_owned(),
            _ => String::new(),
        };
        prose = match after.trim_start_matches(['.', ',', ';', ' ']) {
            "" => before,
            rest if before.is_empty() => rest.to_owned(),
            rest if before.ends_with(['.', '?', '!']) => format!("{before} {rest}"),
            rest => format!("{before}. {rest}"),
        };
    }
    // A story synthesized before pastes were skipped opens with the pasted request (a router
    // status page) copied in as its first sentence: that sentence goes.
    let first_end = [". ", "? ", "! "]
        .iter()
        .filter_map(|end| prose.find(end))
        .min()
        .map_or(prose.len(), |at| at + 1);
    if super::paste::is_paste(&prose[..first_end]) {
        prose = prose[first_end..].trim_start().to_owned();
    }
    let raw = ["{\"", "\":", "[{"].iter().any(|mark| prose.contains(mark));
    (!prose.is_empty() && !raw).then_some(prose)
}
pub(super) fn display_story(raw: &str) -> String {
    let raw = raw.trim();
    let Some(stripped) = ["Work stands at:", "Where the work stands:", "Story:"]
        .iter()
        .find_map(|prefix| raw.strip_prefix(prefix))
    else {
        return raw.to_owned();
    };
    let mut chars = stripped.trim().chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

pub fn session_story(db: &Db, paths: &Paths, sid: &str) -> Value {
    // No session id yet (a pane opened before it is known): `%conv_%` below would match the
    // newest story of any conversation, in any project.
    if sid.is_empty() {
        return Value::Null;
    }
    for id in super::session::lineage(paths, sid) {
        let rows = db.remembered_for(
            std::time::Duration::from_secs(60),
            "select content,tags,timestamp from reflections where tags like \
                ? and tags like '%session_story%' order by timestamp desc limit \
                1",
            &[json!(format!("%conv_{id}%"))],
        );
        let Some(r) = rows.first() else {
            continue;
        };
        let Some(text) = story_prose(&one_line(string(&r[0]), usize::MAX)) else {
            continue;
        };
        let tags: Value = serde_json::from_str(string(&r[1])).unwrap_or(Value::Null);
        let rev = array(&tags)
            .iter()
            .find_map(|t| {
                string(t)
                    .strip_prefix("story_rev_")
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .unwrap_or(1);
        let by = if array(&tags).contains(&json!("story_by_haiku")) {
            "Haiku"
        } else if array(&tags).contains(&json!("story_extracted")) {
            "extract"
        } else {
            ""
        };
        let mut story = json!({
            "text": text,
            "now": where_it_stands(&text),
            "rev": rev,
            "by": by,
            "at": epoch(string(&r[2])),
        });
        if id != sid {
            story["from_sid"] = json!(id);
        }
        return story;
    }
    Value::Null
}
fn gist(text: &str) -> String {
    let text = one_line(&text.replace('`', ""), 700);
    let text = text
        .strip_prefix("The session ")
        .or_else(|| text.strip_prefix("This session "))
        .unwrap_or(&text);
    let first = text
        .split(". ")
        .next()
        .unwrap_or(text)
        .trim_end_matches([' ', '.']);
    let mut chars = first.chars();
    let Some(c) = chars.next() else {
        return String::new();
    };
    c.to_uppercase().collect::<String>() + chars.as_str()
}
/// The remembered list's title for `text`, which also goes into what the pane types into Claude:
/// the gist of its prose through [`story_prose`], or None when what is left is still a signature
/// block, raw JSON, markup or a paste, so the caller takes its next source.
fn shown_title(text: &str) -> Option<String> {
    let title = gist(&story_prose(&one_line(text, usize::MAX))?);
    let markup = title.starts_with(['#', '<', '{', '[', '|', '>'])
        || title.starts_with("---")
        || title.contains("Signature:");
    (!title.is_empty()
        && !markup
        && story_prose(&title).is_some()
        && !super::paste::is_paste(&title))
    .then_some(title)
}
pub fn rules(db: &Db, s: &Value, root: &str, most: usize) -> (Vec<Value>, f64) {
    let sid = string(&s["id"]);
    let mut rules = vec![];
    let mut rules_at = 0_f64;
    {
        let project = string(&s["project"]);
        let basename = std::path::Path::new(root)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        for r in db.query(
            "select ts,quote,session_id,transcript_path,byte_start from \
                intent_events where project in (?,?) and kind='correction' \
                order by ts desc limit 200",
            &[json!(project), json!(basename)],
        ) {
            if rules.len() >= most {
                break;
            }
            let quote = one_line(string(&r[1]), 700);
            if !send::typed_by_you(
                std::path::Path::new(string(&r[3])),
                num(&r[4]) as u64,
                Some(&quote),
            ) {
                continue;
            }
            let at = epoch(string(&r[0])).unwrap_or(0.);
            rules_at = rules_at.max(at);
            let day = Local
                .timestamp_opt(at as i64, 0)
                .single()
                .map(|v| v.format("%m-%d").to_string())
                .unwrap_or_default();
            let who = super::vendor_copy::vendor_name(super::vendor_copy::session_provider(sid));
            rules.push(json!({
                "key": format!(
                    "rule:{}:{}",
                    string(&r[0]),
                    quote.chars().take(30).collect::<String>()
                ),
                "title": quote,
                "meta": format!(
                    "you said · {day}{}",
                    if r[2] == sid { " · this session" } else { "" }
                ),
                "detail": [format!(
                    "Your words, session {}. CSR hands them to {who} when the work \
                        comes near.",
                    string(&r[2]).chars().take(8).collect::<String>()
                )],
                "send": one_line(
                    &format!("A standing rule from {day}: “{quote}”"),
                    700,
                ),
            }));
        }
    }
    (rules, rules_at)
}

/// Everything CSR handed Claude this session, as `s["remembered"]` holds it (pane.py's
/// `remembered_items`): one row per past session or reflection with how many hand-offs carried it
/// and whether Claude then opened it, and each time Claude asked CSR itself; newest first.
pub fn remembered_items(db: &Db, s: &Value) -> Vec<Value> {
    let uuid = regex::Regex::new(r"^[0-9a-f-]{36}$").unwrap();
    let mut items: Vec<Value> = recalled_groups(db, s)
        .into_values()
        .filter(|i| !string(&i["title"]).is_empty())
        .map(|i| {
            let key = string(&i["key"]);
            let opened = uuid.is_match(key)
                && array(&s["questions"])
                    .iter()
                    .any(|q| num(&q[0]) >= num(&i["first"]) && string(&q[2]).contains(&key[..8]));
            json!({
                "kind": "recall",
                "key": key,
                "at": i["at"],
                "first": i["first"],
                "text": i["title"],
                "when": i["when"],
                "project": i["project"],
                "times": array(&i["seconds"]).len().max(1),
                "opened": opened,
            })
        })
        .collect();
    items.extend(
        array(&s["questions"])
            .iter()
            .map(|q| json!({"kind": "asked", "at": q[0], "text": q[2], "tool": q[1], "times": 1})),
    );
    items.sort_by(|a, b| num(&b["at"]).total_cmp(&num(&a["at"])));
    items
}

pub fn remembered(db: &Db, s: &Value) -> Vec<Value> {
    let uuid = regex::Regex::new(r"^[0-9a-f-]{36}$").unwrap();
    let mut recalled: Vec<_> = recalled_groups(db, s)
        .into_values()
        .filter(|i| {
            let id = string(&i["key"]);
            !string(&i["title"]).is_empty()
                && uuid.is_match(id)
                && array(&s["questions"])
                    .iter()
                    .any(|q| num(&q[0]) >= num(&i["first"]) && string(&q[2]).contains(&id[..8]))
        })
        .collect();
    recalled.sort_by(|a, b| num(&b["at"]).total_cmp(&num(&a["at"])));
    recalled
}

/// How long the title of a past session stands in a pane that keeps its reads.
const PAST_STORY: std::time::Duration = std::time::Duration::from_secs(600);

/// The past sessions and reflections CSR handed Claude this session, by key, with their titles.
fn recalled_groups(db: &Db, s: &Value) -> BTreeMap<String, Value> {
    let sid = string(&s["id"]);
    let rows = db.query(
        "select r.retrieved_at,r.memory_type,r.memory_id,\
            c.conversation_id,p.source_conv_id,c.timestamp from \
            retrieval_events r left join chunks c on c.id=r.memory_id left \
            join chunk_provenance p on p.chunk_id=r.memory_id where \
            r.session_id=? order by r.retrieved_at",
        &[json!(sid)],
    );
    let uuid = regex::Regex::new(r"^[0-9a-f-]{36}$").unwrap();
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    for r in rows {
        let mut conversation = if string(&r[3]).starts_with("agent-") {
            string(&r[4]).to_owned()
        } else {
            string(&r[3]).to_owned()
        };
        let memory = string(&r[2]);
        let reflection = r[1] == "reflection";
        if reflection {
            if let Some(id) = memory
                .strip_prefix("extracted_v3_")
                .or_else(|| memory.strip_prefix("story_"))
                .filter(|id| uuid.is_match(id))
            {
                conversation = id.into();
            } else {
                conversation = format!("reflection:{memory}");
            }
        }
        if conversation.is_empty() || conversation == sid {
            continue;
        }
        let moment = epoch(string(&r[0])).unwrap_or(0.);
        let item = groups.entry(conversation.clone()).or_insert_with(|| {
            json!({
                "key": conversation,
                "title": "",
                "memory": memory,
                "when": null,
                "project": "",
                "at": moment,
                "first": moment,
                "seconds": [],
            })
        });
        if moment > num(&item["at"]) {
            item["at"] = json!(moment);
        }
        if moment < num(&item["first"]) {
            item["first"] = json!(moment);
        }
        let second = json!(moment as i64);
        if moment != 0. && !array(&item["seconds"]).contains(&second) {
            item["seconds"].as_array_mut().unwrap().push(second);
        }
    }
    for (conversation, item) in &mut groups {
        let memory = string(&item["memory"]);
        let (title, when, project) = if conversation.starts_with("reflection:") {
            let rows = db.query(
                "select content,timestamp from reflections where id=?",
                &[json!(memory)],
            );
            let Some(r) = rows.first() else {
                continue;
            };
            let content = string(&r[0]);
            let title = shown_title(content).unwrap_or_else(|| {
                if content.trim().is_empty() {
                    String::new()
                } else {
                    "A saved reflection".into()
                }
            });
            (title, epoch(string(&r[1])), String::new())
        } else {
            let rows = db.query(
                "select first_prompt,first_ts,last_ts,project from \
                    session_registry where session_id=?",
                &[json!(conversation)],
            );
            let seen = rows.first();
            let story = db.remembered_scalar(
                PAST_STORY,
                "select content from reflections where tags like ? and tags like \
                    '%session_story%' order by (id like 'story_%'), timestamp desc \
                    limit 1",
                &[json!(format!("%conv_{conversation}%"))],
            );
            // Each source goes through the sanitizer; one that is still a signature block, raw
            // JSON or a paste after it gives way to the next. The extraction is read only when
            // no story passes, and only its request, never the raw text.
            let from_story = story.as_str().and_then(shown_title);
            let extracted = if from_story.is_none() {
                db.scalar(
                    "select content from reflections where id=?",
                    &[json!(format!("extracted_v3_{conversation}"))],
                )
            } else {
                Value::Null
            };
            let prompt = seen
                .and_then(|r| r[0].as_str())
                .filter(|s| !s.trim_start().starts_with(['[', '<', '/']));
            let some_source = [story.as_str(), extracted.as_str(), prompt]
                .iter()
                .flatten()
                .any(|s| !s.trim().is_empty());
            let title = from_story
                .or_else(|| {
                    extracted
                        .as_str()
                        .and_then(crate::extraction::story::request_of)
                        .as_deref()
                        .and_then(shown_title)
                })
                .or_else(|| prompt.and_then(shown_title))
                .unwrap_or_else(|| {
                    // Something was there but none of it reads as prose: a neutral title keeps
                    // the row, as the page names a session it knows nothing else about.
                    if some_source {
                        format!(
                            "session {}",
                            conversation.chars().take(8).collect::<String>()
                        )
                    } else {
                        String::new()
                    }
                });
            (
                title,
                seen.and_then(|r| {
                    epoch(if string(&r[2]).is_empty() {
                        string(&r[1])
                    } else {
                        string(&r[2])
                    })
                }),
                seen.map(|r| string(&r[3]).to_owned()).unwrap_or_default(),
            )
        };
        item["title"] = json!(title);
        item["when"] = json!(when);
        item["project"] = json!(project);
    }
    groups
}

#[derive(Debug)]
pub struct Change {
    pub conversation: String,
    pub talked: f64,
    pub shifts: Vec<Value>,
    pub title: String,
    pub started: Option<f64>,
    pub current: bool,
    pub earlier: Option<f64>,
    pub changed: f64,
    pub commits: usize,
}

pub fn date(at: f64, format: &str) -> String {
    let instant = chrono::DateTime::from_timestamp(at as i64, 0);
    if UTC_DATES.with(std::cell::Cell::get) {
        return instant
            .map(|t| t.format(format).to_string())
            .unwrap_or_default();
    }
    Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map(|t| t.format(format).to_string())
        .unwrap_or_default()
}

thread_local! {
    static UTC_DATES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` with [`date`] reading UTC on this thread instead of the machine's zone. The
/// contamination canary builds its checked-in fixture rows this way, so the same bytes come out
/// in every time zone: the shipped health check compares them with the stored rows.
pub fn with_utc_dates<T>(f: impl FnOnce() -> T) -> T {
    // Restore on unwind too, so a panicking formatter cannot leave this thread on UTC.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            UTC_DATES.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(UTC_DATES.with(|cell| cell.replace(true)));
    f()
}

pub fn quoted(text: &str, width: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = if text.chars().count() > width {
        format!(
            "{}…",
            text.chars()
                .take(width.saturating_sub(1))
                .collect::<String>()
                .trim_end()
        )
    } else {
        text
    };
    format!("“{text}”")
}

pub fn tidy_what(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty() && text.chars().count() <= 120).then_some(text)
}

pub fn title_of(prompt: &str) -> String {
    let pasted = regex::Regex::new(r"\[Pasted text #\d+[^\]]*\]").unwrap();
    let url = regex::Regex::new(r"https?://(\S+)").unwrap();
    let prompt = pasted.replace_all(prompt, " ");
    url.replace_all(&prompt, |c: &regex::Captures| {
        let s = &c[1];
        if s.bytes().filter(|b| *b == b'/').count() > 1 {
            format!(
                "{}/…/{}",
                s.split('/').next().unwrap_or(""),
                s.trim_end_matches('/').rsplit('/').next().unwrap_or("")
            )
        } else {
            s.to_string()
        }
    })
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}

pub fn load_changes(
    db: &Db,
    paths: &Paths,
    shifts: &[Value],
    sid: &str,
    before: Option<f64>,
) -> Vec<Change> {
    use std::collections::{HashMap, HashSet};
    let mut ends = HashMap::<String, Option<f64>>::new();
    let mut changes = Vec::<Change>::new();
    for shift in shifts {
        let Some(at) = shift["at"].as_f64() else {
            continue;
        };
        let mut found = vec![];
        if !string(&shift["symbol"]).is_empty() {
            let params = [shift["path"].clone(), shift["symbol"].clone()];
            found.extend(db.query(
                "select session_id,created_at from episode_anchors \
                where file=? and name=?",
                &params,
            ));
            found.extend(db.query(
                "select last_conv_id,last_seen from code_nodes \
                where file=? and name=?",
                &params,
            ));
        }
        for wid in array(&shift["wids"]) {
            found.extend(db.query(
                "select c.conversation_id,c.timestamp from \
                witness_chunk_bindings w join chunks c on c.id=w.chunk_id \
                where w.witness_id=?",
                std::slice::from_ref(wid),
            ));
        }
        let mut talks = vec![];
        for row in found {
            let conv = string(&row[0]);
            let Some(talked) = epoch(string(&row[1])).filter(|t| *t != 0. && *t <= at) else {
                continue;
            };
            if conv.is_empty() {
                continue;
            }
            let end = *ends.entry(conv.into()).or_insert_with(|| {
                epoch(string(&db.scalar(
                    "select max(timestamp) from chunks \
                    where conversation_id=?",
                    &[json!(conv)],
                )))
            });
            if end.unwrap_or(at) < at || (conv == sid && before.is_some_and(|b| talked < b)) {
                talks.push((talked, conv.to_owned()));
            }
        }
        let Some((mut talked, conv)) = talks
            .into_iter()
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        else {
            continue;
        };
        if conv != sid {
            talked = talked.min(ends[&conv].unwrap_or(talked));
        }
        if let Some(change) = changes.iter_mut().find(|c| c.conversation == conv) {
            change.talked = change.talked.max(talked);
            change.shifts.push(shift.clone());
        } else {
            changes.push(Change {
                conversation: conv,
                talked,
                shifts: vec![shift.clone()],
                title: String::new(),
                started: None,
                current: false,
                earlier: None,
                changed: 0.,
                commits: 0,
            });
        }
    }
    if changes.is_empty() {
        return changes;
    }
    let titles = super::sources::first_prompts(paths);
    for c in &mut changes {
        let rows = db.query(
            "select first_prompt,first_ts from session_registry where session_id=?",
            &[json!(c.conversation)],
        );
        let seen = rows.first();
        let prompt = titles
            .get(&c.conversation)
            .map(String::as_str)
            .or_else(|| {
                seen.and_then(|r| r[0].as_str())
                    .filter(|s| !s.is_empty() && !s.starts_with('/'))
            })
            .filter(|p| !super::paste::is_paste(p));
        c.title = prompt.map(title_of).unwrap_or_else(|| {
            format!(
                "session {}",
                c.conversation.chars().take(8).collect::<String>()
            )
        });
        c.started = seen.and_then(|r| epoch(string(&r[1])));
        c.current = c.conversation == sid;
        c.earlier = if c.current { before } else { None };
        c.changed = c.shifts.iter().map(|s| num(&s["at"])).fold(0., f64::max);
        c.commits = c
            .shifts
            .iter()
            .map(|s| string(&s["oid"]))
            .collect::<HashSet<_>>()
            .len();
    }
    changes.sort_by(|a, b| {
        b.changed
            .total_cmp(&a.changed)
            .then(b.talked.total_cmp(&a.talked))
    });
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The story the clean Studio install stored and the pane showed (2026-11-19).
    const STORED: &str = r#"what did we work on lately? --- Signature: {"completion_status":"partial","confidence":"MEDIUM","frameworks":[],"pattern_reusability":"medium","error_recovery":false,"total_edits":0,"iteration_count":. Partially completed"#;
    #[test]
    fn a_story_shows_its_prose_and_never_the_signature_or_raw_json() {
        assert_eq!(
            story_prose(STORED).as_deref(),
            Some("what did we work on lately?")
        );
        // A whole signature goes and the prose after it stays.
        assert_eq!(
            story_prose(r#"Fixed the reader --- Signature: {"completion_status":"success"}. Completed successfully"#)
                .as_deref(),
            Some("Fixed the reader. Completed successfully")
        );
        // Nothing but the block, or raw JSON with no block: nothing to show.
        for raw in [
            r#"--- Signature: {"completion_status":"partial"}"#,
            r#"{"completion_status":"partial","confidence":"MEDIUM"}"#,
            r#"Story: {"text": "x"}"#,
        ] {
            assert_eq!(story_prose(raw), None, "{raw}");
        }
        // Prose that only mentions a signature stays as it is.
        let prose = "We verify the release. Signature: Ed25519 with key id K1.";
        assert_eq!(story_prose(prose).as_deref(), Some(prose));
    }
    /// A story stored before pastes were skipped, its request a pasted router page: the story
    /// card shows what is left, and nothing when nothing is.
    #[test]
    fn a_story_never_opens_with_a_pasted_request() {
        let router = "Firmware=V7.2.8.8_5.1.24 RegionTag=RBRE960_NA Region=us Model=RBRE960 \
                      InternetConnectionStatus=Up SOAPVersion=3.46";
        assert_eq!(
            story_prose(&format!("{router}. Partially completed")).as_deref(),
            Some("Partially completed")
        );
        assert_eq!(story_prose(router), None);
        let asked = "Why does the router drop the link? Fixed the retry loop.";
        assert_eq!(story_prose(asked).as_deref(), Some(asked));
    }
    /// A recalled conversation with an extraction but no story, or a story stored before the
    /// sanitizer: the remembered title (and so what the pane types into Claude) was
    /// `## User Request what did we work on lately? --- Signature: {"completion_status":…`.
    #[test]
    fn a_remembered_title_never_shows_the_signature_block_or_raw_json() {
        let id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let v3 = "## User Request\nwhat did we work on lately?\n\n---\nSignature: \
                  {\"completion_status\":\"partial\",\"confidence\":\"MEDIUM\",\"frameworks\":[]}\
                  \nContext:\nnone";
        let router = "Firmware=V7.2.8.8_5.1.24 RegionTag=RBRE960_NA Region=us Model=RBRE960";
        let title = |story: Option<&str>, extracted: Option<&str>, prompt: Option<&str>| {
            let d = tempfile::tempdir().unwrap();
            let paths = Paths::new(d.path().into());
            std::fs::create_dir_all(paths.db.parent().unwrap()).unwrap();
            let con = rusqlite::Connection::open(&paths.db).unwrap();
            con.execute_batch(include_str!("../../tests/fixtures/companion/home.sql"))
                .unwrap();
            con.execute(
                "insert into session_registry values(?1,'project',?2,?3,?3)",
                rusqlite::params![id, prompt, "2026-10-18T00:00:00Z"],
            )
            .unwrap();
            if let Some(story) = story {
                con.execute(
                    "insert into reflections values('story_x',?1,?2,'2026-10-18T00:00:00Z')",
                    [story, &format!(r#"["session_story", "conv_{id}"]"#)],
                )
                .unwrap();
            }
            if let Some(v3) = extracted {
                con.execute(
                    "insert into reflections values(?1,?2,'[]','2026-10-18T00:00:00Z')",
                    [&format!("extracted_v3_{id}"), v3],
                )
                .unwrap();
            }
            con.execute(
                "insert into chunks(id,conversation_id) values('c0',?1)",
                [id],
            )
            .unwrap();
            con.execute(
                "insert into retrieval_events values('live','2026-10-18T01:00:00Z','chunk','c0')",
                [],
            )
            .unwrap();
            drop(con);
            let db = Db::open(&paths).unwrap();
            let s = json!({"id":"live","questions":[[1800000000,"recall",id]]});
            string(&remembered(&db, &s)[0]["title"]).to_owned()
        };
        // An extraction, no story: its request, never the raw text.
        assert_eq!(title(None, Some(v3), None), "What did we work on lately?");
        // A story stored before the sanitizer, cut mid-JSON.
        assert_eq!(
            title(Some(STORED), None, None),
            "What did we work on lately?"
        );
        // A story that is nothing but raw JSON gives way to the extraction, then the prompt.
        let raw = r#"{"completion_status":"partial","confidence":"MEDIUM"}"#;
        assert_eq!(
            title(Some(raw), Some(v3), None),
            "What did we work on lately?"
        );
        assert_eq!(
            title(Some(raw), None, Some("Fix the reader")),
            "Fix the reader"
        );
        // Nothing that reads as prose: a neutral title, never the paste or the markup.
        let pasted = format!("## User Request\n{router}\n\n---\nSignature: {{\"a\":1}}");
        assert_eq!(
            title(Some(raw), Some(&pasted), Some(router)),
            "session aaaaaaaa"
        );
    }
    #[test]
    fn repeated_retrievals_look_up_each_conversation_once_per_frame() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        std::fs::create_dir_all(paths.db.parent().unwrap()).unwrap();
        let con = rusqlite::Connection::open(&paths.db).unwrap();
        con.execute_batch(include_str!("../../tests/fixtures/companion/home.sql"))
            .unwrap();
        let id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        con.execute(
            "insert into session_registry values(?1,'project','Past work',?2,?2)",
            [id, "2026-10-18T00:00:00Z"],
        )
        .unwrap();
        for i in 0..40 {
            let key = format!("c{i}");
            con.execute(
                "insert into chunks(id,conversation_id) values(?1,?2)",
                [&key, id],
            )
            .unwrap();
            con.execute(
                "insert into retrieval_events values('live',?1,'chunk',?2)",
                ["2026-10-18T01:00:00Z", &key],
            )
            .unwrap();
        }
        drop(con);
        let db = Db::open(&paths).unwrap();
        let s = json!({"id":"live","questions":[[1800000000,"recall",id]]});
        let rows = remembered(&db, &s);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "Past work");
        assert_eq!(db.queries(), 4);
    }
}
