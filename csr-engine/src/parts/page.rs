//! Show the hits, each in its exchange, on a page with a hard size limit.
//!
//! A hit is shown with the prompt that opened its exchange, the assistant's
//! last words before the next prompt, and that prompt. Every hit has its place
//! first. The room left goes to whole turns that fit, in the order the settings
//! name; only when no whole one fits are the others shortened. The frame is
//! funes's (`src/commands/recall.rs`, Apache License 2.0); the size limit, the
//! filling order and the grouping by exchange are this engine's.
//!
//! Every text on the page names its stored part, so a reader of the page can be
//! led back to the transcript line it comes from.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use anyhow::Result;

use super::recall::Hit;
use super::store::{PartStore, Side};
use super::{words, Fill, Kind, PartSettings, Role, Turn};
use crate::search::assertions_partition::note_for;
use crate::storage::assertions::ClaimAssertion;

/// Copies of a text shorter than this are not one memory repeated.
const COPY_MIN_CHARS: usize = 24;
/// Conversations named beside a text they hold as well.
const COPIES_NAMED: usize = 2;
/// A hit's own text is not shortened below this; rows go instead.
const LEAST_HIT_CHARS: usize = 120;
/// Characters a shortened text shows before the first word it was cut for.
const LEAD: usize = 60;
/// What `verbatim` puts around a text.
const MARKS: &str = "<![CDATA[]]>";
const PARTIAL: &str = " partial=\"true\"";
/// Up to this many characters together, the pieces of a small scope are all
/// offered to the page.
const SMALL_SCOPE_CHARS: usize = 6_000;

/// What the page says about the search beside the hits. The question is not
/// written back and the times are not on the page: the caller has both, and
/// every character here is taken from the texts.
pub struct About<'a> {
    pub query: &'a str,
    pub scope: &'a str,
    pub limit: usize,
    /// Entries on the pages before this one. The first entry here is the next.
    pub skip: usize,
    /// The hits are every piece of the scope.
    pub all: bool,
    pub reranked: bool,
    /// While the first build still adds vectors, how many pieces have one, in
    /// percent.
    pub vectors: Option<usize>,
}

/// What a hit row says beside its text: the stored chunk that holds it, and
/// what is known about it.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub chunk_id: Option<String>,
    pub trust: Option<String>,
    pub note: Option<String>,
    /// Set while there are claim rules, for the turns shown beside the hit.
    pub marks: Option<TurnMarks>,
}

/// What a turn beside a hit is matched with. Its words may be of another chunk
/// than the hit's, which no verdict on the hit's chunk covers.
#[derive(Clone, Debug)]
pub struct TurnMarks {
    pub claims: Arc<Vec<ClaimAssertion>>,
    /// The hit's chunk. A turn it holds whole was judged with it.
    pub chunk: String,
}

