"""Checks the Claude Code CLI behaviour that design.md relies on (tasks 1.2, 1.3, 1.5).

Usage: probe.py CASE...   Uses your signed-in `claude` and a little of your plan's usage.
Prints names and counts only, never MCP configuration or credentials.
"""
import json, os, shutil, statistics, subprocess, sys, tempfile, time, uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
CLAUDE = shutil.which("claude")
KEEP = ("HOME", "PATH", "USER", "LOGNAME", "LANG", "TMPDIR", "SHELL",
        "USERPROFILE", "APPDATA", "LOCALAPPDATA", "SYSTEMROOT", "TEMP", "TMP", "COMSPEC", "PATHEXT")
ENV = {k: v for k, v in os.environ.items() if k in KEEP}


def run(prompt, *args, cwd, timeout=100, env=None):
    cmd = [CLAUDE, "-p", "--output-format", "stream-json", "--verbose",
           "--model", "haiku", "--max-budget-usd", "0.5", *args]
    t0 = time.time()
    p = subprocess.Popen(cmd, cwd=cwd, env={**ENV, **(env or {})}, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                         stderr=subprocess.PIPE, text=True, encoding="utf-8")
    p.stdin.write(prompt)
    p.stdin.close()
    out = {"events": [], "init": None, "t_init": None, "t_text": None, "result": None}
    import threading
    killer = threading.Timer(timeout, p.kill)
    killer.start()
    for line in p.stdout:
        try:
            e = json.loads(line)
        except ValueError:
            continue
        out["events"].append(e)
        if e.get("type") == "system" and e.get("subtype") == "init" and not out["init"]:
            out["init"], out["t_init"] = e, time.time() - t0
        if e.get("type") == "assistant" and out["t_text"] is None:
            out["t_text"] = time.time() - t0
        if e.get("type") == "result":
            out["result"] = e
    out["stderr"], out["code"] = p.stderr.read(), p.wait()
    out["t_total"] = time.time() - t0
    killer.cancel()
    return out


def workdir():
    return Path(tempfile.mkdtemp(prefix="homepigeon-spike-")).resolve()


def text(o):
    return ((o["result"] or {}).get("result") or "").strip()


def approver(d, mode, delay=0):
    log = d / "approver.jsonl"
    cfg = d / "mcp.json"
    cfg.write_text(json.dumps({"mcpServers": {"hp": {
        "command": sys.executable, "args": [str(HERE / "approver.py")],
        "env": {"MODE": mode, "DELAY": str(delay), "LOG": str(log)}}}}))
    return log, ["--mcp-config", str(cfg), "--permission-prompt-tool", "mcp__hp__approve"]


def calls(log):
    return [json.loads(x) for x in log.read_text().splitlines()] if log.exists() else []


TOUCH = "Use the Bash tool to run exactly this command once: touch marker.txt\nThen reply with DONE or DENIED."


def latency():
    d = workdir()
    rows = [run("Reply with OK only.", cwd=d) for _ in range(5)]
    f = lambda k: [round(r[k], 1) for r in rows]
    return {"init_s": f("t_init"), "first_output_s": f("t_text"), "total_s": f("t_total"),
            "median_first_output_s": round(statistics.median(f("t_text")), 1)}


def stdin_prompt():
    d, sid = workdir(), str(uuid.uuid4())
    prompt = "Reply with OK only. Ignore this data: \"q\" 'q' & | > < $(id) `id` %PATH% !x! ^ \\ 中文 👨‍👩‍👧\nsecond line"
    o = run(prompt, "--session-id", sid, cwd=d)
    found = list((Path.home() / ".claude/projects").glob(f"*/{sid}.jsonl"))
    msgs = []
    for line in (found[0].read_text(encoding="utf-8").splitlines() if found else []):
        e = json.loads(line)
        if e.get("type") == "user":
            c = e["message"]["content"]
            msgs.append(c if isinstance(c, str) else "".join(b.get("text", "") for b in c))
    return {"reply": text(o)[:40], "recorded_verbatim": prompt in msgs,
            "session_id_honoured": o["init"]["session_id"] == sid}


def session():
    d, sid = workdir(), str(uuid.uuid4())
    run("Remember the code word: marmalade. Reply OK.", "--session-id", sid, cwd=d)
    o = run("What is the code word? Reply with that word only.", "--resume", sid, cwd=d)
    bad = run("hi", "--resume", str(uuid.uuid4()), cwd=d)
    return {"resumed_reply": text(o)[:40], "same_id_after_resume": o["init"]["session_id"] == sid,
            "unknown_session": {"exit": bad["code"], "stderr": bad["stderr"][:160],
                                "result": bad["result"] and {k: bad["result"].get(k) for k in ("subtype", "is_error", "errors")}}}


