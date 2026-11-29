package com.acme.checkout;

import com.acme.checkout.order.Order;
import com.acme.checkout.payment.PaymentGateway;
import com.acme.checkout.payment.PaymentResult;
import java.math.BigDecimal;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;
import org.springframework.stereotype.Service;

/** Checks out an order: create it, discount it (Kotlin {@link DiscountService}), charge it. */
@Service
public class CheckoutService {
    private static final Logger log = LoggerFactory.getLogger(CheckoutService.class);

    private final OrderRepository orders;
    private final DiscountService discounts;
    private final PaymentGateway payments;

    public CheckoutService(OrderRepository orders, DiscountService discounts, PaymentGateway payments) {
        this.orders = orders;
        this.discounts = discounts;
        this.payments = payments;
    }

    public PaymentResult checkout(CheckoutRequest req) {
        Order order = orders.create(req);
        BigDecimal discount = discounts.volumeDiscount(order);
        order.applyDiscount(discount);
        log.info("order {}: subtotal {}, discount {}", order.getId(), order.subtotal(), order.getDiscount());
        return payments.charge(order);
    }
}
