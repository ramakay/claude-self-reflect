//! Stateless Sol reader. Never resumes a user's Codex thread.
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

pub(super) async fn call(
    binary: &Path,
    work: &Path,
    model: &str,
    frame: &[u8],
) -> Result<Value, &'static str> {
    let frame: Value = serde_json::from_slice(frame).map_err(|_| "reader-error:input frame")?;
    let prompt = frame["message"]["content"]
        .as_str()
        .ok_or("reader-error:input frame")?;
    let started = tokio::time::Instant::now();
    let mut child = Command::new(binary)
        .args([
            "exec",
            "--ignore-user-config",
            "--ignore-rules",
            "--ephemeral",
            "--json",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            model,
            "-c",
            "forced_login_method=\"chatgpt\"",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "chatgpt_base_url=\"https://chatgpt.com/backend-api/\"",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "features.shell_tool=false",
            "-c",
            "features.hooks=false",
            "-c",
            "features.plugins=false",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "mcp_servers={}",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            "model_reasoning_effort=\"high\"",
            "-",
        ])
        .current_dir(work)
        .env("CSR_NO_BRIDGE", "1")
        .env("CSR_NO_NEON", "1")
        .env("CSR_NO_HOST_MEMORY", "1")
        .env("CSR_NO_DREAMING", "1")
        .env("CSR_NO_PANE", "1")
        .env("CSR_DISABLE_RECURSIVE_HOOKS", "1")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_SANDBOX")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "reader-error:Codex start")?;
    let mut stdin = child.stdin.take().ok_or("reader-error:stdin")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("reader-error:stdout")?).lines();
    let result = tokio::time::timeout(Duration::from_secs(120), async {
        let send = async move {
            stdin
                .write_all(prompt.as_bytes())
                .await
                .map_err(|_| "reader-error:stdin")
        };
        let receive = async {
            let mut text = None;
            let mut usage = None;
            while let Some(line) = lines.next_line().await.map_err(|_| "reader-error:stdout")? {
                let row: Value =
                    serde_json::from_str(&line).map_err(|_| "reader-error:invalid reply")?;
                match row["type"].as_str() {
                    Some("item.started" | "item.updated" | "item.completed") => {
                        match row["item"]["type"].as_str() {
                            Some("agent_message") if row["type"] == "item.completed" => {
                                text = row["item"]["text"].as_str().map(str::to_owned);
                            }
                            Some("agent_message" | "reasoning") => {}
                            _ => return Err("reader-error:Codex attempted a tool"),
                        }
                    }
                    Some("turn.completed") => usage = Some(row["usage"].clone()),
                    Some("turn.failed" | "error") => return Err("reader-error:Codex request"),
                    _ => {}
                }
            }
            match (text.filter(|s| !s.trim().is_empty()), usage) {
                (Some(text), Some(usage)) => Ok((text, usage)),
                _ => Err("reader-error:invalid reply"),
            }
        };
        let (_, (text, usage)) = tokio::try_join!(send, receive)?;
        if !child.wait().await.is_ok_and(|status| status.success()) {
            return Err("reader-error:Codex exit");
        }
        let cached = usage["cached_input_tokens"].as_u64().unwrap_or_default();
        let input = usage["input_tokens"].as_u64().unwrap_or_default();
        Ok(
            json!({"isAnswered":true,"text":text,"duration_seconds":started.elapsed().as_secs_f64(),
            "usage":{"input_tokens":input.saturating_sub(cached),"cache_read_input_tokens":cached,
                "output_tokens":usage["output_tokens"]}}),
        )
    })
    .await
    .unwrap_or(Err("reader-error:timeout"));
    if result.is_err() {
        let _ = child.kill().await;
    }
    result
}
