use std::borrow::Cow;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::fixtures::{
    fake_google_key, jpeg_with_comments, large_gif, make_jpeg, make_png, make_webp, GIF,
    ONE_PIXEL_DQT_JPEG,
};
use super::{
    parse_keep_images, strip_line, strip_line_for_index, strip_value_for_index, KeepImagesForTest,
};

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

fn block(data: &str) -> Value {
    json!({"type": "image", "source": {"type": "base64", "data": data}})
}

fn check_marker(format: &str, data: &str) {
    let line = block(data).to_string();
    let out: Value = serde_json::from_slice(&strip_line(line.as_bytes())).unwrap();
    assert_eq!(out["source"]["data"], expected_marker(format, data));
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
    let stripped_block = &parsed["message"]["content"][1];
    assert!(stripped_block["type"] == "image", "mirrored image content");
    assert!(
        stripped_block["source"]["type"] == "base64",
        "mirrored image content"
    );
    assert!(
        stripped_block["source"]["media_type"] == "image/png",
        "mirrored image content"
    );
    assert!(
        stripped_block["source"]["data"] == expected_marker("png", &png),
        "mirrored image content"
    );

    // Additional supported formats: GIF and WebP, while RIFF+WAVE is ignored.
    let gif = large_gif(GIF, 1400);
    let webp = make_webp(1600);
    let wave = make_riff_wave(1600);
    let extra_line = json!({
        "gif": block(&gif),
        "webp": block(&webp),
        "wave": block(&wave),
    })
    .to_string();
    let extra_stripped = strip_line(extra_line.as_bytes());
    let extra_parsed: Value = serde_json::from_slice(&extra_stripped).expect("valid JSON");
    assert!(
        extra_parsed["gif"]["source"]["data"] == expected_marker("gif", &gif),
        "mirrored image content"
    );
    assert!(
        extra_parsed["webp"]["source"]["data"] == expected_marker("webp", &webp),
        "mirrored image content"
    );
    assert_eq!(extra_parsed["wave"]["source"]["data"], wave);
}

#[test]
fn index_policy_ignores_mirror_keep_switch_and_keeps_neighboring_text() {
    let _keep = KeepImagesForTest::set(true);
    let data = make_png(2048);
    let mut row = json!({
        "type": "user",
        "message": {"content": [
            {"type": "text", "text": format!("before data:image/png;base64,{} after", data)},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": data}}
        ]}
    });
    strip_value_for_index(&mut row);
    let text = row["message"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("before ") && text.ends_with(" after"));
    assert!(!text.contains(&data));
    assert!(row["message"]["content"][1]["source"]["data"]
        .as_str()
        .is_some_and(|value| value.starts_with("[image omitted by Self-Reflect:")));
    let once = row.clone();
    strip_value_for_index(&mut row);
    assert_eq!(row, once, "sanitizing a replay twice is idempotent");
}

#[test]
fn declared_truncated_image_is_elided_but_untyped_base64_is_preserved() {
    let line = br#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAA_not_complete"},"other":"AQIDBA=="}"#;
    let out: Value = serde_json::from_slice(&strip_line_for_index(line)).unwrap();
    let data = out["source"]["data"].as_str().unwrap();
    assert!(data.contains("image/png"));
    assert!(data.contains("verification=unavailable"));
    assert_eq!(out["other"], "AQIDBA==");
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
    assert!(inner_parsed["status"] == "ok", "mirrored image content");
    assert!(
        inner_parsed["note"] == "captured viewport",
        "mirrored image content"
    );
    assert!(
        inner_parsed["screenshot"] == format!("data:image/jpeg;base64,{jpeg}"),
        "mirrored image content"
    );
}

