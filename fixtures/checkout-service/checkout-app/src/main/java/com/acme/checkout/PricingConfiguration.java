package com.acme.checkout;

import com.acme.checkout.payment.CardPaymentGateway;
import com.acme.checkout.payment.PaymentGateway;
import com.acme.checkout.pricing.DiscountRule;
import com.acme.checkout.pricing.SeasonalDiscountRule;
import com.acme.checkout.pricing.VolumeDiscountRule;
import org.springframework.boot.context.properties.EnableConfigurationProperties;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;

/** Wires the pricing rules and the payment gateway from the Kotlin {@link PricingConfig}. */
@Configuration
@EnableConfigurationProperties(PricingConfig.class)
public class PricingConfiguration {
    @Bean
    DiscountRule volumeDiscountRule(PricingConfig config) {
        checkPercent(config);
        return new VolumeDiscountRule(config.getVolumeThreshold(), config.getVolumePercent());
    }

    @Bean
    DiscountRule seasonalDiscountRule(PricingConfig config) {
        return new SeasonalDiscountRule(config.getSeasonalPercent());
    }

    @Bean
    PaymentGateway paymentGateway() {
        return new CardPaymentGateway();
    }

    private static void checkPercent(PricingConfig config) {
        if (config.getMaxPercent().intValue() > PricingConfig.MAX_ALLOWED_PERCENT) {
            throw new IllegalStateException("pricing.max-percent is above " + PricingConfig.MAX_ALLOWED_PERCENT);
        }
    }
}
