//! Independent evidence for a replacement: decode pixels with the image
//! codecs, and require the first container to end at the last decoded byte.
//! A codec alone may stop as soon as it has produced its pixels.
use anyhow::{Context, Result};
use image::{AnimationDecoder, ImageDecoder, ImageFormat};
use std::io::Cursor;

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, tail) = bytes.split_at_checked(n)?;
    *bytes = tail;
    Some(head)
}

fn png_end(mut bytes: &[u8]) -> Option<()> {
    take(&mut bytes, 8)?;
    loop {
        let n = u32::from_be_bytes(take(&mut bytes, 4)?.try_into().ok()?) as usize;
        let kind = take(&mut bytes, 4)?;
        take(&mut bytes, n)?;
        take(&mut bytes, 4)?;
        if kind == b"IEND" {
            return (n == 0 && bytes.is_empty()).then_some(());
        }
    }
}

fn gif_table(bytes: &mut &[u8], flags: u8) -> Option<()> {
    if flags & 0x80 != 0 {
        take(bytes, 3 << ((flags & 7) + 1))?;
    }
    Some(())
}

fn gif_end(mut bytes: &[u8]) -> Option<()> {
    let header = take(&mut bytes, 13)?;
    gif_table(&mut bytes, header[10])?;
    loop {
        match take(&mut bytes, 1)?[0] {
            0x3b => return bytes.is_empty().then_some(()),
            0x21 => {
                take(&mut bytes, 1)?;
            }
            0x2c => {
                let descriptor = take(&mut bytes, 9)?;
                gif_table(&mut bytes, descriptor[8])?;
                take(&mut bytes, 1)?;
            }
            _ => return None,
        }
        loop {
            let n = take(&mut bytes, 1)?[0];
            if n == 0 {
                break;
            }
            take(&mut bytes, usize::from(n))?;
        }
    }
}

fn jpeg_end(mut bytes: &[u8]) -> Option<()> {
    take(&mut bytes, 2)?;
    let mut entropy = false;
    loop {
        if entropy {
            let n = bytes.iter().position(|&b| b == 0xff)?;
            take(&mut bytes, n)?;
        }
        if take(&mut bytes, 1)? != [0xff] {
            return None;
        }
        let marker = loop {
            let b = take(&mut bytes, 1)?[0];
            if b != 0xff {
                break b;
            }
        };
        match marker {
            0xd9 => return bytes.is_empty().then_some(()),
            0 | 0xd0..=0xd7 if entropy => continue,
            0 | 0xd0..=0xd8 => return None,
            _ => {
                let n = u16::from_be_bytes(take(&mut bytes, 2)?.try_into().ok()?);
                take(&mut bytes, usize::from(n.checked_sub(2)?))?;
                entropy = marker == 0xda;
            }
        }
    }
}

pub(super) fn verify_image(bytes: &[u8]) -> Result<&'static str> {
    let format = image::guess_format(bytes)?;
    let (name, end) = match format {
        ImageFormat::Png => ("png", png_end(bytes)),
        ImageFormat::Gif => ("gif", gif_end(bytes)),
        ImageFormat::Jpeg => ("jpeg", jpeg_end(bytes)),
        ImageFormat::WebP => {
            let size = u32::from_le_bytes(bytes.get(4..8).context("short RIFF")?.try_into()?);
            (
                "webp",
                (usize::try_from(size)? == bytes.len() - 8).then_some(()),
            )
        }
        _ => anyhow::bail!("unsupported image format"),
    };
    end.context("image does not occupy the entire base64 run")?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 << 20);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    if format == ImageFormat::Gif {
        let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
        decoder.set_limits(limits)?;
        let mut frames = decoder.into_frames();
        frames.next().context("GIF has no frames")??;
        for frame in frames {
            frame?;
        }
    } else {
        let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
        reader.limits(limits);
        reader
            .decode()
            .context("image pixels could not be decoded")?;
    }
    Ok(name)
}
