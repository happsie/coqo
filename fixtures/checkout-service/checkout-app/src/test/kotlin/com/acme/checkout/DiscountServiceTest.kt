package com.acme.checkout

import com.acme.checkout.order.Order
import com.acme.checkout.order.OrderLine
import com.acme.checkout.pricing.SeasonalDiscountRule
import com.acme.checkout.pricing.VolumeDiscountRule
import org.assertj.core.api.Assertions.assertThat
import org.junit.jupiter.api.Test
import java.math.BigDecimal

class DiscountServiceTest {
    private val config = PricingConfig.defaults()
    private val rules = listOf(VolumeDiscountRule(10, BigDecimal("5")), SeasonalDiscountRule(BigDecimal("3")))
    private val service = DiscountService(rules, InMemoryLoyaltyClient(setOf("vip")), config)

    @Test
    fun `the best rule wins`() {
        val order = Order.of("c-1", OrderLine("mug", 10, BigDecimal("10.00")))
        // Volume: 10 items on one line, 6 percent of 100.00. Seasonal: 3 percent.
        assertThat(service.volumeDiscount(order)).isEqualByComparingTo("6.00")
        assertThat(service.applicableRules(order)).containsExactly("volume", "seasonal")
    }

    @Test
    fun `members get the loyalty bonus`() {
        val order = Order.of("vip", OrderLine("mug", 1, BigDecimal("100.00")))
        assertThat(service.volumeDiscount(order)).isEqualByComparingTo("5.00")
    }

    @Test
    fun `the discount is capped`() {
        val generous = DiscountService(listOf(SeasonalDiscountRule(BigDecimal("40"))), InMemoryLoyaltyClient(), config)
        val order = Order.of("c-1", OrderLine("mug", 1, BigDecimal("100.00")))
        assertThat(generous.volumeDiscount(order)).isEqualByComparingTo("20.00")
    }
}
