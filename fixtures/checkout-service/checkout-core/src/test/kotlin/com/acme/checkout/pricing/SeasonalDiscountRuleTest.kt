package com.acme.checkout.pricing

import com.acme.checkout.order.Order
import com.acme.checkout.order.OrderLine
import org.assertj.core.api.Assertions.assertThat
import org.junit.jupiter.api.Test
import java.math.BigDecimal

class SeasonalDiscountRuleTest {
    private val order = Order.of("c-1", OrderLine("sku-1", 1, BigDecimal("50.00")))

    @Test
    fun `a seasonal rule takes its percent off the subtotal`() {
        val rule: DiscountRule = SeasonalDiscountRule(BigDecimal("10"))
        assertThat(rule.discountFor(order)).isEqualByComparingTo("5.00")
        assertThat(rule.name).isEqualTo("seasonal")
    }

    @Test
    fun `a zero percent rule does not apply`() {
        assertThat(SeasonalDiscountRule(BigDecimal.ZERO).discountFor(order)).isEqualByComparingTo("0")
    }
}
