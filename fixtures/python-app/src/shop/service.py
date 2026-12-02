"""The checkout: totals an order, adds tax and charges it."""

import json
from decimal import Decimal

from shop.gateways import PaymentGateway
from shop.models import Order

TAX_RATE = Decimal("0.25")


def with_tax(amount: Decimal) -> Decimal:
    """`amount` with tax added, to the cent."""
    return (amount * (1 + TAX_RATE)).quantize(Decimal("0.01"))


class CheckoutService:
    """Charges orders through a gateway."""

    def __init__(self, gateway: PaymentGateway) -> None:
        self.gateway = gateway

    def checkout(self, order: Order) -> str:
        """Charge `order` with tax; a receipt as JSON."""
        total = with_tax(order.subtotal())
        reference = self.gateway.charge(order.id, total)
        return json.dumps({"order": order.id, "total": str(total), "payment": reference})
