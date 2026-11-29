package com.acme.checkout.loyalty;

/** The loyalty programme. */
public interface LoyaltyClient {
    /** Whether the customer is a member of the loyalty programme. */
    boolean isMember(String customerId);
}
