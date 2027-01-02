//! The chunk ids of a generation, in 20 bytes a row.
//!
//! The daemon looks ids up both ways: the id of a row the graph found, and the
//! row of an id. A `String` per row and a map beside it held 333 MB for 2.08
//! million rows, a third of the daemon's memory (measured 2026-12-25). Chunk
//! ids are UUIDs: 16 bytes each, and one list of rows in the order of their
//! ids. Any other id is kept as text beside them.

use std::collections::HashMap;
use std::io::BufRead;

type Key = [u8; 16];

/// Row to id and id to row of one generation. Rows never change.
pub struct Ids {
    keys: Vec<Key>,
    /// The ids that are not UUIDs as this program writes them, by row.
    texts: HashMap<u32, Box<str>>,
    /// Every row, by key.
    by_key: Vec<u32>,
}

/// The 16 bytes of an id written the way [`text_of`] writes it.
fn uuid_of(id: &str) -> Option<Key> {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    let digit = |at: usize| match bytes[at] {
        c @ b'0'..=b'9' => Some(c - b'0'),
        c @ b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let (mut key, mut at) = ([0; 16], 0);
    for (n, out) in key.iter_mut().enumerate() {
        if matches!(n, 4 | 6 | 8 | 10) {
            if bytes[at] != b'-' {
                return None;
            }
            at += 1;
        }
        *out = digit(at)? << 4 | digit(at + 1)?;
        at += 2;
    }
    Some(key)
}

fn text_of(key: &Key) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(36);
    for (n, byte) in key.iter().enumerate() {
        if matches!(n, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        text.push(HEX[usize::from(byte >> 4)] as char);
        text.push(HEX[usize::from(byte & 15)] as char);
    }
    text
}

/// Where any other id stands among the keys. Two ids may share one: a lookup
/// compares the text.
fn key_of(id: &str) -> Key {
    let mut key = [0; 16];
    key.copy_from_slice(&blake3::hash(id.as_bytes()).as_bytes()[..16]);
    key
}

impl Ids {
    /// One id per line.
    pub(super) fn read(lines: impl BufRead, rows: usize) -> std::io::Result<Self> {
        let (mut keys, mut texts) = (Vec::with_capacity(rows), HashMap::new());
        for line in lines.lines() {
            let id = line?;
            keys.push(uuid_of(&id).unwrap_or_else(|| {
                texts.insert(keys.len() as u32, id.as_str().into());
                key_of(&id)
            }));
        }
        let mut by_key: Vec<u32> = (0..keys.len() as u32).collect();
        by_key.sort_unstable_by_key(|&row| keys[row as usize]);
        Ok(Self {
            keys,
            texts,
            by_key,
        })
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<String> {
        let key = self.keys.get(row)?;
        Some(match self.texts.get(&(row as u32)) {
            Some(text) => text.to_string(),
            None => text_of(key),
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = String> + '_ {
        (0..self.len()).filter_map(|row| self.get(row))
    }

    pub fn row_of(&self, id: &str) -> Option<u32> {
        let uuid = uuid_of(id);
        let key = uuid.unwrap_or_else(|| key_of(id));
        let first = self
            .by_key
            .partition_point(|&row| self.keys[row as usize] < key);
        self.by_key[first..]
            .iter()
            .copied()
            .take_while(|&row| self.keys[row as usize] == key)
            .find(|row| self.texts.get(row).map(|text| &**text) == uuid.is_none().then_some(id))
    }
}
