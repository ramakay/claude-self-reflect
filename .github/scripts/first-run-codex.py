"""Prove solo setup and archived readback through the pinned native Codex host."""

import argparse
import json
import os
import re
import selectors
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path


SERVER = "claude-self-reflect"
SESSION = "11111111-2222-4333-8444-555555555555"
PROMPT = "Record exactly two names:\n  crème brûlée\n  snow owl"
ANSWER = "Recorded both names.\n\nNo changes to spacing."
SUMMARY = "The fixture mentioned two names."
LOCAL_HOOKS = {
    "SessionStart": "session-start-memory",
    "UserPromptSubmit": "prompt-submit-memory",
    "PostToolUse": "post-tool-use-local",
    "Stop": "stop-what-if",
}
MODEL = "models--Qdrant--all-MiniLM-L6-v2-onnx"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def copy_model(cache, destination):
    source = (cache / MODEL).resolve(strict=True)
    require(source == cache / MODEL, "Unexpected model cache symlink")
    revision = (source / "refs/main").read_text(encoding="ascii").strip()
    require(re.fullmatch(r"[a-f0-9]{40}", revision), "Invalid offline model cache revision")
    snapshot = source / "snapshots" / revision
    target = destination / MODEL
    files = ("config.json", "tokenizer.json", "tokenizer_config.json",
             "special_tokens_map.json", "model.onnx")
    (target / "refs").mkdir(parents=True)
    (target / "refs/main").write_text(revision, encoding="ascii")
    output = target / "snapshots" / revision
    output.mkdir(parents=True)
    for name in (*files, "vocab.txt"):
        file = snapshot / name
        if name == "vocab.txt" and not file.exists():
            continue
        resolved = file.resolve(strict=True)
        require(resolved.is_file() and resolved.is_relative_to(source),
                f"Offline model asset escaped its cache: {name}")
        shutil.copyfile(resolved, output / name)


def write_rollout(codex_home, project):
    rollout = codex_home / f"sessions/2026/12/01/rollout-2026-12-01T00-00-00-{SESSION}.jsonl"
    rollout.parent.mkdir(parents=True)

    def message(role, kind, text):
        return {"type": "response_item", "payload": {
            "type": "message", "role": role, "content": [{"type": kind, "text": text}],
        }}

    rows = [
        {"type": "session_meta", "payload": {
            "id": SESSION, "cwd": str(project), "timestamp": "2026-12-01T00:00:00Z",
        }},
        message("user", "input_text", PROMPT),
        message("assistant", "output_text", ANSWER),
        {"type": "compacted", "payload": {"message": SUMMARY, "replacement_history": []}},
        message("user", "input_text", "Continue after compaction."),
    ]
    with rollout.open("w", encoding="utf-8") as handle:
        for row in rows:
            print(json.dumps(row, ensure_ascii=False), file=handle)
    return rollout


def archive_result(result):
    require(not result.get("isError"), "Native Codex reported a csr_transcript tool error")
    text = result["content"][0]["text"]
    view = json.loads(text)
    require(view["source"] == "mirror" and view["truncated"] is False and SUMMARY not in text,
            "Codex must return the complete mirror slice without substituting its summary")
    require([(item["role"], item["text"]) for item in view["items"]]
            == [("user", PROMPT), ("assistant", ANSWER)],
            "Codex changed the order, whitespace, or Unicode of the original turns")


class AppServer:
    def __init__(self, child):
        self.child = child
        self.request_id = 0
        self.buffer = b""
        self.selector = selectors.DefaultSelector()
        self.selector.register(child.stdout, selectors.EVENT_READ)

    def call(self, method, params):
        self.request_id += 1
        request = {"method": method, "params": params}
        if method != "initialized":
            request["id"] = self.request_id
        self.child.stdin.write((json.dumps(request) + "\n").encode())
        self.child.stdin.flush()
        if method == "initialized":
            return None

        deadline = time.monotonic() + 45
        for _ in range(300):
            while b"\n" not in self.buffer:
                remaining = deadline - time.monotonic()
                require(remaining > 0 and self.selector.select(remaining),
                        f"Codex timed out responding to {method}")
                chunk = os.read(self.child.stdout.fileno(), 65536)
                require(chunk, f"Codex app-server exited during {method}")
                self.buffer += chunk
                require(len(self.buffer) <= 4 * 1024 * 1024, "Oversized app-server response")
            line, self.buffer = self.buffer.split(b"\n", 1)
            reply = json.loads(line)
            require(not {"id", "method"} <= reply.keys(), "Codex requested interactive input")
            if reply.get("id") != request["id"]:
                continue
            if "error" in reply:
                error = reply["error"]
                detail = (" (managed preferences synchronization failed)"
                          if "Failed to synchronize managed preferences" in error.get("message", "")
                          else "")
                raise RuntimeError(f"Codex {method} failed with code {error.get('code')}{detail}")
            return reply["result"]
        raise RuntimeError(f"Codex sent too many notifications during {method}")


