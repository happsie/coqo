package com.acme.checkout.pricing;

import com.acme.checkout.order.Order;
import com.acme.checkout.order.OrderLine;
import java.math.BigDecimal;

/** A discount for large orders: at least {@code threshold} items in total. */
public class VolumeDiscountRule extends AbstractDiscountRule {
    private final int threshold;
    private final BigDecimal percent;

    public VolumeDiscountRule(int threshold, BigDecimal percent) {
        super("volume");
        this.threshold = threshold;
        this.percent = percent;
    }

    @Override
    protected boolean appliesTo(Order order) {
        return order.itemCount() >= threshold;
    }

    @Override
    protected BigDecimal rate(Order order) {
        // A bigger rate when one line alone reaches the threshold.
        for (OrderLine line : order.getLines()) {
            if (line.getQuantity() >= threshold) {
                return percent.add(BigDecimal.ONE);
            }
        }
        return percent;
    }
}
