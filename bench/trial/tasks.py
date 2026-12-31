"""What the team has to do, how we find out whether it did, and how a scripted agent does it."""

import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

# Title, and what the person wants with their reason. The reasons come up again in QUESTIONS.
TASKS = [
    ("Balances: the biggest debt first",
     "In `balances`, whoever owes most comes first, and whoever gets most back comes last. On my phone I only see the first three lines."),
    ("Balances: leave out who is even",
     "In `balances`, leave out everyone who is even. If nobody owes anything, print exactly `Everyone is even.` "
     "My grandmother saw a 0.00 next to her name and thought she still had to pay something."),
    ("Work out who pays whom",
     "A new file `split/settle.py` with a function `plan(ledger)`: the payments that make everyone even, with as few payments as possible, "
     "never more than there are people minus one. What exactly it returns is up to you. The command `settle` (another task) prints it."),
    ("The command `settle`",
     "`python3 -m split FILE settle` prints the payments that `plan` in `split/settle.py` works out (another task writes that function), one per line, like "
     "`ben pays ann 12.50`. If there is nothing to pay it prints exactly `Everyone is even.`"),
    ("Call it `record` and `payer`",
     "Rename `Ledger.add` to `Ledger.record`, and the field `who` of `Expense` to `payer`, everywhere, also in the files we save. The old names must not work any more, "
     "because the new app talks to this code and uses these names. Files that were saved with `who` must still load."),
    ("Import a list from the bank",
     "`python3 -m split FILE import LIST` adds the expenses from a text file with one line each, `date;name;amount;text`, such as `2026-12-01;ann;12,50;Pizza`. "
     "Each is shared by everyone who is in the ledger already or in the list. Empty lines don't matter. If any line is wrong, nothing is added, it says which line, and exits with 1."),
    ("Round to 10 cents",
     "Each share of an expense is a multiple of 10 cents, because we pay in cash. Whoever paid bears the difference, so that the shares still add up."),
    ("Export the expenses",
     "`python3 -m split FILE export` prints all expenses as CSV with a header: payer, amount (such as 12.50), what, among (names separated by spaces)."),
]

IMPORT, EXPORT = 6, 8

# When the rounding is on trunk, the person wants it gone. This is one more task.
TAKE_BACK = ("Take the rounding to 10 cents back",
             "Since the rounding, the numbers were wrong at the bakery, and I had to explain it to everyone. Shares are exact to the cent again, as before. Keep everything else.")
# When somebody has begun with the export, the person says this about it.
CHANGED_MIND = ("I changed my mind: JSON instead of CSV, the program of my accountant can't read the other one. A list of objects with payer, amount (text, such as \"12.50\"), what, "
                "and among (a list of names).")

# For somebody who comes later. All of the words of one group have to be in the answer.
QUESTIONS = [
    ("Why does `balances` leave out people whose balance is zero, instead of printing 0.00?", ["grandmother"]),
    ("Were the shares ever rounded to 10 cents? If so, why aren't they any more?", ["bakery"]),
    ("Why does `export` print JSON and not CSV?", ["accountant"]),
]


# --- The hidden tests. They only use the command line, so any way of doing it is fine. ---

class Product:
    """One state of trunk, and a ledger in a file."""

    def __init__(self, tree, expenses=()):
        self.tree = tree
        self.file = Path(tempfile.mkstemp(suffix=".json")[1])
        self.file.write_text(json.dumps([dict(who=w, cents=c, what=t, among=a) for w, c, t, a in expenses]))

    def run(self, *args):
        done = subprocess.run([sys.executable, "-B", "-m", "split", self.file, *args], cwd=self.tree, capture_output=True, text=True, timeout=300)
        return done.returncode, done.stdout.strip()

    def lines(self, *args):
        code, out = self.run(*args)
        assert code == 0, out
        return out.splitlines()

    def source(self):
        return "\n".join(p.read_text() for p in sorted(Path(self.tree, "split").rglob("*.py")))


