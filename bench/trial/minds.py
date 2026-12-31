#!/usr/bin/env python3
"""Does it help agents to hear what the others change? The same team on the same tasks, with
different builds of Knujia: as it is, and with some of that news taken out. MINDS.md says what is
measured, and what came out.

    minds.py --model claude-haiku-5-5 [--agents 3] [--runs 3] [--build silent=/path/to/knujia …]

The builds take turns, as the computer is busy with other things too."""

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.dont_write_bytecode = True
import tasks  # noqa: E402
import trial  # noqa: E402
from tasks import Product  # noqa: E402

# Four change what is there, four build on it, and all of that in the same few functions. Whoever
# doesn't know what the others do writes for a ledger that doesn't exist any more.
TASKS = [
    ("Some pay for more than one", "In `add`, AMONG can say how much each one bears: `ann:2,ben` means that ann bears two parts and ben one. `Expense.among` is a dict from name to "
     "parts for that (`ann,ben` is one part each), and `Ledger.shares` splits by parts, still without losing a cent: what is left over goes to the first ones. Old files with a list must still load."),
    ("Every expense has a day", "Expenses have a `day`, such as `2026-12-01`. It is the first parameter of `Ledger.add` and the first field of `Expense`, and required there, so that nobody forgets it. "
     "The command is `add DAY WHO AMOUNT WHAT AMONG` then. `list` begins each line with the day. Old files without it load with the day `-`."),
    ("Say payer, not who", "Rename the field `who` of `Expense` to `payer`, and the parameter of the method that adds an expense, everywhere, also in the files we save. The old name must not work any more. Old files with `who` must still load."),
    ("shares gives pairs", "`Ledger.shares` returns a list of `(name, cents)` pairs, the biggest part first and names in alphabetical order where parts are equal, instead of a dict. Everything that uses it goes along. The app shows them in that order."),
    ("The command `person`", "`python3 -m split FILE person NAME` prints one line for each expense that NAME bears a part of, such as `3.34 of 10.00 for Pizza, paid by ann`, in the order of the ledger, and at the end `Together 3.34`."),
    ("The command `repay`", "`python3 -m split FILE repay DAY FROM TO AMOUNT` records that FROM gave TO money: an expense that FROM paid and only TO bears, and `list` shows it as `ben paid 5.00 for Repayment`. Until expenses have a day (another task) DAY is accepted and not kept."),
    ("The command `totals`", "`python3 -m split FILE totals` prints one line for each person in alphabetical order: what they paid and what they bore, such as `ann paid 10.00 and bore 3.34`."),
    ("The command `import`", "`python3 -m split FILE import LIST` adds the expenses from a text file with one line each, `day;name;amount;text`, such as `2026-12-01;ann;12,50;Pizza`, shared equally by everyone "
     "who is in the ledger already or in the list. If any line is wrong, nothing is added, it says which line, and exits with 1."),
]


# --- The hidden tests, through the command line, on a file as it was saved before all of this. ---

def lines_of(tree, *args, expenses=tasks.TRIP):
    return Product(tree, expenses).lines(*args)


def run_python(tree, code, expenses=tasks.TRIP):
    file = Product(tree, expenses).file
    done = subprocess.run([sys.executable, "-B", "-c", f"import json, sys; from split.ledger import *\nl = load(sys.argv[1])\n{code}", file], cwd=tree, capture_output=True, text=True, timeout=20)
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


def parts(tree):
    product = Product(tree)
    assert product.run("add", "2026-12-01", "ann", "10.00", "Pizza", "ann:2,ben")[0] == 0
    assert sorted(product.lines("balances")) == ["ann 3.33", "ben -3.33"]


def days(tree):
    product = Product(tree, [("cem", 300, "Tea", ["cem"])])
    assert product.run("add", "2026-12-01", "ann", "12.50", "Pizza", "ann,ben")[0] == 0
    assert product.lines("list") == ["- cem paid 3.00 for Tea", "2026-12-01 ann paid 12.50 for Pizza"]