def check_native_readback(command, project, env, codex_home):
    with subprocess.Popen(command, cwd=project, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                          start_new_session=True) as child:
        server = AppServer(child)
        try:
            initialize = server.call("initialize", {
                "clientInfo": {"name": "csr-candidate-first-run", "version": "1"},
                "capabilities": {"experimentalApi": True},
            })
            require(initialize["codexHome"] == str(codex_home), "Codex used the wrong home")
            server.call("initialized", {})
            thread = server.call("thread/start", {
                "cwd": str(project), "ephemeral": True, "modelProvider": "fixture",
                "sandbox": "read-only",
            })["thread"]["id"]
            status = server.call("mcpServerStatus/list", {"threadId": thread, "serverName": SERVER})
            servers = [item for item in status["data"] if item["name"] == SERVER]
            require(len(servers) == 1 and "csr_transcript" in servers[0]["tools"],
                    "Native Codex tool discovery did not return csr_transcript")
            archive_result(server.call("mcpServer/tool/call", {
                "threadId": thread, "server": SERVER, "tool": "csr_transcript",
                "arguments": {"session": f"codex:{SESSION}", "view": "slice", "turns": "1..2", "json": True},
            }))
        finally:
            server.selector.close()
            child.stdin.close()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=5)
                raise RuntimeError("Codex app-server did not shut down after stdio closed")
            finally:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        require(child.returncode == 0, f"Codex app-server exited with status {child.returncode}")


