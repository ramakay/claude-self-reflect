use std::borrow::Cow;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{parse_keep_images, strip_line, KeepImagesForTest};

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const PNG_HEADER: &str = "iVBORw0KGgoAAAANSUhEUgAA";
const JPEG_HEADER: &str = "/9j/4AAQSkZJRgAB";
const GIF_HEADER: &str = "R0lGODlh";

fn pad_b64(prefix: &str, total_len: usize, suffix: &str) -> String {
    assert!(total_len >= prefix.len() + suffix.len());
    let fill = total_len - prefix.len() - suffix.len();
    let mut out = String::with_capacity(total_len);
    out.push_str(prefix);
    for idx in 0..fill {
        out.push(ALPHABET[(idx * 7 + 3) % ALPHABET.len()] as char);
    }
    out.push_str(suffix);
    out
}

fn make_png(total_len: usize) -> String {
    pad_b64(PNG_HEADER, total_len, "")
}

fn make_jpeg(total_len: usize) -> String {
    pad_b64(JPEG_HEADER, total_len, "")
}

fn make_gif(total_len: usize) -> String {
    pad_b64(GIF_HEADER, total_len, "")
}

fn make_webp(total_len: usize) -> String {
    let prefix = STANDARD.encode(b"RIFF\x24\x00\x00\x00WEBP");
    assert!(prefix.starts_with("UklGR"));
    assert_eq!(prefix.len(), 16);
    pad_b64(&prefix, total_len, "")
}

fn make_riff_wave(total_len: usize) -> String {
    let prefix = STANDARD.encode(b"RIFF\x24\x00\x00\x00WAVE");
    assert!(prefix.starts_with("UklGR"));
    pad_b64(&prefix, total_len, "")
}

fn expected_marker(format: &str, payload: &str) -> String {
    let digest = Sha256::digest(payload.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "[image omitted by Self-Reflect: {format} {} base64 chars sha256 {hex}]",
        payload.len()
    )
}

fn fake_google_key() -> String {
    format!("{}{}", "AIza", "B".repeat(35))
}

fn fake_github_token() -> String {
    format!("{}{}", "ghp_", "A".repeat(36))
}

#[test]
fn test_1_claude_image_block_keeps_structure_and_replaces_data() {
    let png = make_png(2048);
    let line = json!({
        "type": "user",
        "uuid": "u-1",
        "message": {
            "role": "user",
            "content": [
                {"type": "text", "text": "describe this"},
                {
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": "image/png",
                        "data": png,
                    }
                }
            ]
        }
    })
    .to_string();

    let stripped = strip_line(line.as_bytes());
    let out_str = std::str::from_utf8(&stripped).expect("utf-8 output");
    let parsed: Value = serde_json::from_str(out_str).expect("valid JSON");
    let block = &parsed["message"]["content"][1];
    assert_eq!(block["type"], "image");
    assert_eq!(block["source"]["type"], "base64");
    assert_eq!(block["source"]["media_type"], "image/png");
    assert_eq!(block["source"]["data"], expected_marker("png", &png));

    // Additional supported formats: GIF and WebP, while RIFF+WAVE is ignored.
    let gif = make_gif(1400);
    let webp = make_webp(1600);
    let wave = make_riff_wave(1600);
    let extra_line = json!({
        "gif": gif,
        "webp": webp,
        "wave": wave,
    })
    .to_string();
    let extra_stripped = strip_line(extra_line.as_bytes());
    let extra_parsed: Value = serde_json::from_slice(&extra_stripped).expect("valid JSON");
    assert_eq!(extra_parsed["gif"], expected_marker("gif", &gif));
    assert_eq!(extra_parsed["webp"], expected_marker("webp", &webp));
    assert_eq!(extra_parsed["wave"], wave);
}

#[test]
fn test_2_codex_stringified_tool_output_jpeg_preserves_outer_and_inner_json() {
    let jpeg = make_jpeg(2200);
    let inner = json!({
        "status": "ok",
        "screenshot": format!("data:image/jpeg;base64,{jpeg}"),
        "note": "captured viewport"
    })
    .to_string();
    let outer = json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": "call_1",
                "content": inner,
            }]
        }
    })
    .to_string();

    let stripped = strip_line(outer.as_bytes());
    let outer_parsed: Value = serde_json::from_slice(&stripped).expect("outer line parses as JSON");
    let inner_str = outer_parsed["message"]["content"][0]["content"]
        .as_str()
        .expect("inner tool output stays a JSON string");
    let inner_parsed: Value =
        serde_json::from_str(inner_str).expect("inner string parses as JSON after one unescape");
    assert_eq!(inner_parsed["status"], "ok");
    assert_eq!(inner_parsed["note"], "captured viewport");
    assert_eq!(
        inner_parsed["screenshot"],
        format!("data:image/jpeg;base64,{}", expected_marker("jpeg", &jpeg))
    );
}