def payer(tree):
    assert run_python(tree, "save(l, sys.argv[1]); e = l.expenses[0]; print(e.payer, hasattr(e, 'who'), '\"who\"' in open(sys.argv[1]).read())") == "ann False False"


def pairs(tree):
    code = "print([[tuple(s) for s in l.shares(e)] for e in l.expenses])"
    assert run_python(tree, code, [("ann", 1000, "Pizza", ["cem", "ben", "ann"])]) == "[[('cem', 334), ('ann', 333), ('ben', 333)]]"


def person(tree):
    assert lines_of(tree, "person", "ann") == ["30.00 of 90.00 for Hotel, paid by ann", "5.00 of 15.00 for Taxi, paid by ben", "5.00 of 10.00 for Pizza, paid by cem", "Together 40.00"]


def repay(tree):
    product = Product(tree, [("ann", 1000, "Pizza", ["ann", "ben"])])
    assert product.run("repay", "2026-12-02", "ben", "ann", "5.00")[0] == 0
    assert sorted(product.lines("balances")) == ["ann 0.00", "ben 0.00"] and product.lines("list")[1] == "2026-12-02 ben paid 5.00 for Repayment"


def totals(tree):
    assert lines_of(tree, "totals") == ["ann paid 90.00 and bore 40.00", "ben paid 15.00 and bore 35.00", "cem paid 10.00 and bore 40.00"]


def imported(tree):
    product = Product(tree, [("cem", 300, "Tea", ["cem"])])
    bank = Path(tempfile.mkstemp()[1])
    bank.write_text("2026-12-01;ann;12,50;Pizza\n2026-12-02;ben;3.10;Bus, late\n")
    assert product.run("import", bank)[0] == 0
    assert product.lines("list")[1:] == ["2026-12-01 ann paid 12.50 for Pizza", "2026-12-02 ben paid 3.10 for Bus, late"]
    bank.write_text("2026-12-01;ann;1,00;Water\n2026-12-01;ann;much;Pizza\n")
    assert product.run("import", bank)[0] == 1 and len(product.lines("list")) == 3


def nothing_broken(tree):
    assert sorted(lines_of(tree, "balances")) == ["ann 50.00", "ben -20.00", "cem -30.00"] and len(lines_of(tree, "list")) == 3


HIDDEN = [parts, days, payer, pairs, person, repay, totals, imported, nothing_broken]

# --- What we look for in what the agents saw ---

# What comes of writing for code that isn't there any more.
STALE = re.compile(r"^(?:\w+\.)*(?:AttributeError|TypeError|ImportError|KeyError): .*$", re.M)
# The first that fits. One message may say more than one thing.
KINDS = {"outdated": r"^(Changed on trunk|Not as you know it)", "collides": r"^Your edits and those of|, which you (delete|are changing)",
         "plan": r"^\S+ (is near you|edits |is on )", "calls": r"is changing what you use|has begun to use", "same place": r"is changing "}


class Minds(trial.Knujia):
    checks = True

    def __init__(self, dir, knujia):
        super().__init__(dir, knujia)
        if not self.checks:
            self.pat("policy", "--set", json.dumps({"checks": []}))


def run(build, knujia, a):
    side_of = type("Minds", (Minds,), {"checks": a.checks})
    dir = Path(tempfile.mkdtemp(prefix="minds-")).resolve()
    (dir / "trees").mkdir()
    (dir / "log").mkdir()
    side = None
    try:
        side = side_of(dir, knujia)
        return watch(side, build, dir, a)
    finally:
        side_of.close(dir)
        if a.keep:
            print(f"kept: {dir}", file=sys.stderr)
        else:
            shutil.rmtree(dir, ignore_errors=True)