def run_fixture(root, runner_home, engine, native_codex):
    home, codex_home, project, tmp, bin_dir = (
        root / name for name in ("home", "codex", "project", "tmp", "bin")
    )
    for directory in (home, codex_home, project, tmp, bin_dir):
        directory.mkdir(mode=0o700)
    csr, codex = bin_dir / "csr-engine", bin_dir / "codex"
    for source, destination in ((engine, csr), (native_codex, codex)):
        shutil.copyfile(source, destination)
        destination.chmod(0o500)

    service_log = root / "services"
    stubs = [bin_dir / name for name in ("launchctl", "tmutil", "security", "open")]
    for stub in stubs:
        stub.write_text(f'#!/bin/sh\nprintf "%s\\n" {stub.name} >> "$HOME/../services"\nexit 1\n',
                        encoding="ascii")
        stub.chmod(0o500)
    env = {
        "HOME": str(home), "CFFIXED_USER_HOME": str(home), "CODEX_HOME": str(codex_home),
        "TMPDIR": str(tmp), "PATH": str(bin_dir), "SHELL": "/bin/sh", "LC_ALL": "C",
        "CSR_NO_DAEMON": "1", "CSR_NO_TM_EXCLUDE": "1", "CSR_NO_AI_NARRATIVES": "1",
        "CSR_NO_DREAMING": "1", "CSR_DREAMS_CONSENT": "no", "CSR_NO_BRIDGE": "1",
        "CSR_NO_AGY": "1", "CSR_SECURITY_BIN": str(bin_dir / "security"),
        "HF_HUB_OFFLINE": "1", "HF_ENDPOINT": "http://127.0.0.1:1",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
    }
    copy_model(runner_home / "Library/Caches/csr-engine/fastembed",
               home / "Library/Caches/csr-engine/fastembed")
    rollout = write_rollout(codex_home, project)
    config = codex_home / "config.toml"
    config.write_text(
        'model = "gpt-6-luna"\nmodel_provider = "fixture"\ncli_auth_credentials_store = "file"\n'
        '[analytics]\nenabled = false\n[feedback]\nenabled = false\n'
        '[model_providers.fixture]\nname = "Offline fixture"\n'
        'base_url = "http://127.0.0.1:1/v1"\nwire_api = "responses"\n'
        'request_max_retries = 0\nstream_max_retries = 0\n',
        encoding="ascii",
    )

    # Use the normal macOS managed-policy service. Confine writes, networking
    # and executable discovery independently of Codex's model-turn sandbox.
    profile = root / "fixture.sb"
    executable_rules = " ".join(f"(literal {json.dumps(str(path))})"
                               for path in (csr, codex, "/bin/sh", "/bin/bash", *stubs))
    profile.write_text(
        "(version 1)\n(allow default)\n"
        "(deny network*)\n"
        f"(deny file-read-data (subpath {json.dumps(str(runner_home))}))\n"
        f"(allow file-read-data (subpath {json.dumps(str(root))}))\n"
        "(deny file-write*)\n"
        f'(allow file-write* (subpath {json.dumps(str(root))}) (literal "/dev/null"))\n'
        f"(deny process-exec)\n(allow process-exec {executable_rules})\n",
        encoding="ascii",
    )
    sandbox = ["/usr/bin/sandbox-exec", "-f", str(profile)]

    def run(label, *argv):
        result = subprocess.run(sandbox + list(argv), cwd=project, env=env,
                                stdin=subprocess.DEVNULL, capture_output=True,
                                text=True, encoding="utf-8", timeout=180)
        require(result.returncode == 0, f"{label} failed with exit status {result.returncode}")
        return result

    require(run("Pinned Codex version", codex, "--version").stdout.strip() == "codex-cli 0.172.0",
            "Unexpected native Codex version")
    setup = run("Real Codex-only CSR setup", csr, "setup")
    for expected in ("Setup Complete", "Claude Code: not installed", "Codex: registered",
                     "MCP hosts confirmed: 1"):
        require(expected in setup.stderr, f"Missing solo setup result: {expected}")
    registration = json.loads(run("Native Codex registration readback",
                                  codex, "mcp", "get", SERVER, "--json").stdout)
    transport = registration["transport"]
    require(registration.get("enabled") is True and registration["name"] == SERVER
            and transport["type"] == "stdio" and transport["command"] == str(csr)
            and transport.get("args") in (None, []), "Wrong candidate MCP registration")
    require("Captured 1 agent transcripts" in run("Mirror compacted rollout", csr, "mirror", "agents").stdout,
            "CSR did not archive the synthetic rollout")
    rollout.unlink()

    # Setup turns on Codex's local memory and what-if hooks. It may write no other hook.
    hooks = json.loads((codex_home / "hooks.json").read_text(encoding="utf-8"))
    commands = {event: [hook["command"] for entry in entries for hook in entry["hooks"]]
                for event, entries in hooks["hooks"].items()}
    require(hooks.keys() == {"hooks"} and commands == {
        event: [f"{csr} companion bridge hook codex {name}"] for event, name in LOCAL_HOOKS.items()
    }, "Setup did not write exactly the local Codex hooks")

    config_before = config.read_bytes()
    require(not re.search(rb"(?m)^\s*(?:\[hooks\.state|(?:trust_level|approval_mode|default_tools_approval_mode)\s*=)",
                          config_before), "Unexpected native trust or tool approval setting")
    host_state = (config, codex_home / "hooks.json", codex_home / ".hook-trust", codex_home / "auth.json")
    with profile.open("a", encoding="ascii") as rules:
        paths = " ".join(f"(literal {json.dumps(str(path))})" for path in host_state)
        rules.write(f"(deny file-write* {paths})\n")
    check_native_readback(sandbox + [str(codex), "app-server", "--stdio"], project, env, codex_home)
    require(config.read_bytes() == config_before, "Native tooling modified fixture configuration")
    for unexpected in (home / ".claude.json", home / ".claude/settings.json",
                       home / ".gemini", home / ".codex", home / "Library/LaunchAgents",
                       codex_home / ".hook-trust", codex_home / "auth.json"):
        require(not unexpected.exists(), "Unexpected vendor settings, trust, credentials, or service state")
    if service_log.exists():
        require(set(service_log.read_text(encoding="ascii").splitlines()) <= {"security"},
                "CSR attempted to use a system service")
    print("Native Codex verified candidate registration and returned both archived original turns exactly.")


def throwaway_mac():
    """The same rule as in first-run-leg.sh."""
    virtual = subprocess.run(["sysctl", "-n", "kern.hv_vmm_present"], capture_output=True, text=True).stdout.strip()
    return os.environ.get("CSR_THROWAWAY_MAC") == "1" and virtual == "1"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", type=Path)
    parser.add_argument("native_codex", type=Path)
    args = parser.parse_args()
    require(sys.platform == "darwin" and (os.environ.get("GITHUB_ACTIONS") == "true" or throwaway_mac()),
            "This native fixture runs on a GitHub Actions Mac or a throwaway virtual Mac")
    require(args.engine.is_absolute() and args.native_codex.is_absolute(), "Use absolute executable paths")
    runner_home = Path.home().resolve(strict=True)
    runner_temp = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="csr-first-run-codex-", dir=runner_temp) as name:
        run_fixture(Path(name), runner_home, args.engine, args.native_codex)


if __name__ == "__main__":
    main()