/// `text` without white space, which a chunk and a turn break differently.
fn letters(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

impl Facts {
    /// What the ledger says about the hit, if anything.
    fn line(&self) -> Option<String> {
        let note = self.note.as_deref()?;
        Some(format!("<resolution>{}</resolution>\n", escape(note)))
    }

    /// The line for a turn that shows a statement the user replaced: `shown`
    /// of all its words `whole`. `None` where the row says it already.
    fn turn_mark(&self, whole: &str, shown: &str) -> Option<String> {
        let marks = self.marks.as_ref()?;
        let shown = shown.to_lowercase();
        let seen = |phrase: &String| {
            let phrase = phrase.trim().to_lowercase();
            !phrase.is_empty() && shown.contains(&phrase)
        };
        let told = |note: &String| {
            self.note
                .as_deref()
                .is_some_and(|told| told.contains(note.as_str()))
        };
        let note = marks
            .claims
            .iter()
            .filter(|claim| claim.matches(whole) && claim.superseded_phrases.iter().any(seen))
            .map(|claim| note_for("user_decision", "superseded", &claim.key, &claim.receipt))
            .find(|note| !told(note))?;
        (!letters(&marks.chunk).contains(&letters(whole)))
            .then(|| format!("<resolution>{}</resolution>\n", escape(&note)))
    }
}

fn escape(text: &str) -> String {
    let text = crate::redact::redact_secrets(text);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// `text` between CDATA marks. A text that holds the closing mark is split.
fn verbatim(text: &str) -> String {
    format!("<![CDATA[{}]]>", text.replace("]]>", "]]]]><![CDATA[>"))
}

/// Scrub a part before cutting an excerpt. If a piece crosses a credential,
/// the clean whole part supplies its excerpt rather than exposing a fragment.
fn scrub_hit(hit: &mut Hit) {
    let body = &hit.piece.body;
    if crate::redact::may_hold_secret(&body.text) {
        if let std::borrow::Cow::Owned(clean) = crate::redact::redact_secrets(&body.text) {
            let body = Arc::make_mut(&mut hit.piece.body);
            body.text = clean;
            hit.piece.start = 0;
            hit.piece.stop = body.text.len();
        }
    }
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The stretch of `text` of at most `room` characters that holds the most
/// different words of the question, the earliest one on a tie.
fn stretch(text: &str, asked: &[String], room: usize) -> String {
    let text: Vec<char> = text.trim().chars().collect();
    if text.len() <= room {
        return text.into_iter().collect();
    }
    let lower: Vec<char> = text
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let mut found: Vec<(usize, usize)> = Vec::new();
    for (word_at, word) in asked.iter().enumerate() {
        let word: Vec<char> = word.chars().collect();
        let Some(&first) = word.first() else { continue };
        let mut from = 0;
        while let Some(step) = lower[from..].iter().position(|c| *c == first) {
            let at = from + step;
            if lower[at..].starts_with(&word) {
                found.push((at, word_at));
            }
            from = at + 1;
        }
    }
    found.sort_unstable();
    let mut best = (0, 0);
    let lead = LEAD.min(room / 4);
    let starts = found.iter().map(|(at, _)| at.saturating_sub(lead));
    for start in std::iter::once(0).chain(starts) {
        let from = found.partition_point(|(at, _)| *at < start);
        let held: HashSet<usize> = found[from..]
            .iter()
            .take_while(|(at, _)| *at < start + room)
            .map(|(_, word)| *word)
            .collect();
        if held.len() > best.0 {
            best = (held.len(), start);
        }
    }
    // Start on a word, not inside one.
    let mut start = best.1;
    if start > 0 && !text[start - 1].is_whitespace() {
        start = (start..(start + lead).min(text.len()))
            .find(|&at| text[at].is_whitespace())
            .map_or(start, |at| at + 1);
    }
    text[start..(start + room).min(text.len())].iter().collect()
}

/// The place of a turn in the exchange of a hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Opening,
    Closing,
    Next,
}

impl Place {
    fn label(self) -> &'static str {
        match self {
            Place::Opening => "opening prompt",
            Place::Closing => "last answer",
            Place::Next => "next prompt",
        }
    }
}

/// Something that may stand beside a hit.
enum Around {
    /// A turn of the exchange: its message, its spoken parts and their text.
    Turn {
        place: Place,
        parts: Vec<i64>,
        text: String,
    },
    /// Another piece the search found, and the line about its verdict, if any.
    Piece(Hit, Option<String>),
}

struct Offer {
    row: usize,
    /// Place in the reading order of its row, and for pieces the rank.
    seq: i64,
    rank: usize,
    around: Around,
    /// Set once it is on the page.
    shown: Option<String>,
}

impl Offer {
    fn is_turn(&self) -> bool {
        matches!(self.around, Around::Turn { .. })
    }

    fn text(&self) -> &str {
        match &self.around {
            Around::Turn { text, .. } => text,
            Around::Piece(hit, _) => hit.piece.text(),
        }
    }

    /// The mark `text` of this offer gets beside the row `facts` is of.
    /// Another hit has its own verdict.
    fn mark(&self, facts: &Facts, text: &str) -> Option<String> {
        match &self.around {
            Around::Turn { text: whole, .. } => facts.turn_mark(whole, text),
            Around::Piece(_, note) => note.clone(),
        }
    }

    /// `text` of this offer, whole or shortened, as it goes on the page.
    fn said(&self, facts: &Facts, text: &str) -> Shown {
        let (label, parts) = match &self.around {
            Around::Turn { place, parts, .. } => (place.label().to_owned(), parts.clone()),
            Around::Piece(hit, _) => (spoken_by(hit), vec![hit.piece.body.id]),
        };
        Shown {
            turn: Some(label),
            parts,
            text: text.to_owned(),
            whole: chars(self.text().trim()),
            after: self.mark(facts, text).unwrap_or_default(),
        }
    }

    /// The block it takes on the page with `text`.
    fn block(&self, facts: &Facts, text: &str) -> String {
        self.said(facts, text).render()
    }
}

/// Keep one of each turn mark in an entry, and none that a row's own note says.
fn mark_once(entry: &mut [Shown], marked: &[String]) {
    for mark in marked {
        let note = mark
            .trim_start_matches("<resolution>")
            .trim_end_matches("</resolution>\n");
        let told = entry.iter().any(|shown| {
            shown
                .after
                .split_inclusive('\n')
                .any(|line| line != mark && line.contains(note))
        });
        let mut kept = told;
        for shown in entry.iter_mut() {
            shown.after = shown
                .after
                .split_inclusive('\n')
                .filter(|line| line != mark || !std::mem::replace(&mut kept, true))
                .collect();
        }
    }
}

/// One text of an entry, as it will stand on the page.
struct Shown {
    /// What a turn is called. `None`: the hit's own text, which stands bare
    /// under the line that opens its row.
    turn: Option<String>,
    /// The parts it holds.
    parts: Vec<i64>,
    text: String,
    /// Characters of all it was taken from.
    whole: usize,
    /// Lines that follow it: the copies and notes of a hit.
    after: String,
}

impl Shown {
    fn render(&self) -> String {
        let text = verbatim(&self.text);
        let Some(turn) = &self.turn else {
            return format!("{text}\n{}", self.after);
        };
        let parts: Vec<String> = self.parts.iter().map(i64::to_string).collect();
        let held = chars(self.text.trim());
        let cut = if held < self.whole {
            format!(" cut=\"{held} of {}\"", self.whole)
        } else {
            String::new()
        };
        format!(
            "<turn is=\"{turn}\" part=\"{}\"{cut}>{text}</turn>\n{}",
            parts.join(" "),
            self.after
        )
    }
}

/// Whether `shown` holds everything it was taken from: of one part, the whole
/// of that part, else the whole of the turn.
fn is_complete(shown: &Shown, body: &str) -> bool {
    let all = match shown.parts.len() {
        1 => chars(body.trim()),
        _ => shown.whole,
    };
    chars(shown.text.trim()) >= all
}

/// Say the pieces of one message once. Where a whole turn of an entry already
/// holds a message, its pieces go; a hit that opens the entry takes the whole
/// text in their place. Pieces that overlap or touch become one text, without
/// the characters they share. `bodies` holds the full text of each part.
fn join_pieces(entry: &mut Vec<Shown>, bodies: &HashMap<i64, String>) {
    let mut parts: Vec<i64> = entry
        .iter()
        .flat_map(|shown| shown.parts.iter().copied())
        .collect();
    parts.sort_unstable();
    parts.dedup();
    for part in parts {
        let Some(body) = bodies.get(&part) else {
            continue;
        };
        let alone: Vec<usize> = (0..entry.len())
            .filter(|&at| entry[at].parts == [part])
            .collect();
        let whole = (0..entry.len())
            .find(|&at| entry[at].parts.contains(&part) && is_complete(&entry[at], body));
        if let Some(whole) = whole {
            let gone: Vec<usize> = alone.into_iter().filter(|&at| at != whole).collect();
            let Some(&first) = gone.first() else { continue };
            // The text stays where it came first.
            let moves = first < whole && entry[whole].parts == [part];
            let mut after = String::new();
            let keep = moves.then_some(first);
            if let Some(keep) = keep {
                entry[keep].text = entry[whole].text.clone();
                entry[keep].whole = entry[whole].whole;
            }
            let mut drop: Vec<usize> = gone.into_iter().filter(|at| Some(*at) != keep).collect();
            if keep.is_some() {
                drop.push(whole);
            }
            drop.sort_unstable();
            for at in drop.into_iter().rev() {
                after.insert_str(0, &entry.remove(at).after);
            }
            let holder = keep.unwrap_or_else(|| {
                entry
                    .iter()
                    .position(|shown| shown.parts.contains(&part) && is_complete(shown, body))
                    .unwrap_or(0)
            });
            entry[holder].after.push_str(&after);
            continue;
        }
        // Only stretches of it: where each stands in the whole text.
        let mut spans: Vec<(usize, usize, usize)> = alone
            .iter()
            .filter_map(|&at| {
                let text = entry[at].text.trim();
                body.find(text).map(|start| (start, start + text.len(), at))
            })
            .collect();
        spans.sort_unstable();
        let mut groups: Vec<(usize, usize, Vec<usize>)> = Vec::new();
        for (start, stop, at) in spans {
            match groups.last_mut() {
                Some(group) if start <= group.1 => {
                    group.1 = group.1.max(stop);
                    group.2.push(at);
                }
                _ => groups.push((start, stop, vec![at])),
            }
        }
        let mut drop: Vec<usize> = Vec::new();
        for (start, stop, mut held) in groups {
            held.sort_unstable();
            let Some((&first, others)) = held.split_first() else {
                continue;
            };
            if others.is_empty() {
                continue;
            }
            entry[first].text = body[start..stop].to_owned();
            entry[first].whole = chars(body.trim());
            for &at in others {
                let after = std::mem::take(&mut entry[at].after);
                entry[first].after.push_str(&after);
                drop.push(at);
            }
        }
        drop.sort_unstable();
        for at in drop.into_iter().rev() {
            entry.remove(at);
        }
    }
}

struct Row {
    hit: Hit,
    conversation_id: String,
    project: String,
    facts: Facts,
    /// Other conversations that hold the same text: conversation id and part.
    copies: Vec<(String, i64)>,
}

/// A hit that is no row of its own, and the row it is offered beside.
struct Joined {
    row: usize,
    rank: usize,
    hit: Hit,
    /// The line about its own verdict.
    note: Option<String>,
}

/// "assistant text", "tool output".
fn spoken_by(hit: &Hit) -> String {
    let body = &hit.piece.body;
    match body.kind {
        Kind::Text => format!("{} text", body.role.label()),
        kind => kind.label().to_owned(),
    }
}

impl Row {
    /// The one line that opens a row: where it ranks, when, who wrote it and
    /// the ids a reader follows. The project is named here only when the rows
    /// of the page are not all of one.
    fn head(&self, rank: usize, about: &About<'_>, shared: bool, partial: bool) -> String {
        let mut out = format!("    <r rank=\"{}\"", about.skip + rank + 1);
        if about.reranked {
            let _ = write!(out, " score=\"{:.3}\"", self.hit.score);
        }
        let at = crate::format::age_stamp(&self.hit.piece.body.at);
        let _ = write!(
            out,
            " at=\"{}\" by=\"{}\" part=\"{}\"",
            escape(at.strip_prefix("as of ").unwrap_or(&at)),
            spoken_by(&self.hit),
            self.hit.piece.body.id
        );
        if self.hit.literal {
            out.push_str(" exact=\"true\"");
        }
        if partial {
            out.push_str(PARTIAL);
        }
        if !shared {
            let _ = write!(out, " project=\"{}\"", escape(&self.project));
        }
        let trust = self.facts.trust.as_deref();
        if let Some(trust) = trust.filter(|trust| *trust != "unknown") {
            let _ = write!(out, " trust=\"{}\"", escape(trust));
        }
        let _ = write!(out, "><cid>{}</cid>", escape(&self.conversation_id));
        if let Some(id) = &self.facts.chunk_id {
            let _ = write!(out, "<id>{}</id>", escape(id));
        }
        out.push('\n');
        out
    }

    /// This hit inside the entry of an earlier one of the same exchange. A
    /// verdict about it is not lost.
    fn beside(&self, text: &str) -> Shown {
        Shown {
            turn: Some(spoken_by(&self.hit)),
            parts: vec![self.hit.piece.body.id],
            text: text.to_owned(),
            // A hit's text is shown as it stands, with no mark of a cut.
            whole: 0,
            after: self.facts.line().unwrap_or_default(),
        }
    }

    fn tail(&self) -> String {
        let mut out = String::new();
        for (conversation_id, part) in self.copies.iter().take(COPIES_NAMED) {
            let _ = writeln!(
                out,
                "<copy part=\"{part}\">{}</copy>",
                escape(conversation_id)
            );
        }
        out.push_str(&self.facts.line().unwrap_or_default());
        out
    }
}

/// The exchange a message stands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Exchange {
    opening: Option<i64>,
    closing: Option<i64>,
    next: Option<i64>,
}

