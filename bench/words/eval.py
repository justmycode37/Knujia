#!/usr/bin/env python3
"""Measure how accurately small models call Knujia from its tool definitions and guide.

Every model response is parsed by Knujia's real parser (`crates/core/examples/parse_call.rs`)
before grading. Models run with no write access in an empty temporary directory.

Usage:
    ./eval.py --label baseline --models haiku,gpt --tries 2
    ./eval.py --label cut1 --models haiku,gpt --tries 2 --workers 8
    ./eval.py --sizes-only
"""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
CASES_FILE = HERE / "cases.json"
RESULTS_DIR = HERE / "results"
BUDGET_FILE = RESULTS_DIR / "budget.json"
MAX_CALLS = 1500

SYSTEM_TEMPLATE = """\
You are a coding agent working in a project versioned with Knujia.

Knujia guide:
{guide}

Knujia tools (JSON):
{tools}

For the situation given by the user, reply with ONLY one JSON object for the single Knujia tool call you would make next:
{{"tool": "<name>", "args": {{...}}}}
If no Knujia tool call should be made right now (for example you should just run tests, edit or read a local file, or stop and reply to the person), reply with:
{{"tool": null}}
Do not invoke any shell, file, or other tools; answer directly in text with ONLY the valid JSON object."""

BUDGET_LOCK = threading.Lock()


def load_budget():
    if BUDGET_FILE.exists():
        return json.loads(BUDGET_FILE.read_text())
    return {"total_calls": 0, "runs": []}


def reserve_calls(n):
    with BUDGET_LOCK:
        RESULTS_DIR.mkdir(parents=True, exist_ok=True)
        b = load_budget()
        if b["total_calls"] + n > MAX_CALLS:
            raise SystemExit(
                f"Budget exceeded: {b['total_calls']} used + {n} requested > {MAX_CALLS} max."
            )
        b["total_calls"] += n
        BUDGET_FILE.write_text(json.dumps(b, indent=2) + "\n")
        return b["total_calls"]


def dump_mcp_defs(knujia_bin: Path):
    """Ask the real knujia binary over MCP for its guide and tool definitions."""
    msgs = (
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"bench"}}}\n'
        '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}\n'
    )
    done = subprocess.run(
        [str(knujia_bin), "mcp"],
        input=msgs,
        capture_output=True,
        text=True,
        timeout=15,
    )
    if done.returncode != 0:
        raise RuntimeError(f"knujia mcp failed: {done.stderr}")
    guide = None
    tools = None
    for line in done.stdout.splitlines():
        if not line.strip():
            continue
        msg = json.loads(line)
        if msg.get("id") == 1:
            guide = msg["result"]["instructions"]
        elif msg.get("id") == 2:
            tools = msg["result"]["tools"]
    assert guide is not None and tools is not None, "Missing MCP initialize or tools/list response"
    return guide, tools


def measure_sizes(guide: str, tools: list):
    tools_json = json.dumps(tools)
    tools_compact = json.dumps(tools, separators=(",", ":"))
    core = [{"name": t["name"], "description": t["description"], "inputSchema": t["inputSchema"]} for t in tools]
    core_json = json.dumps(core)
    core_compact = json.dumps(core, separators=(",", ":"))
    about_plus_schema = sum(
        len(t["description"]) + len(json.dumps(t["inputSchema"], separators=(",", ":")))
        for t in tools
    )
    return {
        "guide_chars": len(guide),
        "tools_json_chars": len(tools_json),
        "total_chars": len(tools_json) + len(guide),
        "tools_compact_chars": len(tools_compact),
        "total_compact_chars": len(tools_compact) + len(guide),
        "core_json_chars": len(core_json),
        "core_plus_guide_chars": len(core_json) + len(guide),
        "core_compact_chars": len(core_compact),
        "about_plus_schema_chars": about_plus_schema,
        "about_plus_schema_plus_guide_chars": about_plus_schema + len(guide),
        "est_tokens_div4": (len(tools_json) + len(guide)) // 4,
    }


