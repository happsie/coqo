from decimal import Decimal

from shop.gateways import ArrayGateway, LoggingGateway
from shop.models import Item, Order
from shop.service import CheckoutService, with_tax


def test_checkout_charges_the_total_with_tax() -> None:
    gateway = ArrayGateway()
    service = CheckoutService(LoggingGateway(gateway))
    order = Order("o-1", [Item("apple", Decimal("2.00"), 3)])
    receipt = service.checkout(order)
    assert gateway.payments == [("o-1", Decimal("7.50"))]
    assert '"payment": "pay-1"' in receipt


def test_with_tax_rounds_to_the_cent() -> None:
    assert with_tax(Decimal("0.01")) == Decimal("0.01")