fn exchange(store: &PartStore, conv: i64, seq: i64) -> Result<Exchange> {
    let opening = store.turn_near(conv, Turn::Prompt, Side::UpTo, seq)?;
    let next = store.turn_near(conv, Turn::Prompt, Side::After, seq)?;
    let last = next.map_or(i64::MAX, |next| next - 1);
    let closing = store
        .turn_near(conv, Turn::Answer, Side::UpTo, last)?
        .filter(|closing| opening.is_none_or(|opening| *closing >= opening));
    Ok(Exchange {
        opening,
        closing,
        next,
    })
}

impl Exchange {
    // A transcript can start in the middle of a thread. Two messages before
    // its first recorded prompt have no evidence of sharing an exchange.
    fn key(self, hit: &Hit) -> (i64, i64) {
        let body = &hit.piece.body;
        (body.conv, self.opening.unwrap_or(body.seq))
    }
}

type CopyKey = (Role, Kind, String);

/// A quote in a tool result cannot stand in for its author's instruction.
fn copied(hit: &Hit, settings: &PartSettings) -> Option<CopyKey> {
    let body = &hit.piece.body;
    let text = hit.piece.text();
    (settings.collapse_copies && chars(text) >= COPY_MIN_CHARS).then(|| {
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (body.role, body.kind, words)
    })
}