#[test]
fn test_3_line_without_image_returns_borrowed_byte_identical() {
    let plain = json!({
        "type": "assistant",
        "message": {"content": [{"type": "text", "text": "hello world"}]}
    })
    .to_string();
    let out_plain = strip_line(plain.as_bytes());
    assert!(matches!(out_plain, Cow::Borrowed(_)));
    assert!(std::ptr::eq(out_plain.as_ref(), plain.as_bytes()));

    let non_image_b64 = pad_b64("QUJDRA", 2500, "");
    let long_non_image = json!({"blob": non_image_b64}).to_string();
    let out_long = strip_line(long_non_image.as_bytes());
    assert!(matches!(out_long, Cow::Borrowed(_)));
    assert!(std::ptr::eq(out_long.as_ref(), long_non_image.as_bytes()));
}

#[test]
fn test_4_short_run_1023_and_prefix_mention_unchanged() {
    let short_png = make_png(1023);
    let line_1023 = json!({"data": short_png}).to_string();
    let out_1023 = strip_line(line_1023.as_bytes());
    assert!(matches!(out_1023, Cow::Borrowed(_)));
    assert_eq!(out_1023.as_ref(), line_1023.as_bytes());

    let exact_padded = pad_b64(PNG_HEADER, 1024, "==");
    let line_1024 = json!({"data": exact_padded}).to_string();
    let out_1024 = strip_line(line_1024.as_bytes());
    let parsed_1024: Value = serde_json::from_slice(&out_1024).unwrap();
    assert_eq!(parsed_1024["data"], expected_marker("png", &exact_padded));

    let mention = json!({"text": "PNG files start with iVBORw0KGgo in base64"}).to_string();
    let out_mention = strip_line(mention.as_bytes());
    assert!(matches!(out_mention, Cow::Borrowed(_)));

    // Preceded by a base64 character (`x`): must not strip.
    let prefixed = format!("x{}", make_png(2048));
    let line_prefixed = json!({"data": prefixed}).to_string();
    let out_prefixed = strip_line(line_prefixed.as_bytes());
    assert!(matches!(out_prefixed, Cow::Borrowed(_)));
}

#[test]
fn test_5_idempotent() {
    let png = make_png(2048);
    let jpeg = make_jpeg(1500);
    let line = json!({"a": png, "b": jpeg}).to_string();
    let once = strip_line(line.as_bytes());
    assert!(matches!(once, Cow::Owned(_)));
    let twice = strip_line(once.as_ref());
    assert!(matches!(twice, Cow::Borrowed(_)));
    assert_eq!(twice.as_ref(), once.as_ref());
}

#[test]
fn test_6_google_api_key_pattern_in_image_not_redacted_through_scrub_lines() {
    let key_pattern = fake_google_key();
    let mut payload = make_png(1200);
    payload.push_str(&key_pattern);
    payload.push_str(&pad_b64("AAAA", 1000, ""));
    let line = json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "image",
                "source": {"type": "base64", "media_type": "image/png", "data": payload}
            }]
        }
    })
    .to_string();
    let mut batch = line.into_bytes();
    batch.push(b'\n');

    let scrubbed = crate::mirror::scrub_lines(&batch);
    let text = std::str::from_utf8(&scrubbed).expect("utf-8");
    assert!(
        !text.contains("secret redacted"),
        "image payload triggered secret redaction: {text}"
    );
    let expected = expected_marker("png", &payload);
    assert!(
        text.contains(&expected),
        "expected marker {expected} in {text}"
    );
    let parsed: Value = serde_json::from_str(text.trim_end()).expect("valid JSON");
    assert_eq!(parsed["message"]["content"][0]["source"]["data"], expected);
}

#[test]
fn test_7_real_secret_outside_image_on_same_line_is_redacted() {
    let gh_secret = fake_github_token();
    let google_secret = fake_google_key();
    let png = make_png(2048);
    let line = json!({
        "type": "user",
        "message": {
            "content": [
                {"type": "text", "text": format!("deploy with {gh_secret} and {google_secret}")},
                {
                    "type": "image",
                    "source": {"type": "base64", "media_type": "image/png", "data": png}
                }
            ]
        }
    })
    .to_string();
    let mut batch = line.into_bytes();
    batch.push(b'\n');

    let scrubbed = crate::mirror::scrub_lines(&batch);
    let text = std::str::from_utf8(&scrubbed).expect("utf-8");
    assert!(!text.contains(&gh_secret));
    assert!(!text.contains(&google_secret));
    assert!(text.contains("[secret redacted: github_token]"));
    assert!(text.contains("[secret redacted: google_api_key]"));
    let parsed: Value = serde_json::from_str(text.trim_end()).expect("valid JSON");
    assert_eq!(
        parsed["message"]["content"][1]["source"]["data"],
        expected_marker("png", &png)
    );
}

