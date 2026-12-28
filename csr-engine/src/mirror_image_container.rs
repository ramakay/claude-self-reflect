//! Walk image framing in fixed-size base64 blocks. Only JPEG table and frame
//! segments need scratch storage, each bounded by a 16-bit length.
use base64::{engine::general_purpose::STANDARD, Engine as _};

struct Reader<'a> {
    encoded: &'a [u8],
    block: [u8; 3072],
    pos: usize,
    end: usize,
    remaining: usize,
}

impl Reader<'_> {
    fn available(&mut self) -> Option<&[u8]> {
        if self.pos == self.end {
            let n = self.encoded.len().min(4096);
            if n == 0 {
                return None;
            }
            let (group, rest) = self.encoded.split_at(n);
            self.end = STANDARD.decode_slice(group, &mut self.block).ok()?;
            self.pos = 0;
            self.encoded = rest;
        }
        Some(&self.block[self.pos..self.end])
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        self.remaining -= n;
    }

    fn visit(&mut self, mut n: usize, mut f: impl FnMut(&[u8])) -> Option<()> {
        if n > self.remaining {
            return None;
        }
        while n > 0 {
            let buf = self.available()?;
            let used = buf.len().min(n);
            f(&buf[..used]);
            self.consume(used);
            n -= used;
        }
        Some(())
    }

    fn read<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut out = [0; N];
        let mut offset = 0;
        self.visit(N, |bytes| {
            out[offset..offset + bytes.len()].copy_from_slice(bytes);
            offset += bytes.len();
        })?;
        Some(out)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.read::<1>()?[0])
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.visit(n, |_| {})
    }
}

pub(super) fn complete(format: &str, run: &[u8]) -> bool {
    if !run.len().is_multiple_of(4) {
        return false;
    }
    // Each refill validates whole quartets, including canonical final pad bits.
    let padding = run.iter().rev().take_while(|&&b| b == b'=').count();
    if padding > 2 || run[..run.len() - padding].contains(&b'=') {
        return false;
    }
    let mut r = Reader {
        encoded: run,
        block: [0; 3072],
        pos: 0,
        end: 0,
        remaining: run.len() / 4 * 3 - padding,
    };
    let walked = match format {
        "png" => png(&mut r),
        "jpeg" => jpeg(&mut r),
        "gif" => gif(&mut r),
        "webp" => webp(&mut r),
        _ => None,
    };
    walked.is_some() && r.remaining == 0
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut x = i as u32;
        let mut bit = 0;
        while bit < 8 {
            x = (x >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(x & 1));
            bit += 1;
        }
        table[i] = x;
        i += 1;
    }
    table
};

fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc = (crc >> 8) ^ CRC_TABLE[((crc as u8) ^ b) as usize];
    }
    crc
}

fn png(r: &mut Reader<'_>) -> Option<()> {
    r.skip(16)?; // signature and first IHDR length/type checked by header_format
    let ihdr = r.read::<13>()?;
    let crc = crc_update(crc_update(u32::MAX, b"IHDR"), &ihdr);
    let depth = ihdr[8];
    let color = ihdr[9];
    let valid_depth = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if !valid_depth
        || ihdr[..4] == [0; 4]
        || ihdr[4..8] == [0; 4]
        || ihdr[0] >= 128
        || ihdr[4] >= 128
        || ihdr[10..12] != [0; 2]
        || ihdr[12] > 1
        || u32::from_be_bytes(r.read()?) != !crc
    {
        return None;
    }
    let mut palette = false;
    let mut started = false;
    let mut ended = false;
    let mut data_len = 0usize;
    let mut zlib = [0; 2];
    loop {
        let size = u32::from_be_bytes(r.read()?) as usize;
        let kind = r.read::<4>()?;
        if size > i32::MAX as usize
            || !kind.iter().all(u8::is_ascii_alphabetic)
            || !kind[2].is_ascii_uppercase()
        {
            return None;
        }
        match &kind {
            b"PLTE"
                if !started
                    && !palette
                    && !matches!(color, 0 | 4)
                    && (3..=768).contains(&size)
                    && size.is_multiple_of(3)
                    && (color != 3 || size / 3 <= 1usize << depth) =>
            {
                palette = true
            }
            b"IDAT" if !ended && (color != 3 || palette) => started = true,
            b"IEND" if size == 0 && data_len >= 6 => {}
            b"acTL" | b"fcTL" | b"fdAT" => return None, // animated PNG has additional framing
            _ if kind[0].is_ascii_lowercase() => ended |= started,
            _ => return None,
        }
        let mut crc = crc_update(u32::MAX, &kind);
        r.visit(size, |part| {
            crc = crc_update(crc, part);
            if &kind == b"IDAT" {
                let copy = (2usize.saturating_sub(data_len)).min(part.len());
                if copy != 0 {
                    zlib[data_len..data_len + copy].copy_from_slice(&part[..copy]);
                }
                data_len += part.len();
            }
        })?;
        if u32::from_be_bytes(r.read()?) != !crc {
            return None;
        }
        if &kind == b"IEND" {
            return (zlib[0] & 15 == 8
                && zlib[0] >> 4 <= 7
                && zlib[1] & 32 == 0
                && u16::from_be_bytes(zlib).is_multiple_of(31))
            .then_some(());
        }
    }
}

