"""Minimal stdio MCP server used as --permission-prompt-tool.

Env: MODE=allow|deny, DELAY=seconds before answering, LOG=path of a JSONL call log.
"""
import json, os, sys, threading, time

mode, delay, log = os.environ["MODE"], float(os.environ.get("DELAY", "0")), os.environ["LOG"]
lock = threading.Lock()


def send(msg):
    with lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def note(**kw):
    with lock, open(log, "a") as f:
        f.write(json.dumps({"t": time.time(), **kw}) + "\n")


def answer(mid, args):
    time.sleep(delay)
    if mode == "allow":
        res = {"behavior": "allow", "updatedInput": args.get("input", {})}
    else:
        res = {"behavior": "deny", "message": "The owner denied this request."}
    note(event="answered", behavior=res["behavior"])
    send({"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": json.dumps(res)}]}})


for line in sys.stdin:
    if not line.strip():
        continue
    m = json.loads(line)
    method, mid = m.get("method"), m.get("id")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}},
            "serverInfo": {"name": "approver", "version": "0"}}})
    elif method == "tools/list":
        send({"jsonrpc": "2.0", "id": mid, "result": {"tools": [{
            "name": "approve", "description": "Answers permission prompts",
            "inputSchema": {"type": "object", "properties": {
                "tool_name": {"type": "string"}, "input": {"type": "object"},
                "tool_use_id": {"type": "string"}}}}]}})
    elif method == "tools/call":
        args = m["params"]["arguments"]
        note(event="asked", arguments=args)
        threading.Thread(target=answer, args=(mid, args), daemon=True).start()
    elif mid is not None:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "not found"}})
