package com.acme.checkout;

import static org.assertj.core.api.Assertions.assertThat;

import java.math.BigDecimal;
import org.junit.jupiter.api.Test;

/** Java use of the Kotlin data class and its companion object. */
class PricingConfigTest {
    @Test
    void defaultsComeFromTheJvmStaticFactory() {
        PricingConfig config = PricingConfig.defaults();
        assertThat(config.getVolumeThreshold()).isEqualTo(10);
        assertThat(config.getMaxPercent()).isEqualByComparingTo("20");
    }

    @Test
    void volumeOnlyIsCalledThroughTheCompanion() {
        PricingConfig config = PricingConfig.Companion.volumeOnly(3, new BigDecimal("7"));
        assertThat(config.getVolumeThreshold()).isEqualTo(3);
        assertThat(config.getLoyaltyPercent()).isEqualByComparingTo("0");
        assertThat(config.copy(5, config.getVolumePercent(), BigDecimal.ONE, BigDecimal.ONE, BigDecimal.TEN))
                .isNotEqualTo(config);
    }
}