fn sub_blocks(r: &mut Reader<'_>) -> Option<usize> {
    let mut total = 0;
    loop {
        let len = usize::from(r.byte()?);
        if len == 0 {
            return Some(total);
        }
        r.skip(len)?;
        total += len;
    }
}

fn le16(pair: &[u8]) -> u32 {
    u32::from(u16::from_le_bytes([pair[0], pair[1]]))
}

fn gif_table(r: &mut Reader<'_>, packed: u8) -> Option<usize> {
    let colors = if packed & 0x80 != 0 {
        2 << (packed & 7)
    } else {
        0
    };
    r.skip(colors * 3)?;
    Some(colors)
}

fn gif(r: &mut Reader<'_>) -> Option<()> {
    let is_89a = &r.read::<6>()? == b"GIF89a";
    let screen = r.read::<7>()?;
    let (width, height) = (le16(&screen), le16(&screen[2..]));
    let global = gif_table(r, screen[4])?;
    if width == 0 || height == 0 || (global != 0 && usize::from(screen[5]) >= global) {
        return None;
    }
    let mut has_image = false;
    let mut control = false;
    loop {
        match r.byte()? {
            0x2c => {
                let d = r.read::<9>()?;
                let (w, h) = (le16(&d[4..]), le16(&d[6..]));
                if w == 0
                    || h == 0
                    || le16(&d) + w > width
                    || le16(&d[2..]) + h > height
                    || d[8] & 0x18 != 0
                    || (gif_table(r, d[8])? == 0 && global == 0)
                    || !(2..=8).contains(&r.byte()?)
                    || sub_blocks(r)? == 0
                {
                    return None;
                }
                has_image = true;
                control = false;
            }
            0x21 if is_89a => match r.byte()? {
                0xf9 if !control => {
                    let gce = r.read::<6>()?;
                    if gce[0] != 4 || gce[1] >> 2 > 3 || gce[5] != 0 {
                        return None;
                    }
                    control = true;
                }
                0xff if r.byte()? == 11 => {
                    r.skip(11)?;
                    sub_blocks(r)?;
                }
                0xfe => {
                    sub_blocks(r)?;
                }
                _ => return None,
            },
            0x3b => return (has_image && !control).then_some(()),
            _ => return None,
        }
    }
}

// Baseline DCT, one scan containing every frame component. Other coding
// processes need different scan/table rules, so keep those transcripts.
fn jpeg(r: &mut Reader<'_>) -> Option<()> {
    r.skip(2)?;
    let mut quant = [false; 4];
    let mut huffman = [[false; 4]; 2];
    let mut frame = Vec::new();
    let mut segment = Vec::new();
    let mut restart = false;
    loop {
        if r.byte()? != 0xff {
            return None;
        }
        let mut marker = r.byte()?;
        while marker == 0xff {
            marker = r.byte()?;
        }
        let size = usize::from(u16::from_be_bytes(r.read()?)).checked_sub(2)?;
        if matches!(marker, 0xe0..=0xef | 0xfe) {
            r.skip(size)?;
            continue;
        }
        segment.clear();
        r.visit(size, |part| segment.extend_from_slice(part))?;
        let mut data = segment.as_slice();
        match marker {
            0xdb if !data.is_empty() => {
                while !data.is_empty() {
                    let (table, rest) = data.split_at_checked(65)?;
                    *quant.get_mut(usize::from(table[0]))? = true;
                    if table[1..].contains(&0) {
                        return None;
                    }
                    data = rest;
                }
            }
            0xc4 if !data.is_empty() => {
                while !data.is_empty() {
                    let (header, rest) = data.split_at_checked(17)?;
                    let class = usize::from(header[0] >> 4);
                    let id = usize::from(header[0] & 15);
                    let counts = &header[1..];
                    let n: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    let mut codes = 1i32;
                    for &count in counts {
                        codes = codes * 2 - i32::from(count);
                        if codes <= 0 {
                            return None;
                        }
                    }
                    if n == 0 || n > 256 {
                        return None;
                    }
                    *huffman.get_mut(class)?.get_mut(id)? = true;
                    data = rest.get(n..)?;
                }
            }
            0xc0 if frame.is_empty() => {
                let (header, components) = data.split_at_checked(6)?;
                let count = usize::from(header[5]);
                if header[0] != 8
                    || header[1..3] == [0; 2]
                    || header[3..5] == [0; 2]
                    || !(1..=4).contains(&count)
                    || components.len() != 3 * count
                {
                    return None;
                }
                for &[id, sampling, table] in components.as_chunks::<3>().0 {
                    if frame.iter().any(|&(seen, _)| seen == id)
                        || !(1..=4).contains(&(sampling >> 4))
                        || !(1..=4).contains(&(sampling & 15))
                        || table > 3
                    {
                        return None;
                    }
                    frame.push((id, table));
                }
            }
            0xdd if size == 2 => restart = data != [0, 0],
            0xda if !frame.is_empty() => {
                if size != 4 + 2 * frame.len()
                    || usize::from(data[0]) != frame.len()
                    || !data.ends_with(&[0, 63, 0])
                {
                    return None;
                }
                for &[id, tables] in data[1..size - 3].as_chunks::<2>().0 {
                    let index = frame.iter().position(|&(seen, _)| seen == id)?;
                    let (_, q) = frame.swap_remove(index);
                    if !quant[usize::from(q)]
                        || !*huffman[0].get(usize::from(tables >> 4))?
                        || !*huffman[1].get(usize::from(tables & 15))?
                    {
                        return None;
                    }
                }
                return jpeg_scan(r, restart);
            }
            _ => return None,
        }
    }
}