#[test]
fn test_8_kill_switch_restores_10_1_4_behavior() {
    assert!(parse_keep_images("1"));
    assert!(parse_keep_images("true"));
    assert!(parse_keep_images(" TRUE "));
    assert!(!parse_keep_images("0"));
    assert!(!parse_keep_images("false"));
    assert!(!parse_keep_images(""));

    let mut payload = make_png(1200);
    payload.push_str(&fake_google_key());
    let line = json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "image",
                "source": {"type": "base64", "media_type": "image/png", "data": payload}
            }]
        }
    })
    .to_string();
    let mut batch = line.as_bytes().to_vec();
    batch.push(b'\n');

    let off = KeepImagesForTest::set(false);
    let stripped_batch = crate::mirror::scrub_lines(&batch);
    let stripped_text = std::str::from_utf8(&stripped_batch).expect("utf-8");
    assert!(stripped_text.contains(&expected_marker("png", &payload)));
    assert!(!stripped_text.contains("secret redacted"));
    drop(off);

    let _on = KeepImagesForTest::set(true);
    let mut legacy = crate::mirror::scrub_line(line.as_bytes()).into_owned();
    legacy.push(b'\n');

    let scrubbed = crate::mirror::scrub_lines(&batch);
    assert_eq!(scrubbed, legacy);
    let legacy_text = std::str::from_utf8(&scrubbed).expect("utf-8");
    assert!(legacy_text.contains("[secret redacted: google_api_key]"));
    assert!(!legacy_text.contains("[image omitted by Self-Reflect:"));
}

#[test]
fn test_9_three_mixed_images_in_one_line() {
    let png1 = make_png(1500);
    let jpeg = pad_b64(JPEG_HEADER, 2048, "=");
    let png2 = pad_b64(PNG_HEADER, 3000, "==");
    let line = json!({
        "type": "user",
        "message": {
            "content": [
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": png1}},
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": jpeg}},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": png2}}
            ]
        }
    })
    .to_string();

    let stripped = strip_line(line.as_bytes());
    let parsed: Value = serde_json::from_slice(&stripped).expect("valid JSON");
    assert_eq!(
        parsed["message"]["content"][0]["source"]["data"],
        expected_marker("png", &png1)
    );
    assert_eq!(
        parsed["message"]["content"][1]["source"]["data"],
        expected_marker("jpeg", &jpeg)
    );
    assert_eq!(
        parsed["message"]["content"][2]["source"]["data"],
        expected_marker("png", &png2)
    );
}

#[test]
fn test_10_five_mb_line_with_images_is_fast() {
    let img1 = make_png(1_100_000);
    let img2 = make_jpeg(1_100_000);
    let img3 = make_png(1_100_000);
    let img4 = make_jpeg(1_100_000);
    let img5 = make_png(1_100_000);
    let line = json!({
        "type": "user",
        "padding": "text ".repeat(20_000),
        "images": [img1, img2, img3, img4, img5]
    })
    .to_string();
    assert!(line.len() > 5 * 1024 * 1024);

    let start = Instant::now();
    let stripped = strip_line(line.as_bytes());
    let elapsed = start.elapsed();
    eprintln!(
        "5 MiB line ({} bytes -> {} bytes) stripped in {:.2} ms",
        line.len(),
        stripped.len(),
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "5 MiB strip took {elapsed:?}"
    );
    let parsed: Value = serde_json::from_slice(&stripped).expect("valid JSON");
    assert_eq!(parsed["images"].as_array().unwrap().len(), 5);
}