/// A user can reinstate a decision after pausing it in the same conversation.
fn repeated_directive(hit: &Hit, previous: (i64, i64)) -> bool {
    let body = &hit.piece.body;
    body.role == Role::User
        && body.kind == Kind::Text
        && body.conv == previous.0
        && body.seq != previous.1
}

/// The hits behind the first `skip` entries of the page these hits make. An
/// exchange those entries show does not come again, nor does a copy of their
/// texts, so pages that follow each other repeat no entry.
pub fn past(
    store: &PartStore,
    hits: Vec<Hit>,
    skip: usize,
    settings: &PartSettings,
) -> Result<Vec<Hit>> {
    if skip == 0 {
        return Ok(hits);
    }
    let one_each = settings.merge_exchanges || settings.group_exchanges;
    let (mut entries, mut texts) = (0, HashMap::new());
    let mut shown = HashSet::new();
    let mut left = Vec::new();
    for hit in hits {
        let text = copied(&hit, settings);
        if let Some(&previous) = text.as_ref().and_then(|text| texts.get(text)) {
            if !repeated_directive(&hit, previous) {
                continue;
            }
        }
        let (conv, seq) = (hit.piece.body.conv, hit.piece.body.seq);
        let place = exchange(store, conv, seq)?.key(&hit);
        if one_each && shown.contains(&place) {
            texts.extend(text.map(|key| (key, (conv, seq))));
        } else if entries < skip {
            entries += 1;
            shown.insert(place);
            texts.extend(text.map(|key| (key, (conv, seq))));
        } else {
            left.push(hit);
        }
    }
    Ok(left)
}

