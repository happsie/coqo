package com.acme.checkout.order;

import com.acme.checkout.pricing.Money;
import java.math.BigDecimal;
import java.util.List;
import java.util.UUID;

/** An order being checked out. Its lines are Kotlin data classes ({@link OrderLine}). */
public class Order {
    private final String id;
    private final String customerId;
    private final List<OrderLine> lines;
    private BigDecimal discount = BigDecimal.ZERO;
    private OrderStatus status = OrderStatus.OPEN;

    public Order(String id, String customerId, List<OrderLine> lines) {
        if (lines.isEmpty()) {
            throw new IllegalArgumentException("an order needs at least one line");
        }
        this.id = id;
        this.customerId = customerId;
        this.lines = List.copyOf(lines);
    }

    /** A new order with a random id. */
    public static Order of(String customerId, OrderLine... lines) {
        return new Order(UUID.randomUUID().toString(), customerId, List.of(lines));
    }

    public String getId() {
        return id;
    }

    public String getCustomerId() {
        return customerId;
    }

    public List<OrderLine> getLines() {
        return lines;
    }

    public BigDecimal getDiscount() {
        return discount;
    }

    public OrderStatus getStatus() {
        return status;
    }

    /** The number of items across all lines. */
    public int itemCount() {
        int count = 0;
        for (OrderLine line : lines) {
            count += line.getQuantity();
        }
        return count;
    }

    /** The sum of the line totals, before any discount. */
    public BigDecimal subtotal() {
        BigDecimal sum = BigDecimal.ZERO;
        for (OrderLine line : lines) {
            sum = sum.add(line.total());
        }
        return Money.roundToCents(sum);
    }

    /** Applies a discount, capped at the subtotal. */
    public void applyDiscount(BigDecimal discount) {
        if (discount.signum() < 0) {
            throw new IllegalArgumentException("a discount cannot be negative");
        }
        this.discount = Money.roundToCents(discount.min(subtotal()));
    }

    /** What the customer pays: the subtotal minus the discount. */
    public BigDecimal total() {
        return subtotal().subtract(discount);
    }

    public void markPaid() {
        status = OrderStatus.PAID;
    }

    public void markDeclined() {
        status = OrderStatus.DECLINED;
    }
}
