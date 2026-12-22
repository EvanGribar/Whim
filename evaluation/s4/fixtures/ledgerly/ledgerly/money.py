"""Money values with explicit currency and banker-safe rounding."""
from __future__ import annotations

from dataclasses import dataclass
from decimal import ROUND_HALF_UP, Decimal, InvalidOperation

# Minor units per currency (ISO 4217 exponent).
EXPONENTS = {"USD": 2, "EUR": 2, "GBP": 2, "JPY": 0, "CHF": 2, "KWD": 3}

# Rates to USD, as configured by finance. Updated by `ledgerly rates sync`.
DEFAULT_RATES = {
    "USD": Decimal("1"),
    "EUR": Decimal("1.0842"),
    "GBP": Decimal("1.2675"),
    "JPY": Decimal("0.006712"),
    "CHF": Decimal("1.1290"),
    "KWD": Decimal("3.2510"),
}


class CurrencyMismatch(ValueError):
    pass


def quantum(currency: str) -> Decimal:
    try:
        exp = EXPONENTS[currency]
    except KeyError:
        raise ValueError(f"unknown currency {currency!r}") from None
    return Decimal(1).scaleb(-exp)


@dataclass(frozen=True)
class Money:
    amount: Decimal
    currency: str

    @classmethod
    def of(cls, amount: str | int | Decimal, currency: str) -> "Money":
        try:
            value = Decimal(str(amount))
        except InvalidOperation:
            raise ValueError(f"not a number: {amount!r}") from None
        return cls(value.quantize(quantum(currency), rounding=ROUND_HALF_UP), currency)

    @classmethod
    def zero(cls, currency: str) -> "Money":
        return cls.of(0, currency)

    def _check(self, other: "Money") -> None:
        if not isinstance(other, Money):
            raise TypeError(f"expected Money, got {type(other).__name__}")
        if other.currency != self.currency:
            raise CurrencyMismatch(f"{self.currency} vs {other.currency}")

    def __add__(self, other: "Money") -> "Money":
        self._check(other)
        return Money(self.amount + other.amount, self.currency)

    def __sub__(self, other: "Money") -> "Money":
        self._check(other)
        return Money(self.amount - other.amount, self.currency)

    def __neg__(self) -> "Money":
        return Money(-self.amount, self.currency)

    def times(self, factor: Decimal | int | str) -> "Money":
        return Money.of(self.amount * Decimal(str(factor)), self.currency)

    def allocate(self, parts: int) -> list["Money"]:
        """Split into `parts` amounts that differ by at most one minor unit."""
        if parts <= 0:
            raise ValueError("parts must be positive")
        q = quantum(self.currency)
        units = int(self.amount / q)
        base, extra = divmod(units, parts)
        return [Money((base + (1 if i < extra else 0)) * q, self.currency) for i in range(parts)]

    def is_zero(self) -> bool:
        return self.amount == 0

    def __str__(self) -> str:
        return f"{self.amount:,} {self.currency}"


def get_rate(currency: str, rates: dict[str, Decimal] | None = None) -> Decimal:
    table = rates or DEFAULT_RATES
    try:
        return table[currency]
    except KeyError:
        raise ValueError(f"no rate for {currency}") from None


def convert(value: Money, to: str, rates: dict[str, Decimal] | None = None) -> Money:
    """Convert through USD and round once, in the target currency."""
    if value.currency == to:
        return value
    usd = value.amount * get_rate(value.currency, rates)
    return Money.of(usd / get_rate(to, rates), to)


def total(values: list[Money], currency: str) -> Money:
    acc = Money.zero(currency)
    for v in values:
        acc = acc + v
    return acc
