"""What people get to read."""

from split.money import show


def expenses(ledger):
    return "\n".join(f"{e.who} paid {show(e.cents)} for {e.what}" for e in ledger.expenses)


def balances(ledger):
    lines = []
    for name, cents in ledger.balances().items():
        lines.append(f"{name} {show(cents)}")
    return "\n".join(lines)
