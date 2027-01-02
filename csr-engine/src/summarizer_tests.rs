use super::*;

/// A transcript with `told` user/assistant rows, then `tail` raw lines.
fn transcript_with(told: usize, tail: &[serde_json::Value]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut body = String::new();
    for n in 0..told {
        let row = if n % 2 == 0 {
            serde_json::json!({"type": "user", "message": {"role": "user", "content": format!("ask {n}")}})
        } else {
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": "done"}})
        };
        body.push_str(&format!("{row}\n"));
    }
    for row in tail {
        body.push_str(&format!("{row}\n"));
    }
    std::fs::write(dir.path().join("s.jsonl"), body).unwrap();
    dir
}

fn queued_row(prompt: serde_json::Value, human: bool, at: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "attachment", "timestamp": at,
        "attachment": {"type": "queued_command", "prompt": prompt, "humanTurn": human}
    })
}

fn parsed(dir: &tempfile::TempDir) -> (Vec<serde_json::Value>, Vec<crate::import::QueuedPrompt>) {
    crate::import::parse_jsonl_messages_for_search_with_queued(&dir.path().join("s.jsonl")).unwrap()
}

/// The story is generated from a snapshot, then waits on a lock and a model call before it
/// is stored. A prompt typed in that window is after the snapshot's newest line, so the
/// next rewrite check still sees it as new, though it landed before the story was stored.
#[test]
fn a_prompt_typed_while_the_story_was_generated_is_still_a_new_ask() {
    let stamped = |n: usize, at: &str| {
        let role = if n.is_multiple_of(2) {
            "user"
        } else {
            "assistant"
        };
        serde_json::json!({
            "type": role, "timestamp": at,
            "message": {"role": role, "content": format!("line {n}")}
        })
    };
    let snapshot_dir = tempfile::tempdir().unwrap();
    let mut body = String::new();
    for n in 0..6 {
        body.push_str(&format!("{}\n", stamped(n, "2026-01-01T10:00:00Z")));
    }
    std::fs::write(snapshot_dir.path().join("s.jsonl"), &body).unwrap();
    let (messages, queued) = parsed(&snapshot_dir);
    let cutoff = snapshot_cutoff(&messages, &queued);
    assert_eq!(
        cutoff,
        crate::temporal::parse_timestamp("2026-01-01T10:00:00Z")
    );

    // The story is stored now (long after the snapshot), carrying the snapshot's cutoff.
    let storage = Storage::open_memory().unwrap();
    let tags = vec!["session_story".to_string(), "conv_conv-race".to_string()];
    storage
        .insert_reflection("story", "the story", &tags, &[0.0; 384])
        .unwrap();
    storage
        .mark_story_written("conv-race", "story_conv-race", messages.len(), cutoff)
        .unwrap();
    let prior = prior_story(&storage, "conv-race").unwrap();
    assert_eq!(prior.told_through, cutoff);

    // Typed after the snapshot, before the story was stored.
    let mut later = body.clone();
    later.push_str(&format!(
        "{}\n",
        queued_row(
            serde_json::json!("typed during generation"),
            true,
            "2026-01-01T10:05:00Z",
        )
    ));
    std::fs::write(snapshot_dir.path().join("s.jsonl"), later).unwrap();
    let (messages, queued) = parsed(&snapshot_dir);
    assert!(prior.written_at.unwrap() > queued[0].at.unwrap());
    assert_eq!(asked_since(&messages, &queued, Some(&prior)), 1);
    assert_eq!(
        story_due(
            StoryMode::Rewrite,
            Some(&prior),
            messages.len(),
            None,
            asked_since(&messages, &queued, Some(&prior)),
        ),
        Ok(())
    );
    // A story from before the cutoff was kept falls back to its write time.
    let legacy = PriorStory {
        told_through: None,
        ..prior
    };
    assert_eq!(asked_since(&messages, &queued, Some(&legacy)), 0);
}

/// Haiku reads the prompt typed while Claude was busy, where it was typed. The messages
/// the numbering rests on are the same as before.
#[test]
fn the_story_prompt_shows_prompts_typed_while_claude_was_busy() {
    let dir = transcript_with(
        4,
        &[
            queued_row(
                serde_json::json!("alpha typed mid turn"),
                true,
                "2026-10-14T20:00:00Z",
            ),
            serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": "working"}}),
            // This one reaches the transcript as a user row too: shown once.
            queued_row(
                serde_json::json!("beta typed mid turn"),
                true,
                "2026-10-14T20:01:00Z",
            ),
            serde_json::json!({"type": "user", "message": {"role": "user", "content": "beta typed mid turn"}}),
            // A harness notice is not the person.
            queued_row(
                serde_json::json!("<task-notification>gamma</task-notification>"),
                false,
                "2026-10-14T20:02:00Z",
            ),
            // Queued after the last message.
            queued_row(
                serde_json::json!("delta typed at the end"),
                true,
                "2026-10-14T20:03:00Z",
            ),
        ],
    );
    let (messages, queued) = parsed(&dir);
    assert_eq!(messages.len(), 6);
    let before = messages.clone();

    let excerpt = story_excerpt(&messages, &queued);
    assert_eq!(messages, before, "the messages are not touched");
    assert_eq!(excerpt.matches("alpha typed mid turn").count(), 1);
    assert_eq!(excerpt.matches("beta typed mid turn").count(), 1);
    assert_eq!(excerpt.matches("delta typed at the end").count(), 1);
    assert!(!excerpt.contains("gamma"));
    let position = |needle: &str| excerpt.find(needle).unwrap();
    // alpha sits after the fourth message and before the assistant row that follows it.
    assert!(position("ask 2") < position("alpha"));
    assert!(position("alpha") < position("working"));
    assert!(position("beta") > position("working"));
    assert!(position("delta") > position("beta"));
    assert!(
        excerpt.contains("[user]: ") && excerpt.contains("alpha"),
        "shown as a user line: {excerpt}"
    );

    // The summary path reads a range of the messages: the same prompts, by place.
    let tail = story_tail(&messages, &queued, 4..messages.len());
    assert!(tail.contains("alpha") && tail.contains("delta"), "{tail}");
    assert!(!tail.contains("ask 2"));
    let prompt = summary_story_prompt("the summary", &tail);
    assert!(prompt.contains("alpha typed mid turn"));
    // A range that stops short of a prompt's place leaves it out.
    let head = story_tail(&messages, &queued, 0..4);
    assert!(!head.contains("alpha") && !head.contains("delta"), "{head}");
}
