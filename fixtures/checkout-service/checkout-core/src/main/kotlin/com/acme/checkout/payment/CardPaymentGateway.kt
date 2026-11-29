package com.acme.checkout.payment

import com.acme.checkout.order.Order
import java.math.BigDecimal

/** A fake card processor that declines charges above a limit. Implements the Java [PaymentGateway]. */
class CardPaymentGateway @JvmOverloads constructor(
    private val limit: BigDecimal = DEFAULT_LIMIT,
) : PaymentGateway {
    override fun charge(order: Order): PaymentResult {
        val amount = order.total()
        if (amount > limit) {
            order.markDeclined()
            return PaymentResult(order.id, amount, order.discount, isApproved = false, reason = "over the card limit")
        }
        order.markPaid()
        return PaymentResult(order.id, amount, order.discount, isApproved = true)
    }

    companion object {
        val DEFAULT_LIMIT: BigDecimal = BigDecimal("10000.00")
    }
}
