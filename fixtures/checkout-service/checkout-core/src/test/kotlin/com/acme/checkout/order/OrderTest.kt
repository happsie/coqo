package com.acme.checkout.order

import com.acme.checkout.payment.CardPaymentGateway
import org.assertj.core.api.Assertions.assertThat
import org.assertj.core.api.Assertions.assertThatThrownBy
import org.junit.jupiter.api.Test
import java.math.BigDecimal

/** Kotlin tests of the Java [Order]. */
class OrderTest {
    private val order =
        Order.of(
            "c-1",
            OrderLine("sku-1", 2, BigDecimal("19.99")),
            OrderLine("sku-2", 1, BigDecimal("5.00")),
        )

    @Test
    fun `subtotal sums the lines`() {
        assertThat(order.subtotal()).isEqualByComparingTo("44.98")
        assertThat(order.itemCount()).isEqualTo(3)
        assertThat(order.status).isEqualTo(OrderStatus.OPEN)
    }

    @Test
    fun `a discount is capped at the subtotal`() {
        order.applyDiscount(BigDecimal("100"))
        assertThat(order.total()).isEqualByComparingTo("0")
    }

    @Test
    fun `a negative discount is rejected`() {
        assertThatThrownBy { order.applyDiscount(BigDecimal("-1")) }
            .isInstanceOf(IllegalArgumentException::class.java)
    }

    @Test
    fun `the card gateway declines over its limit`() {
        val result = CardPaymentGateway(BigDecimal("10.00")).charge(order)
        assertThat(result.isApproved).isFalse()
        assertThat(order.status).isEqualTo(OrderStatus.DECLINED)
    }
}
