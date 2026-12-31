#!/usr/bin/env python3
"""Where the tokens of a run went: python3 spend.py LOG_DIRECTORY…

Whatever comes into a conversation is stored once, and read again in every turn after it. So each text
is charged for its whole life there: twice its tokens when it comes in, a tenth in each later turn,
and five times as much on top if the agent has written it. Sorted by what it was for."""

import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

GIT = re.compile(r"^\s*(\w+=\S+\s+)*(git|gh)\b")
WAIT = re.compile(r"^\s*(sleep|news)\b")
FAILED = re.compile(r"CONFLICT|didn't land|not_landed|not landed:|collides|could not be merged|removed from the merge queue|checks? failed", re.I)
KINDS = ["work", "learning", "versions", "waiting", "again", "carried"]


def sort_call(name, given, output, is_error, state):
    """What a call was for, as shares of one."""
    if name.startswith("mcp__knujia__"):
        word = name.removeprefix("mcp__knujia__")
        if is_error or output.startswith("error:"):
            state["refused"] = word
            return {"learning": 1}
        if state.pop("refused", None) == word:
            return {"learning": 1}
        if word == "start" and "nothing:" in output[:300]:
            return {"waiting": 1}
        return {"versions": 1}
    if name != "Bash":
        return {"again" if state.get("repairing") else "work": 1}
    command = re.sub(r"<<-?\s*'?(\w+)'?.*?\n\1\b", "", given.get("command", ""), flags=re.S)
    parts = [p for p in re.split(r"&&|\|\||;|\n|(?<!\|)\|(?!\|)", command) if p.strip() and not re.match(r"\s*(cd|echo|tail|head|grep|sed|cat -|done|do|for)\b", p)]
    if not parts:
        parts = [command]
    if re.search(r"--help|knujia (help|guide)", command):
        return {"learning": 1}
    shares = Counter("waiting" if WAIT.match(p) else "versions" if GIT.match(p) or re.match(r"\s*knujia\b", p) else "again" if state.get("repairing") else "work" for p in parts)
    return {kind: n / len(parts) for kind, n in shares.items()}