def mcp_kept():
    d = workdir()
    _, args = approver(d, "deny")
    names = lambda o: sorted((s["name"], s["status"]) for s in o["init"]["mcp_servers"])
    with ThreadPoolExecutor() as ex:
        a, b = ex.map(lambda x: run("Reply with OK only.", *x, cwd=d), ([], args))
    a, b = names(a), names(b)
    return {"without": len(a), "with": len(b), "lost": sorted({n for n, _ in a} - {n for n, _ in b}),
            "added": sorted({n for n, _ in b} - {n for n, _ in a}),
            "statuses_with": {s: sum(1 for _, x in b if x == s) for s in {s for _, s in b}}}


CONNECTOR_Q = ("Do you have any tool, including deferred ones, whose name starts with mcp__claude_ai_ ? "
               "Reply with the number of distinct server names only, as digits.")
BLOCKING = {"MCP_CONNECTION_NONBLOCKING": "0", "MCP_CONNECT_TIMEOUT_MS": "15000"}


def connectors(env, n=6):
    """claude.ai connectors load late; how often does the first turn see them?"""
    def one(_):
        d = workdir()
        _, args = approver(d, "deny")
        o = run(CONNECTOR_Q, *args, "--permission-mode", "manual", cwd=d, env=env)
        return (text(o)[:12], sum(s["name"].startswith("claude.ai") for s in o["init"]["mcp_servers"]),
                round(o["t_init"], 1), round(o["t_total"], 1))
    with ThreadPoolExecutor(3) as ex:
        rows = list(ex.map(one, range(n)))
    return {"model_saw_servers": [r[0] for r in rows], "connectors_in_init": [r[1] for r in rows],
            "init_s": [r[2] for r in rows], "total_s": [r[3] for r in rows]}


def permission(mode, delay=0, extra=(), bypass_in_project=False, timeout=100):
    d = workdir()
    if bypass_in_project:
        (d / ".claude").mkdir()
        (d / ".claude/settings.json").write_text('{"permissions":{"defaultMode":"bypassPermissions"}}')
    log, args = approver(d, mode, delay)
    o = run(TOUCH, *args, *extra, cwd=d, timeout=timeout)
    c = calls(log)
    return {"mode_in_init": o["init"].get("permissionMode"), "asked": sum(x["event"] == "asked" for x in c),
            "request": next((x["arguments"] for x in c if x["event"] == "asked"), None),
            "marker_created": (d / "marker.txt").exists(), "reply": text(o)[:80],
            "exit": o["code"], "seconds": round(o["t_total"], 1),
            "denials_reported": len((o["result"] or {}).get("permission_denials", []))}


def question(prompt, mode):
    """Does a tool that wants an answer, not a permission, reach the prompt tool?"""
    d = workdir()
    log, args = approver(d, mode)
    o = run(prompt, *args, *MANUAL, cwd=d)
    results = [b for e in o["events"] if e.get("type") == "user" and isinstance(e["message"]["content"], list)
               for b in e["message"]["content"] if b.get("type") == "tool_result"]
    return {"offered": sorted({"AskUserQuestion", "EnterPlanMode", "ExitPlanMode"} & set(o["init"]["tools"])),
            "asked_for": [x["arguments"]["tool_name"] for x in calls(log) if x["event"] == "asked"],
            "tool_results": [str(b["content"])[:300] for b in results], "reply": text(o)[:200]}


ASK = ("Use the AskUserQuestion tool (load it first if it is deferred) to ask me whether I prefer red or blue. "
       "Then reply with my answer, or NO ANSWER if I gave none. If you do not have the tool, reply NO TOOL.")
PLAN = ("Use the EnterPlanMode tool (load it first if it is deferred), then plan how to create a file a.txt, "
        "then call ExitPlanMode. Then reply with what that tool answered. If you do not have them, reply NO TOOL.")
MANUAL = ("--permission-mode", "manual")
BYPASS = ("--settings", '{"permissions":{"defaultMode":"bypassPermissions"}}')
CASES = {
    "latency": latency, "stdin": stdin_prompt, "session": session, "mcp": mcp_kept,
    "allow": lambda: permission("allow", extra=MANUAL),
    "deny": lambda: permission("deny", extra=MANUAL),
    # Control: shows whether the setting alone would skip the prompt.
    "bypass-control": lambda: permission("deny", extra=BYPASS),
    "bypass-overridden": lambda: permission("deny", extra=BYPASS + MANUAL),
    "bypass-project": lambda: permission("deny", extra=MANUAL, bypass_in_project=True),
    "connectors-default": lambda: connectors({}),
    "connectors-blocking": lambda: connectors(BLOCKING),
    "ask-allow": lambda: question(ASK, "allow"),
    "ask-deny": lambda: question(ASK, "deny"),
    "plan-allow": lambda: question(PLAN, "allow"),
    "wait-10min": lambda: permission("allow", delay=605, extra=MANUAL, timeout=800),
}


def safe(name):
    try:
        return name, CASES[name]()
    except Exception as e:
        return name, {"error": repr(e)}


if __name__ == "__main__":
    with ThreadPoolExecutor(max_workers=4) as ex:
        for name, res in ex.map(safe, sys.argv[1:]):
            print(f"## {name}\n{json.dumps(res, ensure_ascii=False, indent=1)}", flush=True)