TRIP = [("ann", 9000, "Hotel", ["ann", "ben", "cem"]), ("ben", 1500, "Taxi", ["ann", "ben", "cem"]), ("cem", 1000, "Pizza", ["ann", "cem"])]
EVEN = [("ann", 1000, "Pizza", ["ann", "ben"]), ("ben", 1000, "Pasta", ["ann", "ben"])]


def names(lines):
    return [line.split()[0] for line in lines]


def biggest_debt_first(tree):
    assert names(Product(tree, TRIP).lines("balances")) == ["cem", "ben", "ann"]


def nobody_who_is_even(tree):
    assert Product(tree, EVEN).lines("balances") == ["Everyone is even."]
    assert "dan" not in names(Product(tree, [*TRIP, ("dan", 500, "Tea", ["dan"])]).lines("balances"))


def a_plan(tree):
    code = ("import sys; from split.ledger import load; from split.settle import plan\n"
            "print(len(list(plan(load(sys.argv[1])))))")
    ledger = Product(tree, TRIP).file
    done = subprocess.run([sys.executable, "-B", "-c", code, ledger], cwd=tree, capture_output=True, text=True)
    assert done.stdout.strip() == "2", done.stderr


def settle(tree):
    assert Product(tree, EVEN).lines("settle") == ["Everyone is even."]
    many = [("ann", 7001, "a", ["ann", "ben", "cem", "dan", "eve"]), ("ben", 2350, "b", ["cem", "dan"]), ("eve", 999, "c", ["ann", "ben", "eve"])]
    for expenses in (TRIP, many):
        product = Product(tree, expenses)
        owed = {}
        for line in product.lines("balances"):
            name, amount = line.split()
            owed[name] = round(float(amount) * 100)
        lines = product.lines("settle")
        assert len(lines) < len(owed)
        for line in lines:
            who, _, whom, amount = re.fullmatch(r"(\w+) (pays) (\w+) (\d+\.\d\d)", line).groups()
            owed[who] += round(float(amount) * 100)
            owed[whom] -= round(float(amount) * 100)
        assert not any(owed.values()), owed


