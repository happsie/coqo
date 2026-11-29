package com.acme.checkout.payment

import java.math.BigDecimal

/** The outcome of charging an order. */
data class PaymentResult(
    val orderId: String,
    val amount: BigDecimal,
    val discount: BigDecimal,
    val isApproved: Boolean,
    val reason: String? = null,
)
