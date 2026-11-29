package com.acme.checkout.pricing;

import static org.assertj.core.api.Assertions.assertThat;

import com.acme.checkout.order.Order;
import com.acme.checkout.order.OrderLine;
import java.math.BigDecimal;
import org.junit.jupiter.api.Test;

/** Java tests of the Kotlin top-level functions in Money.kt. */
class MoneyTest {
    @Test
    void roundsHalfUpToCents() {
        assertThat(Money.roundToCents(new BigDecimal("1.005"))).isEqualByComparingTo("1.01");
        assertThat(Money.roundToCents(new BigDecimal("1.004"))).isEqualByComparingTo("1.00");
    }

    @Test
    void percentIsAnExtensionFunction() {
        assertThat(Money.percent(new BigDecimal("80.00"), new BigDecimal("5"))).isEqualByComparingTo("4.00");
    }

    @Test
    void volumeRuleNeedsTheThreshold() {
        VolumeDiscountRule rule = new VolumeDiscountRule(10, new BigDecimal("5"));
        Order small = Order.of("c-1", new OrderLine("sku-1", 3, new BigDecimal("10.00")));
        Order large = Order.of("c-1",
                new OrderLine("sku-1", 6, new BigDecimal("10.00")),
                new OrderLine("sku-2", 4, new BigDecimal("5.00")));

        assertThat(rule.discountFor(small)).isEqualByComparingTo("0");
        assertThat(rule.discountFor(large)).isEqualByComparingTo("4.00");
        assertThat(rule.getName()).isEqualTo("volume");
    }
}