#[test]
fn embedded_typed_source_obeys_keep_images_and_only_unwraps_once() {
    let png = make_png(2048);
    let inner = json!({
        "rows": [
            {"type":"image", "source":{"type":"base64","media_type":"image/png","data":png}},
            {"type":"tool_result","content":json!({"type":"input_image","image_url":format!("data:image/png;base64,{png}")}).to_string()}
        ]
    });
    let line = json!({"type":"tool_result", "content":inner.to_string()}).to_string();
    {
        let _keep = KeepImagesForTest::set(true);
        assert!(matches!(strip_line(line.as_bytes()), Cow::Borrowed(_)));
    }
    let _keep = KeepImagesForTest::set(false);
    let out: Value = serde_json::from_slice(&strip_line(line.as_bytes())).unwrap();
    let value: Value = serde_json::from_str(out["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        value["rows"][0]["source"]["data"],
        expected_marker("png", &png)
    );
    assert_eq!(value["rows"][1], inner["rows"][1]);
}

#[test]
fn typed_tool_use_result_file_base64_requires_matching_declared_image_mime() {
    let jpeg = make_jpeg(2200);
    let row = json!({
        "toolUseResult": {
            "file": {
                "mimeType": "image/jpeg",
                "base64": jpeg
            }
        }
    });
    let raw = row.to_string();
    let out: Value = serde_json::from_slice(&strip_line(raw.as_bytes())).unwrap();
    assert_eq!(
        out["toolUseResult"]["file"]["base64"],
        expected_marker("jpeg", &jpeg)
    );

    let mismatch =
        format!(r#"{{"toolUseResult":{{"file":{{"mimeType":"image/png","base64":"{jpeg}"}}}}}}"#);
    let out = strip_line(mismatch.as_bytes());
    assert_eq!(out.as_ref(), mismatch.as_bytes());
}

#[test]
fn nested_tool_result_strips_typed_input_image_and_preserves_untyped_data_uri() {
    let jpeg = make_jpeg(2200);
    let inner = json!({
        "screenshot": format!("data:image/jpeg;base64,{jpeg}"),
        "image": {
            "type": "input_image",
            "image_url": format!("data:image/jpeg;base64,{jpeg}")
        }
    })
    .to_string();
    let row = json!({
        "type": "user",
        "message": {"content": [{
            "type": "tool_result",
            "content": inner
        }]}
    })
    .to_string();
    let once = strip_line(row.as_bytes());
    let outer: Value = serde_json::from_slice(&once).unwrap();
    let inner: Value =
        serde_json::from_str(outer["message"]["content"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        inner["screenshot"],
        format!("data:image/jpeg;base64,{jpeg}")
    );
    assert_eq!(
        inner["image"]["image_url"],
        format!("data:image/jpeg;base64,{}", expected_marker("jpeg", &jpeg))
    );
    let twice = strip_line(&once);
    assert_eq!(
        twice.as_ref(),
        once.as_ref(),
        "nested stripping is idempotent"
    );
}

#[test]
fn nested_untyped_or_ambiguous_image_strings_are_left_alone() {
    let jpeg = make_jpeg(2200);
    let ambiguous_inner = format!(
        r#"{{"type":"input_image","image_url":"data:image/jpeg;base64,{jpeg}","image_url":"data:image/jpeg;base64,{jpeg}"}}"#
    );
    let row = json!({
        "type":"user",
        "message":{"content":[
            {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":jpeg}},
            {"type":"tool_result","content":ambiguous_inner}
        ]}
    })
    .to_string();
    let out: Value = serde_json::from_slice(&strip_line(row.as_bytes())).unwrap();
    assert_eq!(
        out["message"]["content"][0]["source"]["data"],
        expected_marker("jpeg", &jpeg),
        "valid typed sibling is still processed"
    );
    let nested: Value =
        serde_json::from_str(out["message"]["content"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        nested["image_url"],
        format!("data:image/jpeg;base64,{jpeg}")
    );

    let malformed = json!({
        "type":"user",
        "message":{"content":[
            {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":jpeg}},
            {"type":"tool_result","content":"{broken json}"}
        ]}
    })
    .to_string();
    let out: Value = serde_json::from_slice(&strip_line(malformed.as_bytes())).unwrap();
    assert_eq!(
        out["message"]["content"][0]["source"]["data"],
        expected_marker("jpeg", &jpeg),
        "malformed nested content does not suppress a valid sibling"
    );
    assert_eq!(out["message"]["content"][1]["content"], "{broken json}");
}

#[test]
fn outer_and_direct_tool_result_data_uris_keep_legacy_omission() {
    let jpeg = make_jpeg(2200);
    let uri = format!("data:image/jpeg;base64,{jpeg}");
    let row = json!({
        "outer": uri,
        "type":"user",
        "message":{"content":[{"type":"tool_result","content":uri}]}
    })
    .to_string();
    let out: Value = serde_json::from_slice(&strip_line(row.as_bytes())).unwrap();
    let expected_uri = format!("data:image/jpeg;base64,{}", expected_marker("jpeg", &jpeg));
    assert_eq!(out["outer"], expected_uri);
    assert_eq!(
        out["message"]["content"][0]["content"],
        format!("data:image/jpeg;base64,{}", expected_marker("jpeg", &jpeg))
    );
}

#[test]
fn image_replacement_preserves_member_names_even_if_the_marker_is_also_a_key() {
    let image = make_jpeg(1600);
    let marker = expected_marker("jpeg", &image);
    let members = json!({
        (&image): 1,
        (&marker): 2,
        (format!("quoted \" and escaped \\ key: {image}")): 3,
        "image": block(&image),
    });
    let line = json!({"outer": &members, "embedded": format!("\t {members}\n")}).to_string();
    let stripped = strip_line(line.as_bytes());
    let parsed: Value = serde_json::from_slice(&stripped).unwrap();
    let embedded: Value = serde_json::from_str(parsed["embedded"].as_str().unwrap()).unwrap();

    assert_eq!(embedded, members);
    let mut expected = members;
    expected["image"]["source"]["data"] = json!(marker);
    assert_eq!(parsed["outer"], expected);
}

#[test]
fn secrets_before_and_after_structural_images_are_redacted() {
    let _keep = KeepImagesForTest::set(false);
    let _scrub = crate::redact::DisabledForTest::set(false);
    let image = make_png(2048);
    let marker = expected_marker("png", &image);
    let before = fake_github_token();
    let secret = "a1b2c3d4e5f6";
    let input = json!([before, block(&image), format!("API_TOKEN={secret}")]);
    let output = crate::mirror::scrub_lines(input.to_string().as_bytes());
    let parsed: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        parsed,
        json!([
            "[secret redacted: github_token]",
            block(&marker),
            "API_TOKEN=[secret redacted: env_secret]"
        ])
    );
}

#[test]
fn opaque_values_keep_the_10_1_5_scrub_behavior() {
    let _scrub = crate::redact::DisabledForTest::set(false);
    let token = fake_github_token();
    let assignment = format!("API_TOKEN=prefix.{}.suffix after", make_jpeg(1600));
    let inner = json!({"text": assignment, "token": token, "count": 2});
    let image = make_png(2048);
    let row = json!({
        "result": inner.to_string(),
        "opaque": format!("API_TOKEN=prefix.{image}.tail after"),
    })
    .to_string();
    let out = crate::mirror::scrub_lines(row.as_bytes());
    assert_eq!(out, crate::mirror::scrub_line(row.as_bytes()).as_ref());
    let outer: Value = serde_json::from_slice(&out).unwrap();
    let parsed: Value = serde_json::from_str(outer["result"].as_str().unwrap()).unwrap();
    // 10.1.5 checks assignments at line start in the decoded transcript string.
    // An assignment inside serialized JSON is therefore outside that match.
    assert_eq!(parsed["text"], assignment);
    assert_eq!(parsed["token"], "[secret redacted: github_token]");
    assert_eq!(parsed["count"], 2);
    // 10.1.5 replaces the key pattern first. The space in its marker ends
    // the unquoted assignment match, leaving the rest of the opaque value.
    let (_, suffix) = image.split_once(fake_google_key().as_str()).unwrap();
    assert_eq!(
        outer["opaque"],
        format!(
            "API_TOKEN=[secret redacted: env_secret] redacted: google_api_key]{suffix}.tail after"
        )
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
fn structural_replacement_preserves_all_other_bytes() {
    let jpeg = make_jpeg(1600);
    let uri = format!("data:image/jpeg;base64,{jpeg}");
    let marker = expected_marker("jpeg", &jpeg);
    let prefix = format!(
        r#" {{ "{uri}":1, "n":1.20e+003, "n":5, "result":"\u004futput: {jpeg}", "image":"data:image/jpeg;base64,"#
    );
    let row = format!("{prefix}{jpeg}\" }} ");
    let expected = format!("{prefix}{marker}\" }} ");
    assert_eq!(strip_line(row.as_bytes()).as_ref(), expected.as_bytes());
    let invalid = format!("{row} garbage");
    assert!(
        matches!(strip_line(invalid.as_bytes()), Cow::Borrowed(bytes) if bytes == invalid.as_bytes())
    );
}

#[test]
fn test_4_short_run_1023_and_prefix_mention_unchanged() {
    let short_png = make_png(1024)[..1023].to_owned();
    let line_1023 = json!({"data": short_png}).to_string();
    let out_1023 = strip_line(line_1023.as_bytes());
    assert!(matches!(out_1023, Cow::Borrowed(_)));
    assert!(
        out_1023.as_ref() == line_1023.as_bytes(),
        "mirrored image content"
    );

    let exact_padded = make_png(1024);
    assert_eq!(exact_padded.len(), 1024);
    assert!(exact_padded.ends_with("=="));
    let line_1024 = block(&exact_padded).to_string();
    let out_1024 = strip_line(line_1024.as_bytes());
    let parsed_1024: Value = serde_json::from_slice(&out_1024).unwrap();
    assert!(
        parsed_1024["source"]["data"] == expected_marker("png", &exact_padded),
        "mirrored image content"
    );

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
    let line = json!({"a": block(&png), "b": block(&jpeg)}).to_string();
    let once = strip_line(line.as_bytes());
    assert!(matches!(once, Cow::Owned(_)));
    let twice = strip_line(once.as_ref());
    assert!(matches!(twice, Cow::Borrowed(_)));
    assert!(twice.as_ref() == once.as_ref(), "mirrored image content");
}

#[test]
fn test_6_google_api_key_pattern_in_image_not_redacted_through_scrub_lines() {
    let key_pattern = fake_google_key();
    let payload = make_png(2200);
    assert!(payload.contains(&key_pattern));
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
        "image payload triggered secret redaction"
    );
    let expected = expected_marker("png", &payload);
    assert!(text.contains(&expected), "image marker missing");
    let parsed: Value = serde_json::from_str(text.trim_end()).expect("valid JSON");
    assert!(
        parsed["message"]["content"][0]["source"]["data"] == expected,
        "mirrored image content"
    );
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
    assert!(
        parsed["message"]["content"][1]["source"]["data"] == expected_marker("png", &png),
        "mirrored image content"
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

    let payload = make_png(1200);
    assert!(payload.contains(&fake_google_key()));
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
    assert!(scrubbed == legacy, "mirrored image content");
    let legacy_text = std::str::from_utf8(&scrubbed).expect("utf-8");
    assert!(legacy_text.contains("[secret redacted: google_api_key]"));
    assert!(!legacy_text.contains("[image omitted by Self-Reflect:"));
}

#[test]
fn test_9_three_mixed_images_in_one_line() {
    let png1 = make_png(1500);
    let jpeg = make_jpeg(2048);
    let png2 = make_png(3000);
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
    assert!(
        parsed["message"]["content"][0]["source"]["data"] == expected_marker("png", &png1),
        "mirrored image content"
    );
    assert!(
        parsed["message"]["content"][1]["source"]["data"] == expected_marker("jpeg", &jpeg),
        "mirrored image content"
    );
    assert!(
        parsed["message"]["content"][2]["source"]["data"] == expected_marker("png", &png2),
        "mirrored image content"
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
        "images": [block(&img1), block(&img2), block(&img3), block(&img4), block(&img5)]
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
        "large image strip exceeded the time limit"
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
        // Each group has four complete images and six non-image runs.
        let image_len = len.max(1024);
        let (payload, format) = match case % 10 {
            0 => (make_png(image_len), Some("png")),
            1 => {
                let jpeg = one_pixel_jpeg_with_segment(0xfe, b"a comment");
                (
                    STANDARD.encode(jpeg_with_comments(&jpeg, len)),
                    Some("jpeg"),
                )
            }
            2 => (large_gif(GIF, image_len), Some("gif")),
            3 => (make_webp(image_len), Some("webp")),
            4 => (pad_b64(PNG_HEADER, len, pad), None),
            5 => (pad_b64(JPEG_HEADER, len, pad), None),
            6 => (pad_b64(GIF_HEADER, len, pad), None),
            7 => {
                let prefix = STANDARD.encode(b"RIFF\x24\x00\x00\x00WEBP");
                (pad_b64(&prefix, len, pad), None)
            }
            8 => (format!("\\{}", pad_b64(JPEG_HEADER, len, pad)), None),
            _ => (
                format!("data:image/jpeg;base64,{}", pad_b64(JPEG_HEADER, len, pad)),
                None,
            ),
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
            .unwrap_or_else(|_| panic!("image stripping produced invalid JSON"));
        assert_eq!(parsed["case"], case);
        if let Some(format) = format {
            let expected = expected_marker(format, &payload);
            let content = &parsed["message"]["content"];
            assert!(
                content[1]["source"]["data"] == expected,
                "mirrored image content"
            );
            let inner: Value = serde_json::from_str(content[2]["content"].as_str().unwrap())
                .expect("valid nested JSON after replacement");
            assert!(inner["img"] == payload, "mirrored image content");
        } else {
            assert!(
                stripped.as_ref() == raw.as_bytes(),
                "mirrored image content"
            );
        }

        let twice = strip_line(&stripped);
        assert!(
            twice.as_ref() == stripped.as_ref(),
            "mirrored image content"
        );
    }

    // Raw JSON with an escaped forward slash `\/9j/...` (odd backslash count)
    // must remain valid JSON rather than turning into `\[image omitted...]`.
    let raw_escaped_slash = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    assert!(serde_json::from_str::<Value>(&raw_escaped_slash).is_ok());
    let out_escaped = strip_line(raw_escaped_slash.as_bytes());
    assert!(serde_json::from_slice::<Value>(&out_escaped).is_ok());
}

#[test]
fn agent_transcripts_write_mirror_row_scrubs_preserved_embedded_image() {
    let payload = super::fixtures::jpeg_with_key(1200);
    assert!(payload.contains(&fake_google_key()));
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
    let expected = payload.replace(&fake_google_key(), "[secret redacted: google_api_key]");
    assert!(!text.contains(&fake_google_key()));
    assert!(!text.contains("[image omitted"));

    let parsed_outer: Value = serde_json::from_str(text.trim_end()).expect("valid outer JSON");
    let inner_str = parsed_outer["message"]["content"][0]["content"]
        .as_str()
        .expect("inner JSON string");
    let parsed_inner: Value = serde_json::from_str(inner_str).expect("valid inner JSON");
    assert!(
        parsed_inner["image"] == format!("data:image/jpeg;base64,{expected}"),
        "mirrored image content"
    );
}

#[test]
fn backslash_preceded_image_run_comes_back_unchanged_and_borrowed() {
    let single_slash = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    let out_single = strip_line(single_slash.as_bytes());
    assert!(matches!(out_single, Cow::Borrowed(_)));
    assert!(
        out_single.as_ref() == single_slash.as_bytes(),
        "mirrored image content"
    );
    assert!(serde_json::from_slice::<Value>(&out_single).is_ok());

    let inner = format!(r#"{{"img":"\{}"}}"#, make_jpeg(1200));
    let double_escaped_nested = json!({"inner": inner}).to_string();
    let out_nested = strip_line(double_escaped_nested.as_bytes());
    assert!(matches!(out_nested, Cow::Borrowed(_)));
    assert!(
        out_nested.as_ref() == double_escaped_nested.as_bytes(),
        "mirrored image content"
    );
    let outer_parsed: Value = serde_json::from_slice(&out_nested).expect("valid outer JSON");
    let inner_str = outer_parsed["inner"].as_str().expect("inner JSON string");
    assert!(serde_json::from_str::<Value>(inner_str).is_ok());

    let double_backslash = format!(r#"{{"img":"\\{}"}}"#, make_png(1200));
    let out_double = strip_line(double_backslash.as_bytes());
    assert!(matches!(out_double, Cow::Borrowed(_)));
    assert!(
        out_double.as_ref() == double_backslash.as_bytes(),
        "mirrored image content"
    );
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
    check_marker("gif", GIF);
    for (format, payload) in [
        ("jpeg", make_jpeg(1200)),
        ("png", make_png(1200)),
        (
            "gif",
            large_gif("R0lGODdhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs=", 1200),
        ),
        ("gif", large_gif(GIF, 1200)),
        ("webp", make_webp(1200)),
    ] {
        check_marker(format, &payload);
    }
}

fn one_pixel_jpeg_with_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let base = STANDARD.decode(ONE_PIXEL_DQT_JPEG).unwrap();
    let mut jpeg = vec![0xff, 0xd8, 0xff, marker];
    jpeg.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    jpeg.extend_from_slice(payload);
    jpeg.extend_from_slice(&base[2..]);
    jpeg
}

fn assert_borrowed_run(run: &str) {
    assert!(run.len() >= 1024);
    let row = block(run).to_string();
    assert!(matches!(strip_line(row.as_bytes()), Cow::Borrowed(bytes) if bytes == row.as_bytes()));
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
fn jpeg_first_segments_require_a_complete_image() {
    for first in [
        STANDARD.decode(ONE_PIXEL_DQT_JPEG).unwrap(),
        one_pixel_jpeg_with_segment(0xfe, b"a comment"),
        one_pixel_jpeg_with_segment(0xdd, b"\0\x01"),
        one_pixel_jpeg_with_segment(0xe1, b"http://ns.adobe.com/xap/1.0/\0"),
        one_pixel_jpeg_with_segment(0xe2, b"ICC_PROFILE\0\x01\x01"),
        one_pixel_jpeg_with_segment(0xee, b"Adobe\0\x64\0\0\0\0\0"),
    ] {
        let mut bytes = jpeg_with_comments(&first, 900);
        let run = STANDARD.encode(&bytes);
        check_marker("jpeg", &run);
        assert_borrowed_run(&STANDARD.encode(&bytes[..bytes.len() - 1]));
        bytes.push(0);
        assert_borrowed_run(&STANDARD.encode(&bytes));
    }
}

#[test]
fn jpeg_app_length_must_land_on_the_next_marker() {
    // Exif TIFF with one IFD0 entry, Orientation = 1.
    let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x01\0\0\0\0\0\0\0";
    for (marker, data, min_len) in [
        (0xe1, exif.as_slice(), 8u16),
        (0xe0, b"JFXX\0\x13\x01\x01\0\0\0", 7),
        (0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0", 7),
    ] {
        let mut bytes = jpeg_with_comments(&one_pixel_jpeg_with_segment(marker, data), 900);
        let payload = STANDARD.encode(&bytes);
        check_marker("jpeg", &payload);
        bytes[4..6].copy_from_slice(&(min_len - 1).to_be_bytes());
        assert_borrowed_run(&STANDARD.encode(bytes));

        // The same short length is valid when the next marker starts there.
        let prefix = &data[..usize::from(min_len - 3)];
        let short = one_pixel_jpeg_with_segment(marker, prefix);
        let run = STANDARD.encode(jpeg_with_comments(&short, 900));
        check_marker("jpeg", &run);
    }
}

#[test]
fn incomplete_runs_from_transcripts_stay_borrowed() {
    let full = make_png(4000);
    let mut nonimage = b"GIF89a".to_vec();
    nonimage.resize(900, b'Q');
    let samples = [
        format!("{GIF_HEADER}{}", "A".repeat(1017)),
        format!("{PNG_HEADER}{}", "A".repeat(1001)),
        full[..2000].to_owned(),
        STANDARD.encode(nonimage),
    ];
    let replaced: Vec<_> = samples
        .iter()
        .enumerate()
        .filter_map(|(i, run)| {
            (!matches!(strip_line(run.as_bytes()), Cow::Borrowed(b) if b == run.as_bytes()))
                .then_some(i)
        })
        .collect();
    assert!(
        replaced.is_empty(),
        "incomplete examples must remain intact"
    );
}

fn check_complete_and_damaged(format: &str, run: String, length_byte: usize) {
    check_marker(format, &run);
    let mut bytes = STANDARD.decode(&run).unwrap();
    let truncated = STANDARD.encode(&bytes[..bytes.len() - 10]);
    bytes[length_byte] ^= 0x80;
    let corrupt = STANDARD.encode(&bytes);
    let mut missing = run.clone();
    missing.drain(500..503);
    let trailing = format!("{run}AAA=");
    let mut extra = STANDARD.decode(&run).unwrap();
    extra.push(0);
    let suffix = STANDARD.encode(extra);
    let mut replaced = Vec::new();
    for (case, value) in [
        ("truncated", truncated),
        ("length", corrupt),
        ("base64 deletion", missing),
        ("appended quartet", trailing),
        ("trailing byte", suffix),
    ] {
        assert!(value.len() >= 1024);
        let row = block(&value).to_string();
        if !matches!(strip_line(row.as_bytes()), Cow::Borrowed(b) if b == row.as_bytes()) {
            replaced.push(case);
        }
    }
    assert!(replaced.is_empty(), "damaged images must remain intact");
}

#[test]
fn incomplete_png() {
    check_complete_and_damaged("png", make_png(2400), 33);
}

#[test]
fn incomplete_jpeg() {
    check_complete_and_damaged("jpeg", make_jpeg(2400), 22);
}

#[test]
fn incomplete_gif() {
    let run = large_gif(GIF, 2400);
    let first_comment_length = STANDARD.decode(GIF).unwrap().len() + 1;
    check_complete_and_damaged("gif", run, first_comment_length);
}

#[test]
fn incomplete_webp() {
    check_complete_and_damaged("webp", make_webp(2400), 16);
}

#[test]
fn incomplete_run_next_to_complete_image() {
    let png = make_png(2400);
    let bad = &png[..2000];
    let good = block(&png);
    let marked = block(&expected_marker("png", &png));
    let bad = block(bad);
    for (line, expected) in [
        (json!([good, bad]), json!([marked, bad])),
        (json!([bad, good]), json!([bad, marked])),
    ] {
        let out: Value = serde_json::from_slice(&strip_line(line.to_string().as_bytes())).unwrap();
        assert_eq!(out, expected);
    }
}

#[test]
fn mispadded_candidates_stay_borrowed() {
    let run = make_png(8192);
    assert_borrowed_run(&format!("{run}="));
    assert_borrowed_run(&format!("{run}AAAA"));
    assert_borrowed_run(&format!("AAAA={run}"));
    let mut alternate = run.into_bytes();
    let i = alternate.len() - 3;
    // Two '=' leave four unused bits in the preceding base64 character.
    let value = ALPHABET.iter().position(|&b| b == alternate[i]).unwrap();
    alternate[i] = ALPHABET[value | 1];
    assert_borrowed_run(std::str::from_utf8(&alternate).unwrap());
}

#[test]
fn complete_metadata_and_end_markers_still_require_image_data() {
    let mut png = STANDARD.decode(make_png(2400)).unwrap();
    let idat = png.len() - 12 - 25; // one 13-byte IDAT immediately before IEND
    png.drain(idat..idat + 25);
    assert_borrowed_run(&STANDARD.encode(png));

    let mut jpeg = STANDARD.decode(make_jpeg(2400)).unwrap();
    let comment_size = usize::from(u16::from_be_bytes([jpeg[22], jpeg[23]]));
    jpeg.truncate(22 + comment_size);
    jpeg.extend_from_slice(&[0xff, 0xd9]);
    assert_borrowed_run(&STANDARD.encode(jpeg));

    let mut gif = STANDARD.decode(large_gif(GIF, 2400)).unwrap();
    let frame_end = STANDARD.decode(GIF).unwrap().len() - 1;
    gif.drain(19..frame_end);
    assert_borrowed_run(&STANDARD.encode(gif));

    let mut webp = STANDARD.decode(make_webp(2400)).unwrap();
    webp.drain(30..60); // VP8 chunk between VP8X and XMP
    let riff_size = (webp.len() - 8) as u32;
    webp[4..8].copy_from_slice(&riff_size.to_le_bytes());
    assert_borrowed_run(&STANDARD.encode(webp));
}

#[test]
fn bad_png_crc_and_webp_frame_signature_stay_borrowed() {
    let mut png = STANDARD.decode(make_png(8192)).unwrap();
    png[3072] ^= 1; // inside ancillary data, past the first decode block
    assert_borrowed_run(&STANDARD.encode(png));

    let mut webp = STANDARD.decode(make_webp(2400)).unwrap();
    webp[41] ^= 1; // VP8 key-frame signature
    assert_borrowed_run(&STANDARD.encode(webp));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "isolated Studio measurement, run with --ignored --nocapture"]
fn twenty_mb_image_cost() {
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    const CHILD: &str = "CSR_TEST_IMAGE_COST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut line = Vec::new();
        std::io::stdin().read_to_end(&mut line).unwrap();
        let before = crate::eval::probe::process_usage().unwrap().ru_maxrss;
        let start = Instant::now();
        let out = strip_line(&line);
        let elapsed = start.elapsed();
        let peak = crate::eval::probe::process_usage().unwrap().ru_maxrss;
        assert!(matches!(out, Cow::Owned(_)));
        eprintln!(
            "{} base64 chars, {elapsed:?}, RSS before {before} bytes, peak {peak} bytes",
            line.len()
        );
        return;
    }

    // High-entropy pixels give a ~20 MB PNG. A fresh test process measures
    // strip_line so the encoder's allocations cannot distort the RSS reading.
    let mut pixels = vec![0; 2500 * 2000 * 4];
    let mut seed = 0x240b_a72du32;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        pixel.copy_from_slice(&seed.to_le_bytes());
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&pixels, 2500, 2000, ExtendedColorType::Rgba8)
        .unwrap();
    eprintln!("PNG size {} bytes", png.len());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "mirror_images::tests::twenty_mb_image_cost",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(block(&STANDARD.encode(png)).to_string().as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}