/// How many entries the first page of `limit` rows makes of these hits.
pub fn entries(
    store: &PartStore,
    hits: Vec<Hit>,
    limit: usize,
    all: bool,
    settings: &PartSettings,
) -> Result<usize> {
    let (rows, exchanges, _) = rows(store, hits, limit, all, settings, &|_| Facts::default())?;
    if !settings.merge_exchanges {
        return Ok(rows.len());
    }
    let shown = rows.iter().zip(&exchanges);
    let shown = shown.map(|(row, around)| around.key(&row.hit));
    Ok(shown.collect::<HashSet<_>>().len())
}

/// The opening hits of the same page, for the terminal reader.
pub(crate) fn primary_hits(
    store: &PartStore,
    found: super::recall::Found,
    limit: usize,
    settings: &PartSettings,
    facts: &dyn Fn(&Hit) -> Facts,
) -> Result<Vec<Hit>> {
    let (rows, _, _) = rows(store, found.hits, limit, found.all, settings, facts)?;
    let mut hits: Vec<Hit> = rows.into_iter().take(limit).map(|row| row.hit).collect();
    // An index built before the rules knew a kind of key still holds it, as for `build`.
    hits.iter_mut().for_each(scrub_hit);
    Ok(hits)
}

/// Choose the rows: the first `limit` hits, or with grouping the first hit of
/// each of the first `limit` exchanges, the later ones beside it. A copy of a
/// text already on the page takes no place; its conversation is named.
///
/// Of a small scope (`all`) every piece was read and most of the page would
/// stay empty. There more rows follow the first `limit` until they make as many
/// entries, and every other piece is offered beside the row of its exchange,
/// else beside the nearest one of its conversation.
#[allow(clippy::type_complexity)]
fn rows(
    store: &PartStore,
    hits: Vec<Hit>,
    limit: usize,
    all: bool,
    settings: &PartSettings,
    facts: &dyn Fn(&Hit) -> Facts,
) -> Result<(Vec<Row>, Vec<Exchange>, Vec<Joined>)> {
    let said = || -> usize { hits.iter().map(|hit| chars(hit.piece.text())).sum() };
    let small =
        all && settings.merge_exchanges && !settings.group_exchanges && said() <= SMALL_SCOPE_CHARS;
    let mut rows: Vec<Row> = Vec::new();
    let mut exchanges: Vec<Exchange> = Vec::new();
    let mut joined = Vec::new();
    let mut place = HashMap::new();
    let mut texts: HashMap<CopyKey, usize> = HashMap::new();
    for (rank, hit) in hits.into_iter().enumerate() {
        let (conv, seq) = (hit.piece.body.conv, hit.piece.body.seq);
        let Some((conversation_id, project)) = store.conversation_of(conv)? else {
            continue;
        };
        let text = copied(&hit, settings);
        if let Some(&at) = text.as_ref().and_then(|text| texts.get(text)) {
            let previous = &rows[at].hit.piece.body;
            if !repeated_directive(&hit, (previous.conv, previous.seq)) {
                if rows[at].conversation_id != conversation_id {
                    rows[at].copies.push((conversation_id, hit.piece.body.id));
                }
                continue;
            }
        }
        let around = exchange(store, conv, seq)?;
        let key = around.key(&hit);
        if settings.group_exchanges {
            if let Some(&row) = place.get(&key) {
                let note = facts(&hit).line();
                joined.push(Joined {
                    row,
                    rank,
                    hit,
                    note,
                });
                continue;
            }
        }
        let known = place.get(&key).copied();
        if small && rows.len() >= limit && (known.is_some() || place.len() >= limit) {
            let nearest = || {
                let beside = rows.iter().enumerate();
                let beside = beside.filter(|(_, row)| row.hit.piece.body.conv == conv);
                let near = beside.min_by_key(|(_, row)| (row.hit.piece.body.seq - seq).abs());
                near.map(|(row, _)| row)
            };
            if let Some(row) = known.or_else(nearest) {
                let note = facts(&hit).line();
                texts.extend(text.map(|text| (text, row)));
                joined.push(Joined {
                    row,
                    rank,
                    hit,
                    note,
                });
            }
            continue;
        }
        if !small && rows.len() >= limit {
            if settings.group_exchanges {
                continue;
            }
            break;
        }
        place.insert(key, rows.len());
        if let Some(text) = text {
            texts.insert(text, rows.len());
        }
        exchanges.push(around);
        rows.push(Row {
            facts: facts(&hit),
            hit,
            conversation_id,
            project,
            copies: Vec::new(),
        });
    }
    Ok((rows, exchanges, joined))
}