fn jpeg_scan(r: &mut Reader<'_>, restart: bool) -> Option<()> {
    let mut has_data = false;
    let mut next_restart = 0xd0;
    loop {
        let bytes = r.available()?;
        let Some(offset) = bytes.iter().position(|&b| b == 0xff) else {
            let n = bytes.len();
            r.consume(n);
            has_data = true;
            continue;
        };
        has_data |= offset > 0;
        r.consume(offset + 1);
        let mut marker = r.byte()?;
        if marker == 0 {
            has_data = true; // byte-stuffed entropy data
            continue;
        }
        while marker == 0xff {
            marker = r.byte()?;
        }
        if !has_data {
            return None;
        }
        match marker {
            0xd9 => return Some(()),
            m if restart && m == next_restart => {
                next_restart = 0xd0 + ((m + 1) & 7);
                has_data = false;
            }
            _ => return None,
        }
    }
}

fn le24(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0])
}

fn webp(r: &mut Reader<'_>) -> Option<()> {
    r.skip(4)?;
    if u32::from_le_bytes(r.read()?) as usize != r.remaining {
        return None;
    }
    r.skip(4)?; // WEBP checked by header_format
    let mut canvas = None;
    let mut flags = 0;
    let mut seen = 0;
    let mut image = false;
    while r.remaining != 0 {
        let kind = r.read::<4>()?;
        let n = u32::from_le_bytes(r.read()?) as usize;
        match &kind {
            b"VP8X" if !image && canvas.is_none() && n == 10 => {
                let h = r.read::<10>()?;
                flags = h[0];
                if flags & !0x3c != 0 || h[1..4] != [0; 3] {
                    return None; // only extended stills
                }
                canvas = Some((le24(&h[4..]) + 1, le24(&h[7..]) + 1));
            }
            b"VP8 " if !image && n > 10 => {
                let h = r.read::<10>()?;
                let tag = le24(&h);
                let partition = (tag >> 5) as usize;
                let dims = (le16(&h[6..]) & 0x3fff, le16(&h[8..]) & 0x3fff);
                if tag & 1 != 0
                    || tag & 0x10 == 0
                    || (tag >> 1) & 7 > 3
                    || h[3..6] != [0x9d, 1, 0x2a]
                    || partition == 0
                    || partition >= n - 10
                    || dims.0 == 0
                    || dims.1 == 0
                    || canvas.is_some_and(|c| c != dims)
                {
                    return None;
                }
                r.skip(n - 10)?;
                image = true;
            }
            b"VP8L" if !image && seen & 0x10 == 0 && n > 5 => {
                let h = r.read::<5>()?;
                let bits = u32::from_le_bytes([h[1], h[2], h[3], h[4]]);
                let dims = ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1);
                if h[0] != 0x2f || bits >> 29 != 0 || canvas.is_some_and(|c| c != dims) {
                    return None;
                }
                if canvas.is_some() && bits & (1 << 28) != 0 {
                    seen |= 0x10;
                }
                r.skip(n - 5)?;
                image = true;
            }
            _ if canvas.is_some() && n > 0 => {
                let flag = match &kind {
                    b"ICCP" if !image && seen == 0 => 0x20,
                    b"ALPH" if !image && n > 1 => 0x10,
                    b"EXIF" if image => 0x08,
                    b"XMP " if image => 0x04,
                    _ => return None,
                };
                if flags & flag == 0 || seen & flag != 0 {
                    return None;
                }
                seen |= flag;
                if flag == 0x10 {
                    let header = r.byte()?;
                    if header & 0xc0 != 0 || header & 3 > 1 || (header >> 4) & 3 > 1 {
                        return None;
                    }
                    let (w, h) = canvas?;
                    if header & 3 == 0 && u64::from(w) * u64::from(h) != (n - 1) as u64 {
                        return None;
                    }
                    r.skip(n - 1)?;
                } else {
                    r.skip(n)?;
                }
            }
            _ => return None,
        }
        if n % 2 == 1 && r.byte()? != 0 {
            return None;
        }
    }
    (image && seen == flags).then_some(())
}
