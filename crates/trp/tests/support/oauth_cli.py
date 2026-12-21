#!/usr/bin/env python3
"""CLI double for user-scoped registrations and a terminal's pasted callback."""
import json
import os
from pathlib import Path
import sys

cli = Path(sys.argv[0]).name
args = sys.argv[1:]
home = Path.home()
if cli == "claude":
    assert os.getenv("DISABLE_AUTOUPDATER") == "1", os.getenv("DISABLE_AUTOUPDATER")
elif cli == "agy":
    assert os.getenv("AGY_CLI_DISABLE_AUTO_UPDATE") == "true", os.getenv("AGY_CLI_DISABLE_AUTO_UPDATE")
if cli == "codex" and args[:2] == ["mcp", "remove"]:
    import re
    assert len(args) == 5 and args[3:] == ["-c", "check_for_update_on_startup=false"], args
    config = home / ".codex/config.toml"
    pattern = rf"(?ms)^\[mcp_servers\.{re.escape(args[2])}\]\n[^[]*"
    config.write_text(re.sub(pattern, "", config.read_text()))
    sys.exit(0)
path = home / (".claude.json" if cli == "claude" else ".gemini/config/mcp_config.json")
config = json.loads(path.read_text()) if path.exists() else {}
servers = config.setdefault("mcpServers", {})
if args[:2] == ["mcp", "add"]:
    assert args[2:6] == ["--transport", "http", "-s", "user"]
    name, url = args[6:]
    assert name not in servers
    servers[name] = {"type": "http", "url": url}
elif args[:2] == ["mcp", "remove"]:
    if (home / "deny-remove").exists():
        sys.exit(1)
    del servers[args[-1]]
elif args[:2] == ["mcp", "login"]:
    name = args[2]
    assert args[3] == "--no-browser"
    if cli == "claude":
        assert name in servers
    else:
        assert args[4:] == [
            "-c",
            "check_for_update_on_startup=false",
            "-c",
            f'mcp_servers.{name}.url="http://127.0.0.1:4318/mcp"',
        ], args
    print("Paste callback", flush=True)
    assert input().strip() == "http://localhost/callback?code=fixture"
    (home / (cli + "-authorized")).touch()
    sys.exit(0)
else:
    sys.exit(2)
path.parent.mkdir(parents=True, exist_ok=True)
path.write_text(json.dumps(config))
