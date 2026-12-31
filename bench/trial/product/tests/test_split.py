import unittest

from split import report
from split.ledger import Ledger
from split.money import parse, show


class Money(unittest.TestCase):
    def test_amounts(self):
        self.assertEqual([parse("12.50"), parse("12,5"), parse("3")], [1250, 1250, 300])
        self.assertEqual([show(1250), show(-5)], ["12.50", "-0.05"])
        with self.assertRaises(ValueError):
            parse("a lot")


class Expenses(unittest.TestCase):
    def setUp(self):
        self.ledger = Ledger()
        self.ledger.add("ann", 1000, "Pizza", ["ann", "ben", "cem"])

    def test_nothing_gets_lost_between_shares(self):
        self.assertEqual(self.ledger.shares(self.ledger.expenses[0]), {"ann": 334, "ben": 333, "cem": 333})

    def test_balances(self):
        self.assertEqual(self.ledger.balances(), {"ann": 666, "ben": -333, "cem": -333})
        self.assertIn("ben -3.33", report.balances(self.ledger))
