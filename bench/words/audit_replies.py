#!/usr/bin/env python3
"""Audit Knujia reply tokens by command and field from bench/trial JSONL logs.

Usage:
    ./audit_replies.py /path/to/trial-logs
"""

import json
import re
import sys
from collections import Counter
from pathlib import Path


def parse_fields(text: str):
    """Split a rendered Knujia reply into (field_name, full_text) pairs."""
    fields, cur_k, cur_lines, in_fence = [], None, [], False
    for line in text.splitlines():
        if line.startswith("```"):
            in_fence = not in_fence
            cur_k = cur_k or "(text)"
            cur_lines.append(line)
            continue
        if not in_fence and line.startswith("--- ") and line.endswith(" ---"):
            if cur_k is not None:
                fields.append((cur_k, "\n".join(cur_lines)))
            cur_k, cur_lines = line[4:-4].strip(), [line]
            continue
        if not in_fence and not line.startswith(" ") and not line.startswith("-") and ":" in line:
            k = line.split(":", 1)[0]
            if re.fullmatch(r"[a-zA-Z0-9_./ -]+", k) and len(k) < 40:
                if cur_k is not None:
                    fields.append((cur_k, "\n".join(cur_lines)))
                cur_k, cur_lines = k.strip(), [line]
                continue
        cur_k = cur_k or "(text)"
        cur_lines.append(line)
    if cur_k is not None:
        fields.append((cur_k, "\n".join(cur_lines)))
    return fields


def audit(log_dir: Path, landed_tasks: int = 9):
    cmd_chars, cmd_calls = Counter(), Counter()
    leaf_chars, leaf_count = Counter(), Counter()
    for f in sorted(log_dir.glob("*.jsonl")):
        events = [json.loads(line.partition(" ")[2]) for line in f.read_text().splitlines() if " {" in line]
        calls, results = [], {}
        for e in events:
            msg = e.get("message") or {}
            content = msg.get("content") if isinstance(msg.get("content"), list) else []
            if e.get("type") == "assistant":
                for p in content:
                    if p.get("type") == "tool_use":
                        calls.append((p["id"], p["name"], p.get("input", {})))
            elif e.get("type") == "user":
                for p in content:
                    if p.get("type") == "tool_result":
                        t = p["content"] if isinstance(p["content"], str) else "\n".join(x.get("text", "") for x in (p["content"] or []))
                        results[p["tool_use_id"]] = t
        for tid, name, _ in calls:
            if not name.startswith("mcp__knujia__"):
                continue
            cmd = name.removeprefix("mcp__knujia__")
            out = results.get(tid, "")
            cmd_calls[cmd] += 1
            cmd_chars[cmd] += len(out)
            for k, v in parse_fields(out):
                if k == "yours now":
                    inner = "\n".join(l[2:] if l.startswith("  ") else l for l in v.splitlines()[1:])
                    for sk, sv in parse_fields(inner):
                        key = "file_diff" if ("/" in sk or "." in sk) else sk
                        leaf_chars[key] += len(sv)
                        leaf_count[key] += 1
                else:
                    key = "file_diff" if ("/" in k or "." in k) else k
                    leaf_chars[key] += len(v)
                    leaf_count[key] += 1

    total_chars = sum(cmd_chars.values())
    print(f"Dir: {log_dir} | {sum(cmd_calls.values())} calls | {total_chars:,} chars (~{total_chars // 4:,} tok, ~{total_chars // 4 // max(landed_tasks, 1):,} tok/task)")
    print("By command:")
    for cmd, ch in cmd_chars.most_common():
        n = cmd_calls[cmd]
        print(f"  {cmd:8s}: {n:3d} calls  {ch:6,d} chars ({ch / max(total_chars, 1) * 100:4.1f}%)  avg {ch / n:5.0f}")
    print("Top 15 leaf fields:")
    tot_leaf = sum(leaf_chars.values())
    for k, ch in leaf_chars.most_common(15):
        print(f"  {k:20s}: {leaf_count[k]:2d}x  {ch:6,d} chars ({ch / max(tot_leaf, 1) * 100:4.1f}%)  ~{ch // 4:4d} tok")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: audit_replies.py LOG_DIR [LANDED_TASKS]")
    audit(Path(sys.argv[1]), int(sys.argv[2]) if len(sys.argv) > 2 else 9)
