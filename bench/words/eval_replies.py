#!/usr/bin/env python3
"""Compare old vs new Knujia replies on small models (accuracy + reply token savings).

Tool-call answers are validated through Knujia's real parser (`parse_call`).

Usage:
    ./eval_replies.py --tries 2 --workers 4
"""

import argparse
import json
import re
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
REPLIES_FILE = HERE / "replies.json"
import sys
sys.path.insert(0, str(HERE))
import eval as words_eval  # noqa: E402


def grade_reply_answer(case: dict, parsed, rust_check):
    exp = case["expect"]
    if parsed is None or not isinstance(parsed, dict):
        return False, "unparseable_json"
    if "tool" in exp:
        if not rust_check or not rust_check["ok"]:
            return False, f"parser_rejected:{rust_check}"
        if rust_check["tool"] != exp["tool"]:
            return False, f"wrong_tool:{rust_check['tool']}"
        args = rust_check["args"]
        for f in exp.get("must_have", []):
            if not words_eval.is_present(args.get(f)):
                return False, f"missing:{f}"
        for k in ("state", "what", "path", "reply_to"):
            if k in exp and str(args.get(k) or "").strip().lower() != exp[k].lower():
                return False, f"mismatch:{k}={args.get(k)!r}"
        return True, "ok"
    if "action" in exp:
        if str(parsed.get("action") or "").strip().lower() != exp["action"].lower():
            return False, f"wrong_action:{parsed.get('action')!r}"
    if "file_contains" in exp:
        if exp["file_contains"] not in str(parsed.get("file") or ""):
            return False, f"wrong_file:{parsed.get('file')!r}"
    if "task" in exp:
        if str(parsed.get("task") or "").strip().upper() != exp["task"].upper():
            return False, f"wrong_task:{parsed.get('task')!r}"
    if "agent" in exp:
        if str(parsed.get("agent") or "").strip().lower() != exp["agent"].lower():
            return False, f"wrong_agent:{parsed.get('agent')!r}"
    if "reason_matches" in exp:
        if not re.search(exp["reason_matches"], str(parsed.get("reason") or "")):
            return False, f"wrong_reason:{parsed.get('reason')!r}"
    if "change" in exp:
        if str(parsed.get("change") or "").strip().upper() != exp["change"].upper():
            return False, f"wrong_change:{parsed.get('change')!r}"
    if "caller_file" in exp:
        if exp["caller_file"] not in str(parsed.get("caller_file") or ""):
            return False, f"wrong_caller:{parsed.get('caller_file')!r}"
    if "method" in exp:
        if exp["method"].lower() not in str(parsed.get("method") or "").lower():
            return False, f"wrong_method:{parsed.get('method')!r}"
    return True, "ok"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--models", default="haiku")
    ap.add_argument("--tries", type=int, default=2)
    ap.add_argument("--workers", type=int, default=4)
    args = ap.parse_args()

    cases = json.loads(REPLIES_FILE.read_text())
    knujia_bin = ROOT / "target/debug/knujia"
    parse_bin = ROOT / "target/debug/examples/parse_call"
    guide, tools = words_eval.dump_mcp_defs(knujia_bin)
    core = [{"name": t["name"], "description": t["description"], "inputSchema": t["inputSchema"]} for t in tools]
    sys_prompt = (
        f"You are a coding agent using Knujia.\n\nGuide:\n{guide}\n\n"
        f"Tools (JSON):\n{json.dumps(core, separators=(',', ':'))}\n\n"
        "Answer the user's question with ONLY valid JSON, no extra text."
    )

    old_chars = sum(len(c["old_reply"]) for c in cases)
    new_chars = sum(len(c["new_reply"]) for c in cases)
    print(f"Reply set ({len(cases)} cases): old={old_chars:,} chars (~{old_chars//4:,} tok) -> new={new_chars:,} chars (~{new_chars//4:,} tok) ({(new_chars - old_chars) / old_chars * 100:+.1f}%)")

    models = [m.strip() for m in args.models.split(",") if m.strip()]
    jobs = [(v, m, tr, c) for v in ("old", "new") for m in models for tr in range(1, args.tries + 1) for c in cases]
    print(f"Running {len(jobs)} calls ({len(cases)} cases x 2 variants x {args.tries} tries x {models})")

    results = []
    t0 = time.time()
    with tempfile.TemporaryDirectory(prefix="kn-rep-") as tmp:
        empty_dir = Path(tmp)

        def run_job(job):
            v, m, tr, c = job
            model_id, fn = words_eval.MODELS[m]
            reply_text = c[f"{v}_reply"]
            prompt = f"{c['context']}\n\n{reply_text}\n\n{c['question']}"
            res = fn(sys_prompt, prompt, empty_dir, model=model_id)
            return {"variant": v, "model": m, "try": tr, "case": c, **res}

        with ThreadPoolExecutor(max_workers=args.workers) as pool:
            futs = [pool.submit(run_job, j) for j in jobs]
            for idx, fut in enumerate(as_completed(futs), 1):
                results.append(fut.result())
                if idx % 20 == 0 or idx == len(jobs):
                    print(f"  progress: {idx}/{len(jobs)} ({time.time() - t0:.0f}s)", flush=True)

    to_parse, pidx = [], []
    for i, r in enumerate(results):
        parsed = words_eval.extract_json(r.get("raw", "")) if "raw" in r else None
        r["parsed"] = parsed
        if "tool" in r["case"]["expect"] and isinstance(parsed, dict) and parsed.get("tool"):
            to_parse.append({"tool": parsed["tool"], "args": parsed.get("args", {})})
            pidx.append(i)
    rc_by_i = dict(zip(pidx, words_eval.parse_with_rust(parse_bin, to_parse) if to_parse else []))

    summary = {"old_chars": old_chars, "new_chars": new_chars, "delta_pct": round((new_chars - old_chars) / old_chars * 100, 1), "scores": {}, "failures": []}
    for v in ("old", "new"):
        for m in models:
            sub = [r for r in results if r["variant"] == v and r["model"] == m]
            ok_n, non_to = 0, 0
            for i, r in enumerate(results):
                if r["variant"] != v or r["model"] != m:
                    continue
                if "error" in r:
                    summary["failures"].append({"variant": v, "model": m, "id": r["case"]["id"], "reason": r["error"][:100]})
                    continue
                non_to += 1
                ok, reason = grade_reply_answer(r["case"], r["parsed"], rc_by_i.get(i))
                if ok:
                    ok_n += 1
                else:
                    summary["failures"].append({"variant": v, "model": m, "id": r["case"]["id"], "reason": reason})
            summary["scores"][f"{v}_{m}"] = {"passed": ok_n, "total": len(sub), "non_timeout_total": non_to, "pct": round(100 * ok_n / max(non_to, 1), 1)}
            print(f"  [{v:3s} {m:5s}] {ok_n}/{non_to} non-timeout ({summary['scores'][f'{v}_{m}']['pct']}%)")

    if summary["failures"]:
        print("Failures:")
        for fl in summary["failures"]:
            print(f"  [{fl['variant']} {fl['model']}] {fl['id']}: {fl['reason']}")
    (HERE / "replies_summary.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main()
