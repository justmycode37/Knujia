"""python -m split FILE COMMAND …"""

import sys

from split import ledger as ledgers
from split import report
from split.money import parse

USAGE = """python -m split FILE COMMAND
  add WHO AMOUNT WHAT AMONG   ann paid 12.50 for Pizza, shared by ann,ben
  list                        all expenses
  balances                    who gets money back, and who owes it"""


def main(args):
    if len(args) < 2:
        print(USAGE)
        return 2
    path, command, *rest = args
    ledger = ledgers.load(path)
    try:
        if command == "add":
            who, amount, what, among = rest
            ledger.add(who, parse(amount), what, among.split(","))
            ledgers.save(ledger, path)
        elif command == "list":
            print(report.expenses(ledger))
        elif command == "balances":
            print(report.balances(ledger))
        else:
            print(USAGE)
            return 2
    except ValueError as error:
        print(error, file=sys.stderr)
        return 1
    return 0
