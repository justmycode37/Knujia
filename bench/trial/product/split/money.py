"""Amounts are whole cents everywhere. Only here are they text."""


def parse(text):
    """Reads "12.50", "12,50" and "12"."""
    whole, _, cents = text.strip().replace(",", ".").partition(".")
    if not whole.isdigit() or len(cents) > 2 or (cents and not cents.isdigit()):
        raise ValueError(f"{text!r} is not an amount")
    return int(whole) * 100 + int(cents.ljust(2, "0"))


def show(cents):
    sign = "-" if cents < 0 else ""
    return f"{sign}{abs(cents) // 100}.{abs(cents) % 100:02}"