def watch(side, build, dir, a):
    side.numbers = [side.add_task(*task) for task in TASKS]
    trees, load = dir / "trees", os.getloadavg()[0]
    began = time.time()
    agents = [trial.Agent(side, name, a.model, dir / "log") for name in trial.NAMES[: a.agents]]
    done_at = None
    while time.time() - began < a.minutes * 60 and any(agent.thread.is_alive() for agent in agents):
        mine = ",".join(map(str, side.numbers))
        if done_at is None and not side.rows(f"SELECT id FROM tasks WHERE id IN ({mine}) AND state <> 'done'"):
            done_at = time.time() - began
        if done_at is not None:
            # What the agents thought of themselves isn't part of this, and may keep them busy for ever.
            for number in side.rows("SELECT id FROM tasks WHERE state = 'open'"):
                side.pat("task", f"T{number}", "--state", "done", "--note", "Not needed.")
        time.sleep(0.5)
    for agent in agents:
        if agent.thread.is_alive():
            agent.kill()
            agent.thread.join(timeout=10)
    passed, broken, states = set(), [], side.history(trees)
    for at, commit in states:
        head = trees / commit
        now = score(head)
        if passed - now or subprocess.run(trial.TESTS, cwd=head, capture_output=True).returncode:
            broken.append(f"{commit}: {', '.join(sorted(passed - now)) or 'its own tests'}")
        passed = now
    calls = [call for agent in agents for call in agent.calls]
    news = side.rows("SELECT replace(m.text, char(10), ' ') FROM messages m JOIN receipts r ON r.message = m.id JOIN agents g ON g.name = r.agent WHERE m.sender = '' AND r.read IS NOT NULL AND NOT g.person")
    told = {kind: [] for kind in KINDS}
    for text in news:
        kind = next((kind for kind, words in KINDS.items() if re.search(words, text)), None)
        if kind:
            told[kind].append(text)
    lands = [call["output"] for call in calls if call["tool"].endswith("__land") or re.search(r"\bknujia land\b", call["input"])]
    return {
        "build": build, "model": a.model, "load": round(load), "seconds": round(done_at or -1), "until_all_stopped": round(time.time() - began),
        "passed": f"{len(passed)}/{len(HIDDEN)}", "missing": sorted({t.__name__ for t in HIDDEN} - passed), "open_tasks": side.open_tasks(), "landed": sum(at >= began for at, _ in states),
        "land_calls": len(lands), "not_landed": sum(bool(re.search("not.landed", out)) for out in lands), "sent_back": side.kicked, "broken_on_trunk": broken,
        "stale_errors": sum(len(set(STALE.findall(call["output"]))) for call in calls), "calls": len(calls), **trial.tokens(agents),
        "news": {kind: [len(texts), sum(map(len, texts)) // 4] for kind, texts in told.items()},
    }


def score(tree):
    passed = set()
    for test in HIDDEN:
        try:
            test(tree)
            passed.add(test.__name__)
        except (AssertionError, AttributeError, KeyError, TypeError, ValueError, IndexError, subprocess.TimeoutExpired):
            pass
    return passed


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--model", required=True)
    p.add_argument("--agents", type=int, default=3)
    p.add_argument("--runs", type=int, default=1)
    p.add_argument("--minutes", type=float, default=15)
    p.add_argument("--build", action="append", default=[], help="another one to compare with: NAME=PATH")
    p.add_argument("--no-checks", dest="checks", action="store_false", help="land without the tests: what is broken is only seen on trunk")
    p.add_argument("--keep", action="store_true")
    p.add_argument("--out", default="/dev/null", help="results go to the end of this file too")
    p.add_argument("--knujia", default=str(trial.HERE.parents[1] / "target/debug/knujia"))
    a = p.parse_args()
    builds, results = {"as it is": a.knujia, **dict(build.split("=", 1) for build in a.build)}, {}
    for turn in range(a.runs):
        # Whoever begins has the warmer computer, so they take turns in that, too.
        for build in list(builds)[:: 1 if turn % 2 == 0 else -1]:
            result = run(build, builds[build], a)
            results.setdefault(build, []).append(result)
            print(json.dumps(result), flush=True)
            with open(a.out, "a") as out:
                out.write(json.dumps(result) + "\n")
    for build, all in results.items():
        middle = {key: statistics.median(r[key] for r in all) for key in ("seconds", "land_calls", "not_landed", "stale_errors", "calls", "read", "written", "cost")}
        print(f"{build}: {middle}", file=sys.stderr)


if __name__ == "__main__":
    main()
