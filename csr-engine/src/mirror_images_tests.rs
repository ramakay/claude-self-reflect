use std::borrow::Cow;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::fixtures::{make_jpeg, make_png};
use super::{strip_line, strip_line_for_index, strip_value_for_index, KeepImagesForTest};

fn expected_marker(format: &str, payload: &str) -> String {
    let digest = Sha256::digest(payload.as_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "[image omitted by Self-Reflect: {format} {} base64 chars sha256 {hex}]",
        payload.len()
    )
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
