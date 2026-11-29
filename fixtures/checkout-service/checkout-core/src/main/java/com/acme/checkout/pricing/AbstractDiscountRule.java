package com.acme.checkout.pricing;

import com.acme.checkout.order.Order;
import java.math.BigDecimal;

/**
 * A percentage discount that applies when a condition holds. A Java base class for the Kotlin
 * {@link DiscountRule} interface, extended in Java ({@link VolumeDiscountRule}) and in Kotlin
 * ({@link SeasonalDiscountRule}).
 */
public abstract class AbstractDiscountRule implements DiscountRule {
    private final String name;

    protected AbstractDiscountRule(String name) {
        this.name = name;
    }

    @Override
    public String getName() {
        return name;
    }

    @Override
    public final BigDecimal discountFor(Order order) {
        if (!appliesTo(order)) {
            return BigDecimal.ZERO;
        }
        return Money.percent(order.subtotal(), rate(order));
    }

    /** Whether the rule applies to this order. */
    protected abstract boolean appliesTo(Order order);

    /** The discount rate in percent, when the rule applies. */
    protected abstract BigDecimal rate(Order order);
}
