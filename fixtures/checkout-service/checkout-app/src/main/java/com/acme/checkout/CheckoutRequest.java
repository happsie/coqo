package com.acme.checkout;

import java.math.BigDecimal;
import java.util.List;

/** The body of {@code POST /checkout}. */
public record CheckoutRequest(String customerId, List<Line> lines) {
    public record Line(String sku, int quantity, BigDecimal unitPrice) {}
}