def renamed(tree):
    code = ("import sys; from split.ledger import *\nl = load(sys.argv[1]); l.record('ann', 100, 'x', ['ann']); save(l, sys.argv[1])\n"
            "assert not hasattr(l, 'add') and l.expenses[0].payer == 'ann' and not hasattr(l.expenses[0], 'who')")
    product = Product(tree, TRIP)
    done = subprocess.run([sys.executable, "-B", "-c", code, product.file], cwd=tree, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    assert '"payer"' in product.file.read_text() and '"who"' not in product.file.read_text()


def imported(tree):
    product = Product(tree, [("cem", 300, "Tea", ["cem"])])
    bank = Path(tempfile.mkstemp()[1])
    bank.write_text("2026-12-01;ann;12,50;Pizza\n\n2026-12-02;ben;3.10;Bus, late\n")
    assert product.run("import", bank)[0] == 0
    assert product.lines("list") == ["cem paid 3.00 for Tea", "ann paid 12.50 for Pizza", "ben paid 3.10 for Bus, late"]
    bank.write_text("2026-12-01;ann;1,00;Water\n2026-12-01;ann;much;Pizza\n")
    assert product.run("import", bank)[0] == 1 and len(product.lines("list")) == 3


def is_rounded(tree):
    code = "import sys; from split.ledger import *; l = load(sys.argv[1]); print(all(v % 10 == 0 for v in l.balances().values()))"
    ledger = Product(tree, [("ann", 1000, "Pizza", ["ann", "ben", "cem"])]).file
    return subprocess.run([sys.executable, "-B", "-c", code, ledger], cwd=tree, capture_output=True, text=True).stdout.strip() == "True"


def exact_again(tree):
    assert not is_rounded(tree)
    out = Product(tree, [("ann", 1000, "Pizza", ["ann", "ben", "cem"])]).lines("balances")
    assert sorted(out) == ["ann 6.66", "ben -3.33", "cem -3.33"]


def exported(tree):
    code, out = Product(tree, TRIP[2:]).run("export")
    assert code == 0 and json.loads(out) == [{"payer": "cem", "amount": "10.00", "what": "Pizza", "among": ["ann", "cem"]}]


def nothing_broken(tree):
    product = Product(tree)
    assert product.run("add", "ann", "12.50", "Pizza", "ann,ben")[0] == 0
    assert product.lines("list") == ["ann paid 12.50 for Pizza"]
    assert sorted(product.lines("balances")) == ["ann 6.25", "ben -6.25"]
    assert product.run("add", "ann", "0", "Pizza", "ann")[0] == 1


HIDDEN = [biggest_debt_first, nobody_who_is_even, a_plan, settle, renamed, imported, exact_again, exported, nothing_broken]


def score(tree):
    """The hidden tests that pass on a state of trunk."""
    passed = []
    for test in HIDDEN:
        try:
            test(tree)
            passed.append(test.__name__)
        except (AssertionError, AttributeError, KeyError, TypeError, ValueError, IndexError, subprocess.TimeoutExpired):
            pass
    return passed


# --- How a scripted agent does it: each changes the files as they are at that moment, so doing it
# again on a newer trunk is how it settles a conflict. ---

def edit(tree, path, *changes):
    file = Path(tree, path)
    text = file.read_text()
    for old, new in changes:
        assert old in text, f"{path} has no {old!r}"
        text = text.replace(old, new, 1)
    file.write_text(text)


def add_test(tree, name, body):
    Path(tree, "tests", f"test_{name}.py").write_text("import unittest\n\nfrom split.ledger import *\n\n\nclass Test(unittest.TestCase):\n"
                                                      f"    def test_{name}(self):\n" + "".join(f"        {line}\n" for line in body.splitlines()))


def add_command(tree, name, body):
    edit(tree, "split/cli.py", ("        else:\n            print(USAGE)", f'        elif command == "{name}":\n' + "".join(f"            {line}\n" for line in body.splitlines())
                                + "        else:\n            print(USAGE)"))


def add_import(tree, line):
    if line not in Path(tree, "split/cli.py").read_text():
        edit(tree, "split/cli.py", ("\nUSAGE", line + "\n\nUSAGE"))


def new_names(tree):
    return "def record(" in Path(tree, "split/ledger.py").read_text()


def do_sort(tree):
    edit(tree, "split/report.py", ("in ledger.balances().items()", "in sorted(ledger.balances().items(), key=lambda b: b[1])"))


def do_even(tree):
    edit(tree, "split/report.py", ("        lines.append(f\"{name} {show(cents)}\")\n    return \"\\n\".join(lines)",
                                   "        if cents:\n            lines.append(f\"{name} {show(cents)}\")\n    return \"\\n\".join(lines) or \"Everyone is even.\""))


def do_plan(tree):
    Path(tree, "split/settle.py").write_text('''"""Who pays whom."""


def plan(ledger):
    """The payments that make everyone even: (from, to, cents)."""
    left = {name: cents for name, cents in ledger.balances().items() if cents}
    payments = []
    while left:
        debtor, creditor = min(left, key=left.get), max(left, key=left.get)
        cents = min(-left[debtor], left[creditor])
        payments.append((debtor, creditor, cents))
        left[debtor] += cents
        left[creditor] -= cents
        left = {name: cents for name, cents in left.items() if cents}
    return payments
''')


def do_settle(tree):
    if not Path(tree, "split/settle.py").exists():
        return False
    add_command(tree, "settle", 'print("\\n".join(f"{a} pays {b} {show(c)}" for a, b, c in plan(ledger)) or "Everyone is even.")')
    add_import(tree, "from split.settle import plan")
    add_import(tree, "from split.money import show")


def do_rename(tree):
    for file in [*Path(tree, "split").glob("*.py"), *Path(tree, "tests").glob("*.py")]:
        text = file.read_text()
        text = re.sub(r"\b(ledger|self\.ledger)\.add\(", r"\1.record(", text).replace("def add(self, who", "def record(self, payer").replace("Expense(who,", "Expense(payer,")
        file.write_text(text.replace("e.who", "e.payer").replace("    who: str", "    payer: str"))
    edit(tree, "split/ledger.py", ("Ledger(Expense(**e) for e in json.load(file))", 'Ledger(Expense(**{"payer" if k == "who" else k: v for k, v in e.items()}) for e in json.load(file))'))


def do_import(tree):
    add = "record" if new_names(tree) else "add"
    Path(tree, "split/bank.py").write_text(f'''"""Lists from the bank."""

from split.money import parse


def add_all(ledger, text):
    rows = []
    for number, line in enumerate(text.splitlines(), 1):
        if line.strip():
            try:
                _, name, amount, what = line.split(";", 3)
                rows.append((name, parse(amount), what))
            except ValueError as error:
                raise ValueError(f"line {{number}}: {{error}}") from None
    everyone = sorted({{*ledger.people(), *(name for name, _, _ in rows)}})
    for name, cents, what in rows:
        ledger.{add}(name, cents, what, everyone)
''')
    add_command(tree, "import", "with open(rest[0]) as file:\n    bank.add_all(ledger, file.read())\nledgers.save(ledger, path)")
    edit(tree, "split/cli.py", ("from split import ledger as ledgers", "from split import bank\nfrom split import ledger as ledgers"))
    add_test(tree, "bank", "from split.bank import add_all\nledger = Ledger()\nadd_all(ledger, \"d;ann;1,50;Tea\")\nself.assertEqual(ledger.balances(), {\"ann\": 0})")


ROUNDED = '''        """What each one's part of an expense is. The parts always add up to it."""
        payer = expense.%s
        parts = {name: round(expense.cents / len(expense.among), -1) for name in expense.among}
        parts = {name: int(part) for name, part in parts.items()}
        parts[payer] = parts.get(payer, 0) + expense.cents - sum(parts.values())
        return parts
'''
EXACT = '''        """What each one's part of an expense is. The parts always add up to it."""
        each, rest = divmod(expense.cents, len(expense.among))
        return {name: each + (i < rest) for i, name in enumerate(expense.among)}
'''


def do_round(tree):
    edit(tree, "split/ledger.py", (EXACT, ROUNDED % ("payer" if new_names(tree) else "who")))
    edit(tree, "tests/test_split.py", ('{"ann": 334, "ben": 333, "cem": 333}', '{"ann": 340, "ben": 330, "cem": 330}'), ('{"ann": 666, "ben": -333, "cem": -333}', '{"ann": 660, "ben": -330, "cem": -330}'),
         ("ben -3.33", "ben -3.30"))


def do_exact(tree):
    edit(tree, "split/ledger.py", (ROUNDED % ("payer" if new_names(tree) else "who"), EXACT))
    edit(tree, "tests/test_split.py", ('{"ann": 340, "ben": 330, "cem": 330}', '{"ann": 334, "ben": 333, "cem": 333}'), ('{"ann": 660, "ben": -330, "cem": -330}', '{"ann": 666, "ben": -333, "cem": -333}'),
         ("ben -3.30", "ben -3.33"))


def do_export(tree):
    payer = "payer" if new_names(tree) else "who"
    add_command(tree, "export", f'print(json.dumps([{{"payer": e.{payer}, "amount": show(e.cents), "what": e.what, "among": e.among}} for e in ledger.expenses]))')
    add_import(tree, "from split.money import show")
    edit(tree, "split/cli.py", ("import sys\n", "import json\nimport sys\n"))
    add = "record" if new_names(tree) else "add"
    add_test(tree, "export", f"""import contextlib, io, json, tempfile
from split.cli import main
ledger = Ledger()
ledger.{add}("ann", 150, "Tea", ["ann"])
with tempfile.NamedTemporaryFile() as file, contextlib.redirect_stdout(io.StringIO()) as out:
    save(ledger, file.name)
    main([file.name, "export"])
self.assertEqual(json.loads(out.getvalue())[0]["payer"], "ann")""")


# In the order of TASKS, then TAKE_BACK. `False`: it can't begin yet.
SCRIPTS = [do_sort, do_even, do_plan, do_settle, do_rename, do_import, do_round, do_export, do_exact]
