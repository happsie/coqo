package com.acme.checkout.order

import com.acme.checkout.pricing.roundToCents
import java.math.BigDecimal

/** One line of an [Order]: a product, how many, and the price of one. */
data class OrderLine(
    val sku: String,
    val quantity: Int,
    val unitPrice: BigDecimal,
) {
    init {
        require(quantity > 0) { "quantity must be positive, was $quantity" }
        require(unitPrice.signum() >= 0) { "unit price cannot be negative" }
    }

    fun total(): BigDecimal = roundToCents(unitPrice * quantity.toBigDecimal())
}
