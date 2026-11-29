package com.acme.checkout;

import com.acme.checkout.payment.PaymentResult;
import org.springframework.http.HttpStatus;
import org.springframework.http.ResponseEntity;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RestController;

@RestController
public class CheckoutController {
    private final CheckoutService checkoutService;

    public CheckoutController(CheckoutService checkoutService) {
        this.checkoutService = checkoutService;
    }

    /** Prices the order, charges the card, and answers 201 when paid or 402 when declined. */
    @PostMapping("/checkout")
    public ResponseEntity<PaymentResult> checkout(@RequestBody CheckoutRequest request) {
        PaymentResult result = checkoutService.checkout(request);
        HttpStatus status = result.isApproved() ? HttpStatus.CREATED : HttpStatus.PAYMENT_REQUIRED;
        return ResponseEntity.status(status).body(result);
    }
}