def parse_with_rust(parse_bin: Path, calls: list[dict]):
    """Run every proposed call through crates/core/src/commands.rs via parse_call."""
    lines = "\n".join(json.dumps(c) for c in calls) + "\n"
    done = subprocess.run(
        [str(parse_bin)],
        input=lines,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if done.returncode != 0:
        raise RuntimeError(f"parse_call failed: {done.stderr}")
    return [json.loads(line) for line in done.stdout.splitlines() if line.strip()]


def extract_json(text: str):
    """Extract the JSON object from a model reply (handling optional code fences)."""
    s = text.strip()
    if s.startswith("```"):
        s = re.sub(r"^```(?:json)?\s*", "", s)
        s = re.sub(r"\s*```$", "", s).strip()
    try:
        return json.loads(s)
    except json.JSONDecodeError:
        m = re.search(r"\{.*\}", s, re.S)
        if m:
            try:
                return json.loads(m.group(0))
            except json.JSONDecodeError:
                pass
    return None


def call_haiku(system_prompt: str, situation: str, cwd: Path, model="claude-haiku-5-5"):
    cmd = [
        "claude", "-p", situation,
        "--model", model,
        "--system-prompt", system_prompt,
        "--tools", "",
        "--strict-mcp-config",
        "--setting-sources", "",
        "--no-session-persistence",
        "--output-format", "json",
    ]
    t0 = time.time()
    try:
        done = subprocess.run(cmd, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)
    except subprocess.TimeoutExpired:
        return {"error": "timeout after 90s", "seconds": time.time() - t0}
    dt = time.time() - t0
    if done.returncode != 0:
        return {"error": f"exit {done.returncode}: {(done.stderr or done.stdout)[:300]}", "seconds": dt}
    try:
        data = json.loads(done.stdout)
    except json.JSONDecodeError:
        return {"error": f"non-json claude output: {done.stdout[:200]}", "seconds": dt}
    usage = data.get("usage") or {}
    in_tok = (
        (usage.get("input_tokens") or 0)
        + (usage.get("cache_creation_input_tokens") or 0)
        + (usage.get("cache_read_input_tokens") or 0)
    )
    return {
        "raw": data.get("result", ""),
        "input_tokens": in_tok,
        "output_tokens": usage.get("output_tokens") or 0,
        "seconds": dt,
    }


def call_gpt(system_prompt: str, situation: str, cwd: Path, model="gpt-6-luna"):
    prompt = f"{system_prompt}\n\n---\nSituation:\n{situation}\n"
    cmd = [
        "codex", "exec",
        "--json",
        "--model", model,
        "-c", 'model_reasoning_effort="low"',
        "-c", 'approval_policy="never"',
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--skip-git-repo-check",
        "--sandbox", "read-only",
        "--disable", "shell_tool",
        "--disable", "unified_exec",
        "--disable", "incremental_exec_tools",
        "--disable", "incremental_tools",
        "--disable", "multi_agent",
        "--disable", "sleep_tool",
        "--disable", "apps",
        "--disable", "plugins",
        "--disable", "browser_use",
        "--disable", "computer_use",
        prompt,
    ]
    t0 = time.time()
    try:
        done = subprocess.run(cmd, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)
    except subprocess.TimeoutExpired:
        return {"error": "timeout after 90s", "seconds": time.time() - t0}
    dt = time.time() - t0
    text = None
    in_tok = 0
    out_tok = 0
    for line in done.stdout.splitlines():
        if not line.startswith("{"):
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        if ev.get("type") == "item.completed":
            item = ev.get("item") or {}
            if item.get("type") == "agent_message":
                text = item.get("text", "")
        elif ev.get("type") == "turn.completed":
            u = ev.get("usage") or {}
            in_tok = u.get("input_tokens") or 0
            out_tok = u.get("output_tokens") or 0
    if text is None:
        return {"error": f"exit {done.returncode}: {(done.stderr or done.stdout)[:300]}", "seconds": dt}
    return {"raw": text, "input_tokens": in_tok, "output_tokens": out_tok, "seconds": dt}


def call_gemini(system_prompt: str, situation: str, cwd: Path, model="flash_lite"):
    prompt = f"{system_prompt}\n\n---\nSituation:\n{situation}\n"
    cmd = ["agy", "--print", prompt, "--model", model, "--output-format", "json", "--no-server"]
    t0 = time.time()
    try:
        done = subprocess.run(cmd, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)
    except subprocess.TimeoutExpired:
        return {"error": "timeout after 90s", "seconds": time.time() - t0}
    dt = time.time() - t0
    if done.returncode != 0:
        return {"error": f"exit {done.returncode}: {(done.stderr or done.stdout)[:300]}", "seconds": dt}
    try:
        data = json.loads(done.stdout.splitlines()[-1])
    except Exception:
        return {"error": f"non-json agy output: {done.stdout[:200]}", "seconds": dt}
    if data.get("status") == "ERROR":
        return {"error": data.get("error", "agy error"), "seconds": dt}
    u = data.get("usage") or {}
    return {
        "raw": data.get("response", ""),
        "input_tokens": u.get("input_tokens") or 0,
        "output_tokens": u.get("output_tokens") or 0,
        "seconds": dt,
    }


MODELS = {
    "haiku": ("claude-haiku-5-5", call_haiku),
    "gpt": ("gpt-6-luna", call_gpt),
    "gemini": ("flash_lite", call_gemini),
}


def is_present(val):
    if val is None or val is False:
        return False
    if isinstance(val, str) and not val.strip():
        return False
    if isinstance(val, list) and len(val) == 0:
        return False
    return True


def grade_one(case: dict, parsed_json, rust_check):
    exp = case["expect"]
    if parsed_json is None or not isinstance(parsed_json, dict) or "tool" not in parsed_json:
        return False, "unparseable_json"

    got_tool = parsed_json.get("tool")
    if got_tool in ("", "none", "null"):
        got_tool = None

    if exp["tool"] is None:
        if got_tool is None:
            return True, "ok"
        return False, f"expected_no_call_got:{got_tool}"

    if got_tool is None:
        return False, f"expected:{exp['tool']}_got:null"

    if not rust_check["ok"]:
        return False, f"parser_rejected:{rust_check['code']}:{rust_check['error']}"

    if rust_check["tool"] != exp["tool"]:
        return False, f"wrong_tool:expected_{exp['tool']}_got_{rust_check['tool']}"

    args = rust_check["args"]

    for f in exp.get("must_have", []):
        if not is_present(args.get(f)):
            return False, f"missing_field:{f}"

    for f in exp.get("must_not_have", []):
        if is_present(args.get(f)):
            return False, f"forbidden_field:{f}={args.get(f)!r}"

    for chk in exp.get("checks", []):
        f = chk["field"]
        val = args.get(f)

        if "optional_equals" in chk:
            if is_present(val) and str(val).strip() != chk["optional_equals"]:
                return False, f"check_failed:{f}={val!r}!= {chk['optional_equals']!r}"
            continue
        if "optional_equals_ci" in chk:
            if is_present(val) and str(val).strip().lower() != chk["optional_equals_ci"].lower():
                return False, f"check_failed:{f}={val!r}!=ci {chk['optional_equals_ci']!r}"
            continue

        if "equals" in chk:
            if val != chk["equals"]:
                return False, f"check_failed:{f}={val!r}!={chk['equals']!r}"
        if "equals_ci" in chk:
            if str(val or "").strip().lower() != chk["equals_ci"].lower():
                return False, f"check_failed:{f}={val!r}!=ci {chk['equals_ci']!r}"
        if "matches" in chk:
            if not re.search(chk["matches"], str(val or "")):
                return False, f"check_failed:{f}_no_match:{chk['matches']}"
        if "not_matches" in chk:
            if re.search(chk["not_matches"], str(val or "")):
                return False, f"check_failed:{f}_forbidden_match:{chk['not_matches']}"
        if "max_words" in chk:
            if len(str(val or "").split()) > chk["max_words"]:
                return False, f"check_failed:{f}_too_many_words:{len(str(val or '').split())}"
        if "min_len" in chk:
            if not isinstance(val, list) or len(val) < chk["min_len"]:
                return False, f"check_failed:{f}_min_len:{chk['min_len']}"
        if "all_match" in chk:
            if not isinstance(val, list) or not val or not all(re.search(chk["all_match"], str(x)) for x in val):
                return False, f"check_failed:{f}_all_match:{chk['all_match']}"
        if "first_matches" in chk:
            if not isinstance(val, list) or not val or not re.search(chk["first_matches"], str(val[0])):
                return False, f"check_failed:{f}_first_matches:{chk['first_matches']}"
        if "any_matches" in chk:
            if not isinstance(val, list) or not any(re.search(chk["any_matches"], str(x)) for x in val):
                return False, f"check_failed:{f}_any_matches:{chk['any_matches']}"
        if "any_equals_ci" in chk:
            target = chk["any_equals_ci"].lower()
            if not isinstance(val, list) or not any(str(x).strip().lower() == target for x in val):
                return False, f"check_failed:{f}_any_equals_ci:{chk['any_equals_ci']}"
        if "any_sub_nonempty" in chk:
            sub = chk["any_sub_nonempty"]
            if not isinstance(val, list) or not any(isinstance(x, dict) and is_present(x.get(sub)) for x in val):
                return False, f"check_failed:{f}_any_sub_nonempty:{sub}"
        if "any_sub_true" in chk:
            sub = chk["any_sub_true"]
            if not isinstance(val, list) or not any(isinstance(x, dict) and x.get(sub) is True for x in val):
                return False, f"check_failed:{f}_any_sub_true:{sub}"

    return True, "ok"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--label", default="run")
    ap.add_argument("--models", default="haiku,gpt")
    ap.add_argument("--tries", type=int, default=2)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--only", help="Comma-separated case ids to run")
    ap.add_argument("--build", action="store_true", help="Build knujia + parse_call first")
    ap.add_argument("--sizes-only", action="store_true")
    args = ap.parse_args()

    if args.build:
        subprocess.run(
            ["cargo", "build", "-p", "knujia-core", "--example", "parse_call", "-p", "knujia", "--bin", "knujia"],
            cwd=ROOT,
            check=True,
        )

    knujia_bin = ROOT / "target/debug/knujia"
    parse_bin = ROOT / "target/debug/examples/parse_call"
    guide, tools = dump_mcp_defs(knujia_bin)
    sizes = measure_sizes(guide, tools)

    print(
        f"Sizes [{args.label}]: tools_json={sizes['tools_json_chars']} + guide={sizes['guide_chars']} "
        f"= {sizes['total_chars']} chars (compact={sizes['total_compact_chars']}, "
        f"core+guide={sizes['core_plus_guide_chars']}, about+schema+guide={sizes['about_plus_schema_plus_guide_chars']})"
    )
    if args.sizes_only:
        return

    cases = json.loads(CASES_FILE.read_text())
    if args.only:
        wanted = set(args.only.split(","))
        cases = [c for c in cases if c["id"] in wanted]

    models = [m.strip() for m in args.models.split(",") if m.strip()]
    core_tools = [{"name": t["name"], "description": t["description"], "inputSchema": t["inputSchema"]} for t in tools]
    system_prompt = SYSTEM_TEMPLATE.format(
        guide=guide,
        tools=json.dumps(core_tools, separators=(",", ":")),
    )

    jobs = [(m, t, c) for m in models for t in range(1, args.tries + 1) for c in cases]
    used = reserve_calls(len(jobs))
    print(f"Running {len(jobs)} calls ({len(cases)} cases x {args.tries} tries x {models}); budget used: {used}/{MAX_CALLS}")

    raw_results = []
    t_start = time.time()
    with tempfile.TemporaryDirectory(prefix="kn-words-") as tmp:
        empty_dir = Path(tmp)

        def run_job(job):
            m, tr, case = job
            model_id, fn = MODELS[m]
            try:
                res = fn(system_prompt, case["situation"], empty_dir, model=model_id)
            except Exception as exc:
                res = {"error": f"exception: {exc}", "seconds": 0.0}
            return {"model": m, "model_id": model_id, "try": tr, "case": case, **res}

        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            futs = [pool.submit(run_job, j) for j in jobs]
            done_n = 0
            errs = 0
            for fut in as_completed(futs):
                item = fut.result()
                raw_results.append(item)
                if "error" in item:
                    errs += 1
                done_n += 1
                if done_n % 10 == 0 or done_n == len(jobs):
                    print(f"  progress: {done_n}/{len(jobs)} ({time.time() - t_start:.0f}s, errs={errs})", flush=True)

    # Parse all non-null tool calls in one batch through crates/core/src/commands.rs!
    to_parse = []
    parse_idx = []
    for i, r in enumerate(raw_results):
        parsed = extract_json(r.get("raw", "")) if "raw" in r else None
        r["parsed_json"] = parsed
        if isinstance(parsed, dict) and parsed.get("tool") not in (None, "", "none", "null"):
            to_parse.append({"tool": parsed["tool"], "args": parsed.get("args", {})})
            parse_idx.append(i)

    rust_checks = parse_with_rust(parse_bin, to_parse) if to_parse else []
    rust_by_i = dict(zip(parse_idx, rust_checks))

    records = []
    for i, r in enumerate(raw_results):
        case = r["case"]
        rc = rust_by_i.get(i)
        if "error" in r:
            ok, reason = False, f"cli_error:{r['error'][:120]}"
        else:
            ok, reason = grade_one(case, r["parsed_json"], rc)
        records.append({
            "id": case["id"],
            "expected_tool": case["expect"]["tool"],
            "model": r["model"],
            "model_id": r["model_id"],
            "try": r["try"],
            "ok": ok,
            "reason": reason,
            "raw": r.get("raw", ""),
            "parsed_json": r["parsed_json"],
            "rust_check": rc,
            "input_tokens": r.get("input_tokens", 0),
            "output_tokens": r.get("output_tokens", 0),
            "seconds": round(r.get("seconds", 0.0), 2),
        })

    records.sort(key=lambda x: (x["model"], x["id"], x["try"]))

    # Summary stats
    by_model = {}
    for m in models:
        mr = [x for x in records if x["model"] == m]
        passed = sum(x["ok"] for x in mr)
        toks = [x["input_tokens"] for x in mr if x["input_tokens"] > 0]
        by_model[m] = {
            "passed": passed,
            "total": len(mr),
            "pct": round(100 * passed / max(len(mr), 1), 1),
            "median_input_tokens": sorted(toks)[len(toks) // 2] if toks else 0,
        }

    by_tool = defaultdict(lambda: [0, 0])
    for x in records:
        k = x["expected_tool"] or "none"
        by_tool[k][0] += int(x["ok"])
        by_tool[k][1] += 1

    out = {
        "label": args.label,
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "sizes": sizes,
        "guide": guide,
        "tools": tools,
        "by_model": by_model,
        "by_tool": {k: {"passed": v[0], "total": v[1], "pct": round(100 * v[0] / max(v[1], 1), 1)} for k, v in sorted(by_tool.items())},
        "records": records,
    }
    RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    out_file = RESULTS_DIR / f"{args.label}.json"
    out_file.write_text(json.dumps(out, indent=2) + "\n")

    print(f"\n=== SUMMARY [{args.label}] ({time.time() - t_start:.0f}s) ===")
    for m, s in by_model.items():
        print(f"  {m:8s}: {s['passed']}/{s['total']} ({s['pct']}%)  median_in_tokens={s['median_input_tokens']}")
    print("  by tool:", "  ".join(f"{k}:{v[0]}/{v[1]}" for k, v in sorted(by_tool.items())))

    fails = Counter((x["id"], x["model"], x["reason"]) for x in records if not x["ok"])
    if fails:
        print(f"\nFailures ({sum(fails.values())} total):")
        for (cid, m, reason), cnt in sorted(fails.items()):
            print(f"  [{m}] {cid} x{cnt}: {reason}")
    print(f"\nSaved to {out_file}")


if __name__ == "__main__":
    main()