/// The turns and pieces that may stand beside the rows, in the order they are
/// offered the room.
fn offers(
    store: &PartStore,
    rows: &[Row],
    exchanges: &[Exchange],
    joined: Vec<Joined>,
    settings: &PartSettings,
) -> Result<Vec<Offer>> {
    let mut out: Vec<Offer> = joined
        .into_iter()
        .map(|joined| Offer {
            row: joined.row,
            seq: joined.hit.piece.body.seq,
            rank: joined.rank,
            around: Around::Piece(joined.hit, joined.note),
            shown: None,
        })
        .collect();
    // Without grouping these are the other pieces of a small scope. They get
    // what the turns leave, and a turn keeps its name.
    let others = match settings.group_exchanges {
        true => Vec::new(),
        false => std::mem::take(&mut out),
    };
    let mut last = Vec::new();
    for (row, (held, around)) in rows.iter().zip(exchanges).enumerate() {
        let body = &held.hit.piece.body;
        for (place, seq) in [
            (Place::Opening, around.opening),
            (Place::Closing, around.closing),
            (Place::Next, around.next),
        ] {
            let Some(seq) = seq else { continue };
            // A part that the hit already shows whole is not said again.
            let parts: Vec<_> = store
                .spoken(body.conv, seq)?
                .into_iter()
                .filter(|part| part.id != body.id || !held.hit.piece.is_whole())
                .collect();
            if parts.is_empty() {
                continue;
            }
            let own = seq == body.seq;
            let offer = Offer {
                row,
                seq,
                rank: 0,
                around: Around::Turn {
                    place,
                    parts: parts.iter().map(|part| part.id).collect(),
                    text: parts
                        .iter()
                        .map(|part| crate::redact::redact_secrets(part.text.trim()))
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                },
                shown: None,
            };
            // The rest of the hit's own message adds no other message: it gets
            // what the others leave.
            if own {
                last.push(offer);
            } else {
                out.push(offer);
            }
        }
    }
    match settings.fill {
        Fill::Hit => out.sort_by_key(|offer| offer.row),
        Fill::Short => out.sort_by_key(|offer| offer.text().len()),
        Fill::Turns => out.sort_by_key(|offer| match offer.is_turn() {
            true => (false, offer.row),
            false => (true, offer.rank),
        }),
        Fill::Rows => out.sort_by_key(|offer| match offer.is_turn() {
            true => (true, offer.row),
            false => (false, offer.rank),
        }),
    }
    out.extend(last);
    out.extend(others);
    Ok(out)
}

/// What is on the page already, so nothing is said twice.
#[derive(Default)]
struct Said {
    /// Parts shown whole.
    parts: HashSet<i64>,
    /// Pieces shown.
    pieces: HashSet<i64>,
    /// Messages that are some row's own hit: `(conversation, seq)`.
    hits: HashSet<(i64, i64)>,
}

impl Said {
    fn knows(&self, offer: &Offer, row: &Row) -> bool {
        match &offer.around {
            Around::Turn { parts, .. } => {
                let body = &row.hit.piece.body;
                // Another row shows this message as its own hit.
                let elsewhere =
                    offer.seq != body.seq && self.hits.contains(&(body.conv, offer.seq));
                elsewhere || parts.iter().all(|part| self.parts.contains(part))
            }
            Around::Piece(hit, _) => {
                self.pieces.contains(&hit.piece.id) || self.parts.contains(&hit.piece.body.id)
            }
        }
    }

    fn add(&mut self, offer: &Offer) {
        match &offer.around {
            Around::Turn { parts, .. } => self.parts.extend(parts),
            Around::Piece(hit, _) => {
                self.pieces.insert(hit.piece.id);
                if hit.piece.is_whole() {
                    self.parts.insert(hit.piece.body.id);
                }
            }
        }
    }
}

/// The largest cut that makes texts of these lengths fit `room` together.
fn cut_to_fit(lengths: &[usize], room: usize) -> usize {
    let (mut low, mut high) = (0, lengths.iter().copied().max().unwrap_or(0));
    while low < high {
        let cut = (low + high).div_ceil(2);
        let sum: usize = lengths.iter().map(|len| (*len).min(cut)).sum();
        if sum <= room {
            low = cut;
        } else {
            high = cut - 1;
        }
    }
    low
}

/// The project all of `rows` are of, if they are of one.
fn one_project(rows: &[Row]) -> Option<&str> {
    let first = rows.first()?.project.as_str();
    rows.iter().all(|row| row.project == first).then_some(first)
}

