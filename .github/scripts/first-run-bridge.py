"""Seed and inspect synthetic vendor configs on a first-run CI runner."""

import json
import plistlib
import shlex
import sys
from pathlib import Path


HOME = Path.home()
# The engine keeps bridge.json and bridge.toml in the companion folder, not the data folder.
KEEP = HOME / ".claude-self-reflect/csr-companion"
BINARY = Path(sys.argv[2]) if len(sys.argv) == 3 else HOME / ".local/bin/csr-engine"
FOREIGN_HOOK = {"type": "command", "command": "/usr/bin/true"}
FOREIGN_ENTRY = {"hooks": [FOREIGN_HOOK]}
FOREIGN = {
    HOME / ".codex/hooks.json": {"hooks": {"Stop": [FOREIGN_ENTRY]}},
    HOME / ".gemini/config/hooks.json": {
        "foreign": {"enabled": True, "Stop": [FOREIGN_HOOK]},
    },
    HOME / ".gemini/config/mcp_config.json": {
        "mcpServers": {"foreign": {"command": "/usr/bin/true"}},
    },
}


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def read(path):
    return json.loads(path.read_text()) if path.exists() else {}


def commands(value):
    if isinstance(value, dict):
        if isinstance(value.get("command"), str):
            yield shlex.split(value["command"])
        for child in value.values():
            yield from commands(child)
    elif isinstance(value, list):
        for child in value:
            yield from commands(child)


def has_bridge_hook(document, vendor):
    return any(
        command and Path(command[0]).name == "csr-engine"
        and command[1:5] == ["companion", "bridge", "hook", vendor]
        for command in commands(document)
    )


def seed():
    # The engine takes this folder as an agy install; `.gemini/config` alone is not one.
    (HOME / ".gemini/antigravity-cli").mkdir(parents=True, exist_ok=True)
    for path, document in FOREIGN.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("x") as stream:
            json.dump(document, stream)


def check_bridge(enabled):
    consent = read(KEEP / "bridge.json")
    codex = read(HOME / ".codex/hooks.json")
    agy = read(HOME / ".gemini/config/hooks.json")
    servers = read(HOME / ".gemini/config/mcp_config.json").get("mcpServers", {})
    require((consent.get("on") is True) == enabled, "Unexpected bridge consent")
    require(has_bridge_hook(codex, "codex") == enabled, "Unexpected Codex bridge hook")
    require(has_bridge_hook(agy, "agy") == enabled, "Unexpected agy bridge hook")
    require(("claude-self-reflect" in servers) == enabled, "Unexpected agy MCP server")
    if enabled:
        require(has_bridge_hook(agy.get("csr-bridge", {}), "agy"), "Missing named agy hook")
        require(servers["claude-self-reflect"].get("command") == str(BINARY),
                "agy MCP server does not use the candidate engine")


def check_removed():
    for path, document in FOREIGN.items():
        require(read(path) == document, f"Uninstall changed foreign config or left CSR entries in {path.name}")
        for suffix, predicate in (
            ("csr-backup", lambda backup: backup == document),
            ("csr-uninstall", lambda backup: backup != document),
        ):
            require(any(predicate(read(backup)) for backup in path.parent.glob(f"{path.name}.{suffix}-*")),
                    f"Missing {suffix} copy of {path.name}")


def check_plist():
    path = HOME / "Library/LaunchAgents/com.ramakay.csr-engine.daemon.plist"
    with path.open("rb") as stream:
        environment = plistlib.load(stream).get("EnvironmentVariables", {})
    for key in ("CSR_BRIDGE_CONSENT", "CSR_BRIDGE_CONSENT_VENDORS", "CSR_AUTO_HANDOFF_CONSENT"):
        require(key not in environment, f"{key} leaked into the daemon environment")


if __name__ == "__main__":
    {
        "seed": seed,
        "off": lambda: check_bridge(False),
        "on": lambda: check_bridge(True),
        "removed": check_removed,
        "plist": check_plist,
    }[sys.argv[1]]()
