use super::{
    emit_codex_row,
    mirror_tail::{Saved, Writer},
};
use crate::{engine::Engine, import::codex_rollout::RolloutReader};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{
    fs::File,
    io::{BufReader, ErrorKind, Read, Seek, SeekFrom},
    os::unix::fs::{FileExt, MetadataExt},
    path::Path,
};

const ANCHOR_BYTES: u64 = 4096;

/// Codex appends to a live rollout. Rotation or truncation invalidates the
/// parser and compressed prefix together. Check both ends of the consumed
/// range to catch the usual in-place truncate-and-regrow case as well.
#[derive(PartialEq)]
pub(super) struct Anchors {
    head: blake3::Hash,
    tail: blake3::Hash,
}

impl Anchors {
    pub(super) fn read(file: &File, end: u64) -> Result<Self> {
        let mut head = vec![0; end.min(ANCHOR_BYTES) as usize];
        file.read_exact_at(&mut head, 0)?;
        let mut tail = vec![0; head.len()];
        file.read_exact_at(&mut tail, end - head.len() as u64)?;
        Ok(Self {
            head: blake3::hash(&head),
            tail: blake3::hash(&tail),
        })
    }
}

pub(super) struct Cursor {
    parser: RolloutReader,
    previous: Value,
    identity: (u64, u64),
    seen_len: u64,
    offset: u64,
    anchors: Anchors,
    id: String,
    mirror: Saved,
}

pub(super) fn capture(
    engine: &Engine,
    path: &Path,
    prior: Option<Cursor>,
) -> Result<Option<Cursor>> {
    if crate::mirror::mirror_disabled() {
        return Ok(None);
    }
    let mut input = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = input.metadata()?;
    let identity = (metadata.dev(), metadata.ino());
    let seen_len = metadata.len();
    let mut resume = None;
    if let Some(prior) = prior {
        if prior.identity == identity
            && seen_len > prior.seen_len
            && Anchors::read(&input, prior.offset)? == prior.anchors
        {
            if let Some(mirror) = prior.mirror.open(
                engine.storage(),
                engine.data_dir(),
                &format!("agent-codex/{}.jsonl", prior.id),
            )? {
                resume = Some((prior, mirror));
            }
        }
    }
    let (mut parser, mut previous, offset, old, prefix) = match resume {
        Some((prior, file)) => (
            prior.parser,
            prior.previous,
            prior.offset,
            Some((prior.id, prior.mirror)),
            Some(file),
        ),
        None => (RolloutReader::new(), Value::Null, 0, None, None),
    };
    input.seek(SeekFrom::Start(offset))?;
    let mut writer = Writer::new(
        engine.data_dir(),
        prefix
            .zip(old.as_ref())
            .map(|(file, (_, saved))| (file, &saved.end, &saved.end)),
    )?;
    let mut id = String::new();
    let mut end = offset;
    let boundary = writer.encode(|emit| {
        (id, end) = parser.read_mirror_tail(
            path,
            &mut BufReader::new((&mut input).take(seen_len - offset)),
            offset,
            |row| emit_codex_row(&mut previous, row, emit),
        )?;
        Ok(())
    })?;
    if end == 0 {
        return Ok(None);
    }
    ensure!(
        crate::companion::paths::valid_id(&id),
        "invalid vendor session id"
    );
    let anchors = Anchors::read(&input, end)?;
    let mirror = match old {
        Some((old_id, _)) if old_id != id => return capture(engine, path, None),
        Some((_, saved)) if saved.end.same_text(&boundary) => saved,
        _ => writer.install(engine, &format!("agent-codex/{id}.jsonl"))?,
    };
    Ok(Some(Cursor {
        parser,
        previous,
        identity,
        seen_len,
        offset: end,
        anchors,
        id,
        mirror,
    }))
}
