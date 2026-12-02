"""Orders and what they hold."""

from decimal import Decimal

import attrs


@attrs.define
class Item:
    """One line of an order."""

    sku: str
    price: Decimal
    quantity: int = 1

    def total(self) -> Decimal:
        """The price of the whole line."""
        return self.price * self.quantity


@attrs.define
class Order:
    """What a customer buys."""

    id: str
    items: list[Item] = attrs.field(factory=list)

    def subtotal(self) -> Decimal:
        """Every line's total, before tax."""
        return sum((item.total() for item in self.items), Decimal(0))
