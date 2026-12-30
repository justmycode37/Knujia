"""What everyone paid, and what that means for each of them."""

import json
from dataclasses import asdict, dataclass


@dataclass
class Expense:
    who: str
    cents: int
    what: str
    among: list


class Ledger:
    def __init__(self, expenses=()):
        self.expenses = list(expenses)

    def add(self, who, cents, what, among):
        if cents <= 0:
            raise ValueError("an expense must be more than nothing")
        if not among:
            raise ValueError("somebody has to share it")
        self.expenses.append(Expense(who, cents, what, list(among)))

    def people(self):
        names = {name for e in self.expenses for name in [e.who, *e.among]}
        return sorted(names)

    def shares(self, expense):
        """What each one's part of an expense is. The parts always add up to it."""
        each, rest = divmod(expense.cents, len(expense.among))
        return {name: each + (i < rest) for i, name in enumerate(expense.among)}

    def balances(self):
        """More than zero: gets money back. Less: owes it."""
        balances = dict.fromkeys(self.people(), 0)
        for e in self.expenses:
            balances[e.who] += e.cents
            for name, part in self.shares(e).items():
                balances[name] -= part
        return balances


def load(path):
    try:
        with open(path) as file:
            return Ledger(Expense(**e) for e in json.load(file))
    except FileNotFoundError:
        return Ledger()


def save(ledger, path):
    with open(path, "w") as file:
        json.dump([asdict(e) for e in ledger.expenses], file, indent=1)
