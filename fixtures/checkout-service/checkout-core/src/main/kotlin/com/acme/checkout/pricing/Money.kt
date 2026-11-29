@file:JvmName("Money")

package com.acme.checkout.pricing

import java.math.BigDecimal
import java.math.RoundingMode

private val HUNDRED = BigDecimal(100)

/** Rounds an amount to whole cents, half up. */
fun roundToCents(amount: BigDecimal): BigDecimal = amount.setScale(2, RoundingMode.HALF_UP)

/** [rate] percent of this amount, in cents. From Java: `Money.percent(amount, rate)`. */
fun BigDecimal.percent(rate: BigDecimal): BigDecimal = roundToCents(this * rate / HUNDRED)
