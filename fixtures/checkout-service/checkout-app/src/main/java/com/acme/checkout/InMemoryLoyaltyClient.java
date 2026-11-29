package com.acme.checkout;

import com.acme.checkout.loyalty.LoyaltyClient;
import java.util.Set;
import org.springframework.stereotype.Component;

/** A stand-in for the loyalty service: customers whose id starts with {@code m-} are members. */
@Component
public class InMemoryLoyaltyClient implements LoyaltyClient {
    private final Set<String> extraMembers;

    public InMemoryLoyaltyClient() {
        this(Set.of());
    }

    public InMemoryLoyaltyClient(Set<String> extraMembers) {
        this.extraMembers = extraMembers;
    }

    @Override
    public boolean isMember(String customerId) {
        return customerId.startsWith("m-") || extraMembers.contains(customerId);
    }
}
