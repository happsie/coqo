package com.acme.checkout

import org.springframework.boot.context.properties.ConfigurationProperties
import java.math.BigDecimal

/** Pricing settings, bound from `pricing.*` in application.yml. */
@ConfigurationProperties("pricing")
data class PricingConfig(
    /** How many items an order needs for the volume discount. */
    val volumeThreshold: Int = 10,
    val volumePercent: BigDecimal = BigDecimal("5"),
    val seasonalPercent: BigDecimal = BigDecimal.ZERO,
    /** Extra percent for loyalty members, on top of the best rule. */
    val loyaltyPercent: BigDecimal = BigDecimal("2"),
    /** The most any order is discounted, in percent of its subtotal. */
    val maxPercent: BigDecimal = BigDecimal("20"),
) {
    companion object {
        const val MAX_ALLOWED_PERCENT = 50

        @JvmStatic
        fun defaults(): PricingConfig = PricingConfig()

        fun volumeOnly(threshold: Int, percent: BigDecimal): PricingConfig =
            PricingConfig(volumeThreshold = threshold, volumePercent = percent, loyaltyPercent = BigDecimal.ZERO)
    }
}