#[test]
fn test_11_generated_valid_json_lines_stay_valid_json() {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for case in 0..300usize {
        let len = 1020 + (next_u64() as usize % 600);
        let pad = match next_u64() % 4 {
            0 => "",
            1 => "=",
            2 => "==",
            _ => "===",
        };
        let payload = match case % 6 {
            0 => pad_b64(PNG_HEADER, len, pad),
            1 => pad_b64(JPEG_HEADER, len, pad),
            2 => pad_b64(GIF_HEADER, len, pad),
            3 => {
                let prefix = STANDARD.encode(b"RIFF\x24\x00\x00\x00WEBP");
                pad_b64(&prefix, len, pad)
            }
            4 => format!("\\{}", pad_b64(JPEG_HEADER, len, pad)),
            _ => format!("data:image/jpeg;base64,{}", pad_b64(JPEG_HEADER, len, pad)),
        };

        let nested = json!({
            "case": case,
            "img": payload,
            "quote": "a\"b\\c\nd\te",
            "escaped_slash": format!("\\/{payload}"),
            "double_slash": format!("\\\\{payload}"),
        })
        .to_string();

        let row = json!({
            "type": if case % 2 == 0 { "user" } else { "assistant" },
            "case": case,
            "message": {
                "content": [
                    {"type": "text", "text": format!("prefix \"quote\" \\slash\\ \u{0007} {payload}")},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": payload}},
                    {"type": "tool_result", "content": nested},
                ]
            }
        });
        let raw = row.to_string();
        assert!(serde_json::from_str::<Value>(&raw).is_ok());

        let stripped = strip_line(raw.as_bytes());
        let parsed: Value = serde_json::from_slice(&stripped)
            .unwrap_or_else(|e| panic!("case {case} produced invalid JSON: {e}"));
        assert_eq!(parsed["case"], case);

        let twice = strip_line(&stripped);
        assert_eq!(twice.as_ref(), stripped.as_ref());
    }

    // Raw JSON with an escaped forward slash `\/9j/...` (odd backslash count)
    // must remain valid JSON rather than turning into `\[image omitted...]`.
    let raw_escaped_slash = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    assert!(serde_json::from_str::<Value>(&raw_escaped_slash).is_ok());
    let out_escaped = strip_line(raw_escaped_slash.as_bytes());
    assert!(serde_json::from_slice::<Value>(&out_escaped).is_ok());
}

#[test]
fn agent_transcripts_write_mirror_row_strips_codex_image_before_scrub() {
    let mut payload = make_jpeg(1200);
    payload.push_str(&fake_google_key());
    let inner = json!({
        "status": "ok",
        "image": format!("data:image/jpeg;base64,{payload}")
    })
    .to_string();
    let row = json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": "call_codex_1",
                "content": inner
            }]
        }
    });

    let mut out = Vec::new();
    crate::import::agent_transcripts::write_mirror_row(row, |part| {
        out.extend_from_slice(part);
        Ok(())
    })
    .expect("write_mirror_row succeeds");
    let text = std::str::from_utf8(&out).expect("utf-8");
    assert!(!text.contains("secret redacted"));
    let expected = expected_marker("jpeg", &payload);
    assert!(text.contains(&expected));

    let parsed_outer: Value = serde_json::from_str(text.trim_end()).expect("valid outer JSON");
    let inner_str = parsed_outer["message"]["content"][0]["content"]
        .as_str()
        .expect("inner JSON string");
    let parsed_inner: Value = serde_json::from_str(inner_str).expect("valid inner JSON");
    assert_eq!(
        parsed_inner["image"],
        format!("data:image/jpeg;base64,{expected}")
    );
}

