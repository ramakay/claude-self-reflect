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

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "2f1e4e2e-e6de-5ac8-b594-813999836bc6";

    #[test]
    fn every_id_comes_back_as_written_and_finds_its_row() {
        let ids = [
            UUID,
            "chunk-7",
            "2F1E4E2E-E6DE-5AC8-B594-813999836BC6",
            "2f1e4e2ee6de-5ac8-b594-813999836bc6-",
            "00000000-0000-0000-0000-000000000000",
            "ep:b\u{e9}ta",
            "",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
        ];
        let text = ids.join("\n") + "\n";
        let table = Ids::read(text.as_bytes(), 0).unwrap();
        assert_eq!(table.len(), ids.len());
        assert_eq!(table.texts.len(), 5, "only a plain UUID is packed");
        assert_eq!(table.iter().collect::<Vec<_>>(), ids);
        for (row, id) in ids.iter().enumerate() {
            assert_eq!(table.row_of(id), Some(row as u32), "{id}");
        }
        for unknown in ["chunk-8", "2f1e4e2e-e6de-5ac8-b594-813999836bc7", "x"] {
            assert_eq!(table.row_of(unknown), None, "{unknown}");
        }
        assert_eq!(table.get(ids.len()), None);
        let none = Ids::read(&b""[..], 0).unwrap();
        assert!(none.is_empty() && none.row_of(UUID).is_none());
    }

    #[test]
    fn a_row_costs_twenty_bytes() {
        let rows = 5_000;
        let text: String = (0..rows)
            .map(|row| text_of(&key_of(&row.to_string())) + "\n")
            .collect();
        let table = Ids::read(text.as_bytes(), rows).unwrap();
        assert!(table.texts.is_empty());
        let held = table.keys.capacity() * size_of::<Key>() + table.by_key.capacity() * 4;
        assert_eq!(held, rows * 20);
        for (row, id) in table.iter().enumerate() {
            assert_eq!(table.row_of(&id), Some(row as u32));
        }
    }
}
