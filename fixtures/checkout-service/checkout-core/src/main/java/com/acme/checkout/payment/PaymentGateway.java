package com.acme.checkout.payment;

import com.acme.checkout.order.Order;

/** Charges the customer for an order. Implemented in Kotlin by {@link CardPaymentGateway}. */
public interface PaymentGateway {
    PaymentResult charge(Order order);
}