#[test]
fn backslash_preceded_image_run_comes_back_unchanged_and_borrowed() {
    let single_slash = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    let out_single = strip_line(single_slash.as_bytes());
    assert!(matches!(out_single, Cow::Borrowed(_)));
    assert_eq!(out_single.as_ref(), single_slash.as_bytes());
    assert!(serde_json::from_slice::<Value>(&out_single).is_ok());

    let inner = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    let double_escaped_nested = json!({"inner": inner}).to_string();
    let out_nested = strip_line(double_escaped_nested.as_bytes());
    assert!(matches!(out_nested, Cow::Borrowed(_)));
    assert_eq!(out_nested.as_ref(), double_escaped_nested.as_bytes());
    let outer_parsed: Value = serde_json::from_slice(&out_nested).expect("valid outer JSON");
    let inner_str = outer_parsed["inner"].as_str().expect("inner JSON string");
    assert!(serde_json::from_str::<Value>(inner_str).is_ok());

    let double_backslash = format!(r#"{{"img":"\\{}"}}"#, make_png(1200));
    let out_double = strip_line(double_backslash.as_bytes());
    assert!(matches!(out_double, Cow::Borrowed(_)));
    assert_eq!(out_double.as_ref(), double_backslash.as_bytes());
    assert!(serde_json::from_slice::<Value>(&out_double).is_ok());
}

#[test]
fn quoted_archive_path_in_user_message_is_preserved() {
    let path = format!("/9j/{}", "archive/".repeat(170));
    let line = json!({"role": "user", "message": path}).to_string();
    assert!(
        matches!(strip_line(line.as_bytes()), Cow::Borrowed(bytes) if bytes == line.as_bytes())
    );
}

#[test]
fn long_base64_with_invalid_image_headers_is_preserved() {
    let wrong_chunk = STANDARD.encode(b"\x89PNG\r\n\x1a\n\0\0\0\rIDAT\0\0");
    for prefix in ["/9j/a", "R0lGODxx", &wrong_chunk] {
        let run = pad_b64(prefix, 2000, "");
        assert!(
            matches!(strip_line(run.as_bytes()), Cow::Borrowed(bytes) if bytes == run.as_bytes())
        );
    }
}

#[test]
fn padded_one_pixel_images_use_the_existing_marker() {
    // Complete 1x1 images. Pad after the image so the encoded run crosses
    // the threshold without changing the header or pixel data.
    let jfif = STANDARD.encode(one_pixel_jpeg_with_segment(
        0xe0,
        b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0",
    ));
    for (format, encoded) in [
        ("jpeg", jfif.as_str()),
        ("png", "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAADUlEQVR4AQECAP3/AAAAAgABfgUN0gAAAABJRU5ErkJggg=="),
        ("gif", "R0lGODdhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs="),
        ("gif", "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs="),
        ("webp", "UklGRiIAAABXRUJQVlA4IBYAAAAwAQCdASoBAAEADsD+JaQAA3AAAAAA"),
    ] {
        let mut bytes = STANDARD.decode(encoded).unwrap();
        bytes.resize(900, 0);
        let payload = STANDARD.encode(bytes);
        let marker = expected_marker(format, &payload);
        assert_eq!(strip_line(payload.as_bytes()).as_ref(), marker.as_bytes());
    }
}

const ONE_PIXEL_DQT_JPEG: &str = "/9j/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAALCAABAAEBAREA/8QAJgABAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAAPwA//9k=";

fn one_pixel_jpeg_with_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let base = STANDARD.decode(ONE_PIXEL_DQT_JPEG).unwrap();
    let mut jpeg = vec![0xff, 0xd8, 0xff, marker];
    jpeg.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    jpeg.extend_from_slice(payload);
    jpeg.extend_from_slice(&base[2..]);
    jpeg
}

fn padded_payload(mut bytes: Vec<u8>) -> String {
    bytes.resize(900, 0);
    STANDARD.encode(bytes)
}

fn assert_borrowed_run(run: &str) {
    assert!(run.len() >= 1024);
    assert!(matches!(strip_line(run.as_bytes()), Cow::Borrowed(bytes) if bytes == run.as_bytes()));
}

#[test]
fn jpeg_prefix_paths_remain_byte_identical() {
    let rest = "archive/".repeat(170);
    for next in "wxyz0123456789+/".chars() {
        assert_borrowed_run(&format!("/9j/{next}/{rest}"));
    }
    assert_borrowed_run(&"/9j/zeta/".repeat(170));
    assert_borrowed_run(&"/9j//home/".repeat(170));
    assert_borrowed_run(&format!("/9j/4Archive/{rest}"));
    assert_borrowed_run(&format!("/9j/2wBDAarchive/{rest}"));
}

#[test]
fn unrecognized_first_jpeg_segments_remain_byte_identical() {
    assert_borrowed_run(&padded_payload(
        STANDARD.decode(ONE_PIXEL_DQT_JPEG).unwrap(),
    ));
    for (marker, payload) in [
        (0xfe, b"a comment".as_slice()),
        (0xdd, b"\0\x01"),
        (0xe1, b"http://ns.adobe.com/xap/1.0/\0"),
        (0xe2, b"ICC_PROFILE\0\x01\x01"),
        (0xee, b"Adobe\0\x64\0\0\0\0\0"),
    ] {
        assert_borrowed_run(&padded_payload(one_pixel_jpeg_with_segment(
            marker, payload,
        )));
    }
}

#[test]
fn jpeg_tags_must_fit_the_declared_first_segment() {
    // Exif TIFF with one IFD0 entry, Orientation = 1.
    let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0";
    for (marker, data, min_len) in [
        (0xe1, exif.as_slice(), 8u16),
        (0xe0, b"JFXX\0\x13\x01\x01\0\0\0", 7),
        (0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0", 7),
    ] {
        let mut bytes = one_pixel_jpeg_with_segment(marker, data);
        let payload = padded_payload(bytes.clone());
        assert_eq!(
            strip_line(payload.as_bytes()).as_ref(),
            expected_marker("jpeg", &payload).as_bytes()
        );
        bytes[4..6].copy_from_slice(&(min_len - 1).to_be_bytes());
        assert_borrowed_run(&padded_payload(bytes));
    }
}
