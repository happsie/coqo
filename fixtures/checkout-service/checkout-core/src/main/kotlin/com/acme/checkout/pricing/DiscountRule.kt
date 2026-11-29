package com.acme.checkout.pricing

import com.acme.checkout.order.Order
import java.math.BigDecimal

/** A pricing rule that may discount an order. Implemented in both Java and Kotlin. */
interface DiscountRule {
    /** A short, stable name, used in receipts and logs. */
    val name: String

    /** The discount this rule gives the order, in cents; zero when it does not apply. */
    fun discountFor(order: Order): BigDecimal
}
