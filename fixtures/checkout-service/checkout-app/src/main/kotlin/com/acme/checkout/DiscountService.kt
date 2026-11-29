package com.acme.checkout

import com.acme.checkout.loyalty.LoyaltyClient
import com.acme.checkout.order.Order
import com.acme.checkout.pricing.DiscountRule
import com.acme.checkout.pricing.percent
import com.acme.checkout.pricing.roundToCents
import org.springframework.stereotype.Service
import java.math.BigDecimal

/** Picks the discount for an order: the best rule, a loyalty bonus, and a cap. */
@Service
class DiscountService(
    private val rules: List<DiscountRule>,
    private val loyalty: LoyaltyClient,
    private val config: PricingConfig,
) {
    fun volumeDiscount(order: Order): BigDecimal {
        val subtotal = order.subtotal()
        var discount = rules.maxOfOrNull { it.discountFor(order) } ?: BigDecimal.ZERO
        if (loyalty.isMember(order.customerId)) {
            discount += subtotal.percent(config.loyaltyPercent)
        }
        return roundToCents(discount.min(subtotal.percent(config.maxPercent)))
    }

    /** The names of the rules that give this order a discount. */
    fun applicableRules(order: Order): List<String> =
        rules.filter { it.discountFor(order).signum() > 0 }.map { it.name }
}
