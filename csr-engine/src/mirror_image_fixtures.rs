//! Enlarge the existing one-pixel fixtures *inside* their containers.
use base64::{engine::general_purpose::STANDARD, Engine as _};

pub(super) const ONE_PIXEL_DQT_JPEG: &str = "/9j/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAABAAEBAREA/8QAJgABAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAAPwA//9k=";

pub(crate) fn fake_google_key() -> String {
    format!("{}{}", "AIza", "B".repeat(35))
}

pub(super) const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAADUlEQVR4AQECAP3/AAAAAgABfgUN0gAAAABJRU5ErkJggg==";
pub(super) const GIF: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs=";
pub(super) const WEBP: &str = "UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA";

// Put the synthetic key at a base64 quantum boundary inside an opaque chunk.
fn embed_key(data: &mut [u8], start: usize) {
    let offset = (3 - start % 3) % 3;
    let key = STANDARD.decode(format!("{}A", fake_google_key())).unwrap();
    data[offset..offset + key.len()].copy_from_slice(&key);
}

pub(crate) fn make_png(encoded_len: usize) -> String {
    let bytes = STANDARD.decode(PNG).unwrap();
    let len = encoded_len / 4 * 3 - 2 - bytes.len() - 12;
    let mut chunk = Vec::from((len as u32).to_be_bytes());
    chunk.extend_from_slice(b"teSt"); // private ancillary chunk
    chunk.resize(8 + len, 0);
    embed_key(&mut chunk[8..], 33 + 8);
    let mut crc = u32::MAX;
    for &byte in &chunk[4..] {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    chunk.extend_from_slice(&(!crc).to_be_bytes());
    STANDARD.encode([&bytes[..33], &chunk, &bytes[33..]].concat())
}

pub(super) fn jpeg_with_comments(base: &[u8], target_len: usize) -> Vec<u8> {
    let mut bytes = Vec::from(&base[..2]);
    // Keep the original first segment and its declared length intact.
    let end = 4 + usize::from(u16::from_be_bytes([base[4], base[5]]));
    bytes.extend_from_slice(&base[2..end]);
    let mut extra = target_len - base.len();
    while extra > 0 {
        // Leave enough for another complete comment if one is needed.
        let size = if extra > 65_537 { 65_500 } else { extra };
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.extend_from_slice(&((size - 2) as u16).to_be_bytes());
        let start = bytes.len();
        bytes.resize(start + size - 4, 0);
        extra -= size;
    }
    bytes.extend_from_slice(&base[end..]);
    bytes
}

fn jpeg_bytes(encoded_len: usize) -> Vec<u8> {
    let base = STANDARD.decode(ONE_PIXEL_DQT_JPEG).unwrap();
    let mut jfif = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0".to_vec();
    jfif.extend_from_slice(&base[2..]);
    jpeg_with_comments(&jfif, encoded_len / 4 * 3 - 1)
}

pub(crate) fn make_jpeg(encoded_len: usize) -> String {
    STANDARD.encode(jpeg_bytes(encoded_len))
}

pub(super) fn jpeg_with_key(encoded_len: usize) -> String {
    let mut bytes = jpeg_bytes(encoded_len);
    // First COM payload follows the 20-byte tagged prefix and 4-byte header.
    embed_key(&mut bytes[24..], 24);
    STANDARD.encode(bytes)
}

pub(super) fn large_gif(encoded: &str, encoded_len: usize) -> String {
    let mut bytes = STANDARD.decode(encoded).unwrap();
    let trailer = bytes.pop().unwrap();
    if &bytes[..6] == b"GIF87a" {
        // 87a predates the comment extension. Repeat the complete image block.
        let frame = bytes[19..].to_vec();
        while bytes.len() < encoded_len * 3 / 4 {
            bytes.extend_from_slice(&frame);
        }
        bytes.push(trailer);
        return STANDARD.encode(bytes);
    }
    bytes.extend_from_slice(&[0x21, 0xfe]); // comment extension
    for block in vec![b' '; encoded_len * 3 / 4].chunks(255) {
        bytes.push(block.len() as u8);
        bytes.extend_from_slice(block);
    }
    bytes.extend_from_slice(&[0, trailer]);
    STANDARD.encode(bytes)
}

pub(super) fn make_webp(encoded_len: usize) -> String {
    let base = STANDARD.decode(WEBP).unwrap();
    let mut bytes = Vec::from(&base[..12]);
    // Extended 1x1 still with an XMP packet after the VP8 image.
    bytes.extend_from_slice(b"VP8X\x0a\0\0\0\x04\0\0\0\0\0\0\0\0\0");
    bytes.extend_from_slice(&base[12..]);
    bytes.extend_from_slice(b"XMP ");
    let mut packet = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'>".to_vec();
    packet.resize(encoded_len * 3 / 4, b' ');
    packet.extend_from_slice(b"</x:xmpmeta>");
    bytes.extend_from_slice(&(packet.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&packet);
    if packet.len() % 2 == 1 {
        bytes.push(0);
    }
    let size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&size.to_le_bytes());
    STANDARD.encode(bytes)
}