def spend(file):
    events = []
    for line in file.read_text().splitlines():
        try:
            events.append(json.loads(line.partition(" ")[2]))
        except json.JSONDecodeError:
            pass
    turns, results, order, final, feedback = {}, {}, [], None, []
    for e in events:
        message = e.get("message") or {}
        content = message.get("content") if isinstance(message.get("content"), list) else []
        if e["type"] == "assistant":
            turn = turns.setdefault(message["id"], {"usage": message["usage"], "parts": []})
            if message["id"] not in order:
                order.append(message["id"])
            turn["usage"] = message["usage"]
            turn["parts"] += content
        elif e["type"] == "user":
            for part in content:
                if part["type"] == "tool_result":
                    text = part["content"] if isinstance(part["content"], str) else "\n".join(p.get("text", "") for p in part["content"] or [])
                    results[part["tool_use_id"]] = (text, bool(part.get("is_error")))
                elif part["type"] == "text" and order:
                    feedback.append((len(order), part["text"]))
        elif e["type"] == "result":
            # More than one if something it had left running woke it up again.
            final = Counter(final or {}) + Counter({k: v for k, v in e["usage"].items() if isinstance(v, int)})
    size = lambda usage: sum(usage.get(k) or 0 for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"))
    cost, count, tools = Counter(), Counter(), defaultdict(lambda: [0, 0, 0])
    if not order:
        return cost, count, tools, 0, 0
    n = len(order)
    first = size(turns[order[0]]["usage"])
    cost["carried"] += first * (2 + 0.1 * (n - 1))
    # What a turn wrote is only known in total, so it is shared out by length.
    length = lambda part: len(part.get("text") or part.get("thinking") or json.dumps(part.get("input", "")))
    letters = sum(length(p) for t in turns.values() for p in t["parts"]) or 1
    rate = (final["output_tokens"] if final else letters / 3.5) / letters
    state, seen = {}, 0
    for at, id in enumerate(order):
        left, turn, kinds = n - at - 1, turns[id], Counter()
        said = [p for p in turn["parts"] if p["type"] != "tool_use"]
        for part in (p for p in turn["parts"] if p["type"] == "tool_use"):
            output, is_error = results.get(part["id"], ("", False))
            shares = sort_call(part["name"], part["input"], output, is_error, state)
            if FAILED.search(output):
                state["repairing"] = True
            elif part["name"].endswith("__land") or re.search(r"gh pr (merge|create)", json.dumps(part["input"])):
                state["repairing"] = False
            wrote, came = length(part) * rate, len(output) / 3.5
            price = wrote * (5 + 2 + 0.1 * left) + came * (2 + 0.1 * max(0, left - 1))
            for kind, share in shares.items():
                cost[kind] += price * share
                kinds[kind] += share
            word = part["name"].removeprefix("mcp__knujia__") if part["name"].startswith("mcp") else " ".join(re.sub(r"^cd [^&]*&& ", "", part["input"].get("command", part["name"])).split()[:2])
            tool = tools[word if set(shares) - {"work", "again"} else "work"]
            # What a reply brings about others came along with it, whatever the call was.
            news = len(output.partition("\nnews:")[2]) / 3.5 if part["name"].startswith("mcp") else 0
            if news:
                price_of_news = news * (2 + 0.1 * max(0, left - 1))
                told = tools["(news)"]
                told[0], told[1], told[2] = told[0] + 1, told[1] + news, told[2] + price_of_news
                came, price = came - news, price - price_of_news
            tool[0], tool[1], tool[2] = tool[0] + 1, tool[1] + came, tool[2] + price
        total = sum(kinds.values())
        kinds = Counter({k: v / total for k, v in kinds.items()}) if total else Counter(work=1)
        for part in said:
            for kind, share in kinds.items():
                cost[kind] += length(part) * rate * (7 + 0.1 * left) * share
        for kind, share in kinds.items():
            count[kind] += share
    for at, text in feedback:
        cost["carried"] += len(text) / 3.5 * (2 + 0.1 * (n - at))
    # What came in without being shown, such as what hooks say, is the rest up to the real price.
    real = 0
    for u in [final] if final else [turns[i]["usage"] for i in order]:
        real += (u.get("input_tokens") or 0) + 2 * (u.get("cache_creation_input_tokens") or 0) + 0.1 * (u.get("cache_read_input_tokens") or 0) + 5 * u["output_tokens"]
    return cost, count, tools, first, real


def main():
    for dir in map(Path, sys.argv[1:]):
        cost, count, tools, firsts, real = Counter(), Counter(), defaultdict(lambda: [0, 0, 0]), [], 0
        for file in sorted(dir.glob("*.jsonl")):
            if file.stem == "later":
                continue
            c, k, t, first, r = spend(file)
            cost, count, real = cost + c, count + k, real + r
            firsts.append(first)
            for word, numbers in t.items():
                tools[word] = [a + b for a, b in zip(tools[word], numbers)]
        print(f"{dir.name}: {real:,.0f} weighted tokens, {sum(count.values()):.0f} turns, a conversation begins with {firsts}; explained {sum(cost.values()):,.0f}")
        for kind in KINDS:
            print(f"  {kind:9} {count[kind]:5.0f} turns {cost[kind]:9,.0f} {cost[kind] / max(real, 1):4.0%}")
        for word, (calls, came, price) in sorted(tools.items(), key=lambda t: -t[1][2])[:14]:
            print(f"    {word[:30]:30} {calls:3} calls, {came / max(calls, 1):6,.0f} tokens each, {price:8,.0f} {price / max(real, 1):4.0%}")


if __name__ == "__main__":
    main()
