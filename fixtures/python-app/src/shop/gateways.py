"""Payment gateways: an interface and two implementations."""

import logging
from abc import ABC, abstractmethod
from decimal import Decimal

log = logging.getLogger(__name__)


class PaymentGateway(ABC):
    """Takes payments."""

    @abstractmethod
    def charge(self, order_id: str, amount: Decimal) -> str:
        """Charge `amount` for `order_id`; the payment's reference."""


class ArrayGateway(PaymentGateway):
    """Keeps the payments in memory."""

    def __init__(self) -> None:
        self.payments: list[tuple[str, Decimal]] = []

    def charge(self, order_id: str, amount: Decimal) -> str:
        self.payments.append((order_id, amount))
        return f"pay-{len(self.payments)}"


class LoggingGateway(PaymentGateway):
    """Logs each payment, then passes it on."""

    def __init__(self, inner: PaymentGateway) -> None:
        self.inner = inner

    def charge(self, order_id: str, amount: Decimal) -> str:
        log.info("charging %s for %s", amount, order_id)
        return self.inner.charge(order_id, amount)