/// What stands above and below the rows. A project all rows share is named
/// once; a weak page says so where the hint for a better question looks.
fn frame(rows: usize, top: f32, about: &About<'_>, project: Option<&str>) -> (String, String) {
    let (relevance, score) = if about.reranked {
        (
            crate::format::relevance_label(top),
            format!(", top score: {top:.3}"),
        )
    } else {
        ("unrated", String::new())
    };
    let head = format!(
        "🎯 RESULTS: {rows} matches ({relevance} relevance{score})\n\n<search>\n  <results>\n"
    );
    let weak = if relevance == "weak" {
        "  <summary relevance=\"weak\">\n  </summary>\n"
    } else {
        ""
    };
    let project = project.map_or_else(String::new, |project| {
        format!("    <project>{}</project>\n", escape(project))
    });
    let vectors = about.vectors.map_or_else(String::new, |share| {
        format!("    <vectors>{share}% of passages are searched by meaning so far, the others by their words only.</vectors>\n")
    });
    let offset = match about.skip {
        0 => String::new(),
        skip => format!("    <offset>{skip}</offset>\n"),
    };
    let foot = format!(
        "  </results>\n{weak}  <meta>\n    <scope>{}</scope>\n{offset}    <count>{rows}</count>\n    <index>message-parts</index>\n{vectors}{project}  </meta>\n</search>\n",
        escape(about.scope),
    );
    (head, foot)
}

/// The full text of every part the page may take a stretch of.
fn bodies(rows: &[Row], offers: &[Offer]) -> HashMap<i64, String> {
    let mut out = HashMap::new();
    for row in rows {
        let body = &row.hit.piece.body;
        out.insert(body.id, body.text.clone());
    }
    for offer in offers {
        match &offer.around {
            Around::Piece(hit, _) => {
                out.insert(hit.piece.body.id, hit.piece.body.text.clone());
            }
            // A turn of one part is that part.
            Around::Turn { parts, text, .. } => {
                if let [part] = parts[..] {
                    out.entry(part).or_insert_with(|| text.clone());
                }
            }
        }
    }
    out
}

