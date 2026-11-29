package com.acme.checkout.pricing

import com.acme.checkout.order.Order
import java.math.BigDecimal

/** A flat seasonal discount. A Kotlin class extending the Java [AbstractDiscountRule]. */
class SeasonalDiscountRule(
    private val percent: BigDecimal,
) : AbstractDiscountRule("seasonal") {
    override fun appliesTo(order: Order): Boolean = percent.signum() > 0 && order.subtotal().signum() > 0

    override fun rate(order: Order): BigDecimal = percent
}
