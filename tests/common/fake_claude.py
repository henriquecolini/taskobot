#!/usr/bin/env python3
"""Stands in for `claude -p`: records how it was run and performs the scripted MCP tool calls."""
import json
import os
import pathlib
import sys
import urllib.request

# CLAUDE_CONFIG_DIR is <data>/users/<id>/claude.
data = pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"]).parents[2]
args = sys.argv[1:]
prompt = sys.stdin.read()


def arg(name):
    return args[args.index(name) + 1] if name in args else None


plan_file = data / "plan.json"
plan = {}
if arg("--mcp-config") and plan_file.exists():
    plan = json.loads(plan_file.read_text())

record = {"args": args, "env": dict(os.environ), "prompt": prompt, "cwd": os.getcwd(), "results": []}
# Attachments are listed as "- ./turn/name" and only exist while the run lasts.
record["files"] = {line[2:]: pathlib.Path(line[2:]).read_bytes().decode(errors="replace")
                   for line in prompt.splitlines() if line.startswith("- ./")}


def rpc(server, method, params, ident=1):
    body = {"jsonrpc": "2.0", "method": method, "params": params}
    if ident is not None:
        body["id"] = ident
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    headers.update(server["headers"])
    if method != "initialize":
        headers["MCP-Protocol-Version"] = "2025-06-18"
    request = urllib.request.Request(server["url"], json.dumps(body).encode(), headers)
    with urllib.request.urlopen(request, timeout=20) as response:
        text = response.read().decode()
    if not text.strip():
        return None
    if text.lstrip().startswith(("data:", "event:", "id:")):
        text = [l[5:] for l in text.splitlines() if l.startswith("data:") and l[5:].strip()][-1]
    return json.loads(text)


def resolve(value):
    """`$0.data.event_id` refers to an earlier call's result."""
    if isinstance(value, dict):
        return {k: resolve(v) for k, v in value.items()}
    if isinstance(value, list):
        return [resolve(v) for v in value]
    if value == "$file0":
        return "./" + next(iter(record["files"]))
    if isinstance(value, str) and value.startswith("$"):
        index, *path = value[1:].split(".")
        found = record["results"][int(index)]["value"]
        for key in path:
            found = found[int(key)] if isinstance(found, list) else found[key]
        return found
    return value


try:
    if plan.get("calls"):
        server = json.loads(pathlib.Path(arg("--mcp-config")).read_text())["mcpServers"]["taskobot"]
        record["server"] = server
        rpc(server, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                   "clientInfo": {"name": "fake", "version": "0"}})
        rpc(server, "notifications/initialized", {}, None)
        record["tools"] = [t["name"] for t in rpc(server, "tools/list", {})["result"]["tools"]]
        for call in plan["calls"]:
            reply = rpc(server, "tools/call", {"name": call[0], "arguments": resolve(call[1])})
            result = reply.get("result") or {"isError": True, "content": [{"text": json.dumps(reply.get("error"))}]}
            text = result["content"][0]["text"]
            try:
                value = json.loads(text)
            except ValueError:
                value = text
            record["results"].append({"tool": call[0], "error": bool(result.get("isError")), "value": value})
finally:
    with open(data / "claude.log", "a") as log:
        log.write(json.dumps(record) + "\n")

if plan.get("fail"):
    print(json.dumps({"type": "result", "subtype": "success", "is_error": True, "result": plan["fail"]}))
    sys.exit(1)
print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": plan.get("reply", "OK")}))