/// The page of `hits`, at most `room` characters long.
pub fn build(
    store: &PartStore,
    hits: Vec<Hit>,
    about: &About<'_>,
    settings: &PartSettings,
    facts: &dyn Fn(&Hit) -> Facts,
    room: usize,
) -> Result<String> {
    let top = hits.iter().map(|hit| hit.score).fold(0.0, f32::max);
    let (mut rows, mut exchanges, mut joined) =
        rows(store, hits, about.limit, about.all, settings, facts)?;
    for row in &mut rows {
        scrub_hit(&mut row.hit);
    }
    for item in &mut joined {
        scrub_hit(&mut item.hit);
    }
    // Every word of the question marks the stretch worth showing.
    let asked = words::different(about.query);
    // Every row's place, without its text. Rows go from the end if even short
    // texts do not fit.
    let (head, foot, places, cut) = loop {
        let project = one_project(&rows);
        let (head, foot) = frame(rows.len(), top, about, project);
        let places: Vec<(String, String)> = rows
            .iter()
            .enumerate()
            .map(|(rank, row)| (row.head(rank, about, project.is_some(), false), row.tail()))
            .collect();
        let wrap = MARKS.len() + "\n    </r>\n".len();
        let taken: usize = chars(&head)
            + chars(&foot)
            + places
                .iter()
                .map(|(head, tail)| chars(head) + chars(tail) + wrap)
                .sum::<usize>();
        let lengths: Vec<usize> = rows
            .iter()
            .map(|row| chars(&verbatim(row.hit.piece.text())) - MARKS.len())
            .collect();
        let available = room.saturating_sub(taken);
        let mut cut = cut_to_fit(&lengths, available);
        // Reserve the XML attribute only for hits that may need it. A smaller
        // cut can make more hits partial, so converge before filling context.
        loop {
            let partial = rows
                .iter()
                .zip(&lengths)
                .filter(|(row, len)| !row.hit.piece.is_whole() || **len > cut)
                .count();
            let next = cut_to_fit(&lengths, available.saturating_sub(partial * PARTIAL.len()));
            if next == cut {
                break;
            }
            cut = next;
        }
        let fits = lengths.iter().all(|len| cut >= (*len).min(LEAST_HIT_CHARS));
        if fits || rows.is_empty() {
            break (head, foot, places, cut);
        }
        rows.pop();
        exchanges.pop();
        joined.retain(|joined| joined.row < rows.len());
    };
    let excerpts: Vec<String> = rows
        .iter()
        .map(|row| {
            let mut most = cut;
            loop {
                let text = stretch(row.hit.piece.text(), &asked, most);
                // A text with a closing mark in it grows when it is split.
                if chars(&verbatim(&text)) <= cut + MARKS.len() || most == 0 {
                    return text;
                }
                most -= 1;
            }
        })
        .collect();
    let partial = rows
        .iter()
        .zip(&excerpts)
        .filter(|(row, text)| text.trim() != row.hit.piece.body.text.trim())
        .count();
    let used: usize = partial * PARTIAL.len()
        + chars(&head)
        + chars(&foot)
        + excerpts
            .iter()
            .map(|text| chars(&verbatim(text)) + "\n".len())
            .sum::<usize>()
        + places
            .iter()
            .map(|(head, tail)| chars(head) + chars(tail) + "    </r>\n".len())
            .sum::<usize>();
    let mut left = room.saturating_sub(used);

    let mut offers = offers(store, &rows, &exchanges, joined, settings)?;
    let mut said = Said::default();
    for row in &rows {
        let piece = &row.hit.piece;
        said.hits.insert((piece.body.conv, piece.body.seq));
        said.pieces.insert(piece.id);
        if piece.is_whole() {
            said.parts.insert(piece.body.id);
        }
    }
    let longest = match settings.turn_chars {
        0 => usize::MAX,
        most => most,
    };
    let mut waiting = Vec::new();
    for (at, offer) in offers.iter_mut().enumerate() {
        if said.knows(offer, &rows[offer.row]) {
            continue;
        }
        let block = offer.block(&rows[offer.row].facts, offer.text());
        if chars(offer.text()) <= longest && chars(&block) <= left {
            left -= chars(&block);
            said.add(offer);
            let text = offer.text().to_owned();
            offer.shown = Some(text);
        } else {
            waiting.push(at);
        }
    }
    for (done, &at) in waiting.iter().enumerate() {
        let offer = &offers[at];
        if said.knows(offer, &rows[offer.row]) {
            continue;
        }
        let share = left / (waiting.len() - done);
        let facts = &rows[offer.row].facts;
        let mark = offer.mark(facts, offer.text());
        let around = chars(&offer.block(facts, "")) + 8 + mark.map_or(0, |mark| chars(&mark));
        let most = share
            .max(settings.least_turn_chars + around)
            .min(left)
            .saturating_sub(around)
            .min(longest);
        if most < settings.least_turn_chars {
            continue;
        }
        let text = stretch(offer.text(), &asked, most);
        let block = offer.block(facts, &text);
        if chars(&block) <= left {
            left -= chars(&block);
            offers[at].shown = Some(text);
        }
    }

    offers.sort_by_key(|offer| (offer.row, offer.seq, offer.rank));
    // The page is chosen; only now are hits of one exchange put together, so
    // nothing chosen is lost and the result is never longer.
    let mut entries: Vec<Vec<usize>> = Vec::new();
    let mut entry_of: HashMap<(i64, i64), usize> = HashMap::new();
    for (at, (row, around)) in rows.iter().zip(&exchanges).enumerate() {
        let key = around.key(&row.hit);
        match entry_of.get(&key).filter(|_| settings.merge_exchanges) {
            Some(&entry) => entries[entry].push(at),
            None => {
                entry_of.insert(key, entries.len());
                entries.push(vec![at]);
            }
        }
    }
    let project = one_project(&rows);
    let (mut page, foot) = frame(entries.len(), top, about, project);
    let bodies = bodies(&rows, &offers);
    for (rank, held) in entries.iter().enumerate() {
        let mut entry: Vec<Shown> = Vec::new();
        for (nth, &at) in held.iter().enumerate() {
            if nth == 0 {
                entry.push(Shown {
                    turn: None,
                    parts: vec![rows[at].hit.piece.body.id],
                    text: excerpts[at].clone(),
                    whole: 0,
                    after: places[at].1.clone(),
                });
            } else {
                entry.push(rows[at].beside(&excerpts[at]));
            }
            let facts = &rows[at].facts;
            entry.extend(
                offers
                    .iter()
                    .filter(|offer| offer.row == at)
                    .filter_map(|offer| offer.shown.as_deref().map(|text| offer.said(facts, text))),
            );
        }
        join_pieces(&mut entry, &bodies);
        let marked: Vec<String> = offers
            .iter()
            .filter(|offer| held.contains(&offer.row))
            .filter_map(|offer| offer.mark(&rows[offer.row].facts, offer.shown.as_deref()?))
            .collect();
        mark_once(&mut entry, &marked);
        let first = &rows[held[0]];
        let body = &first.hit.piece.body;
        let complete = entry
            .iter()
            .any(|shown| shown.parts.contains(&body.id) && is_complete(shown, &body.text));
        page.push_str(&first.head(rank, about, project.is_some(), !complete));
        for shown in &entry {
            page.push_str(&shown.render());
        }
        page.push_str("    </r>\n");
    }
    page.push_str(&foot);
    debug_assert!(
        chars(&page) <= room || rows.is_empty(),
        "the page is too long"
    );
    Ok(page)
}

/// Whether a hit's text is a person's, for a page that ranks by voice.
pub fn is_users(hit: &Hit) -> bool {
    hit.piece.body.role == Role::User
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
