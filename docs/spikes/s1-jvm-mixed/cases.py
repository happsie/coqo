"""The fixed navigation cases for spike S1 over fixtures/checkout-service.

Paths are relative to the checkout-service root. A position is the first line
containing `at` (from `line`), at the first `token` at or after it. A target is
(file, line substring): the declaration a result must point at.
"""

CORE = "checkout-core/src/main"
APP = "checkout-app/src/main"
APPT = "checkout-app/src/test"

F = {
    "Order.java": f"{CORE}/java/com/acme/checkout/order/Order.java",
    "OrderLine.kt": f"{CORE}/kotlin/com/acme/checkout/order/OrderLine.kt",
    "Money.kt": f"{CORE}/kotlin/com/acme/checkout/pricing/Money.kt",
    "DiscountRule.kt": f"{CORE}/kotlin/com/acme/checkout/pricing/DiscountRule.kt",
    "AbstractDiscountRule.java": f"{CORE}/java/com/acme/checkout/pricing/AbstractDiscountRule.java",
    "VolumeDiscountRule.java": f"{CORE}/java/com/acme/checkout/pricing/VolumeDiscountRule.java",
    "SeasonalDiscountRule.kt": f"{CORE}/kotlin/com/acme/checkout/pricing/SeasonalDiscountRule.kt",
    "LoyaltyClient.java": f"{CORE}/java/com/acme/checkout/loyalty/LoyaltyClient.java",
    "PaymentGateway.java": f"{CORE}/java/com/acme/checkout/payment/PaymentGateway.java",
    "PaymentResult.kt": f"{CORE}/kotlin/com/acme/checkout/payment/PaymentResult.kt",
    "CardPaymentGateway.kt": f"{CORE}/kotlin/com/acme/checkout/payment/CardPaymentGateway.kt",
    "CheckoutController.java": f"{APP}/java/com/acme/checkout/CheckoutController.java",
    "CheckoutService.java": f"{APP}/java/com/acme/checkout/CheckoutService.java",
    "OrderRepository.java": f"{APP}/java/com/acme/checkout/OrderRepository.java",
    "InMemoryLoyaltyClient.java": f"{APP}/java/com/acme/checkout/InMemoryLoyaltyClient.java",
    "PricingConfiguration.java": f"{APP}/java/com/acme/checkout/PricingConfiguration.java",
    "DiscountService.kt": f"{APP}/kotlin/com/acme/checkout/DiscountService.kt",
    "PricingConfig.kt": f"{APP}/kotlin/com/acme/checkout/PricingConfig.kt",
    "PricingConfigTest.java": f"{APPT}/java/com/acme/checkout/PricingConfigTest.java",
}

# Declarations used as targets.
T = {
    "volumeDiscount": ("DiscountService.kt", "fun volumeDiscount("),
    "DiscountService": ("DiscountService.kt", "class DiscountService("),
    "roundToCents": ("Money.kt", "fun roundToCents("),
    "percent": ("Money.kt", "fun BigDecimal.percent("),
    "quantity": ("OrderLine.kt", "val quantity: Int"),
    "defaults": ("PricingConfig.kt", "fun defaults()"),
    "volumeOnly": ("PricingConfig.kt", "fun volumeOnly("),
    "MAX_ALLOWED_PERCENT": ("PricingConfig.kt", "const val MAX_ALLOWED_PERCENT"),
    "isApproved": ("PaymentResult.kt", "val isApproved: Boolean"),
    "CardPaymentGateway": ("CardPaymentGateway.kt", "class CardPaymentGateway"),
    "DiscountRule": ("DiscountRule.kt", "interface DiscountRule"),
    "subtotal": ("Order.java", "public BigDecimal subtotal()"),
    "getCustomerId": ("Order.java", "public String getCustomerId()"),
    "isMember": ("LoyaltyClient.java", "boolean isMember("),
    "AbstractDiscountRule": ("AbstractDiscountRule.java", "public abstract class AbstractDiscountRule"),
    "AbstractDiscountRule()": ("AbstractDiscountRule.java", "protected AbstractDiscountRule(String name)"),
    "create": ("OrderRepository.java", "public Order create("),
    "applyDiscount": ("Order.java", "public void applyDiscount("),
    "OrderLine": ("OrderLine.kt", "data class OrderLine("),
}

# kind, id, file, at, token, expected
CASES = [
    # Java -> Kotlin, go to definition (anchored in .java)
    ("definition", "D01 J→K method", "CheckoutService.java", "discounts.volumeDiscount(order)", "volumeDiscount", ["volumeDiscount"]),
    ("definition", "D02 J→K class (field type)", "CheckoutService.java", "private final DiscountService discounts;", "DiscountService", ["DiscountService"]),
    ("definition", "D03 J→K top-level fn (@JvmName)", "Order.java", "return Money.roundToCents(sum);", "roundToCents", ["roundToCents"]),
    ("definition", "D04 J→K extension fn", "AbstractDiscountRule.java", "return Money.percent(", "percent", ["percent"]),
    ("definition", "D05 J→K data class getter", "Order.java", "count += line.getQuantity();", "getQuantity", ["quantity"]),
    ("definition", "D06 J→K companion @JvmStatic", "PricingConfigTest.java", "PricingConfig.defaults();", "defaults", ["defaults"]),
    ("definition", "D07 J→K Companion.fn", "PricingConfigTest.java", "PricingConfig.Companion.volumeOnly(", "volumeOnly", ["volumeOnly"]),
    ("definition", "D08 J→K const val", "PricingConfiguration.java", "> PricingConfig.MAX_ALLOWED_PERCENT)", "MAX_ALLOWED_PERCENT", ["MAX_ALLOWED_PERCENT"]),
    ("definition", "D09 J→K is-property getter", "CheckoutController.java", "result.isApproved()", "isApproved", ["isApproved"]),
    ("definition", "D10 J→K @JvmOverloads ctor", "PricingConfiguration.java", "return new CardPaymentGateway();", "CardPaymentGateway", ["CardPaymentGateway"]),
    ("definition", "D11 J→K implemented interface", "AbstractDiscountRule.java", "implements DiscountRule", "DiscountRule", ["DiscountRule"]),
    # Kotlin -> Java, go to definition (anchored in .kt)
    ("definition", "D12 K→J method", "DiscountService.kt", "val subtotal = order.subtotal()", "subtotal()", ["subtotal"]),
    ("definition", "D13 K→J getter as property", "DiscountService.kt", "loyalty.isMember(order.customerId)", "customerId", ["getCustomerId"]),
    ("definition", "D14 K→J interface method", "DiscountService.kt", "loyalty.isMember(order.customerId)", "isMember", ["isMember"]),
    ("definition", "D15 K→J superclass", "SeasonalDiscountRule.kt", ") : AbstractDiscountRule(", "AbstractDiscountRule", ["AbstractDiscountRule", "AbstractDiscountRule()"]),
    # Same-language controls
    ("definition", "D16 J→J control", "CheckoutService.java", "Order order = orders.create(req);", "create", ["create"]),
    ("definition", "D17 K→K control", "OrderLine.kt", "fun total(): BigDecimal = roundToCents(", "roundToCents", ["roundToCents"]),
    # Find references (anchored at the declaration); every expected file:line must appear
    ("references", "R01 K decl, used from Java", "DiscountService.kt", "fun volumeDiscount(", "volumeDiscount",
     [("CheckoutService.java", "discounts.volumeDiscount(order)"), ("DiscountServiceTest.kt", None)]),
    ("references", "R02 K top-level fn, used from Java and Kotlin", "Money.kt", "fun roundToCents(", "roundToCents",
     [("Order.java", "return Money.roundToCents(sum);"), ("Order.java", "this.discount = Money.roundToCents("), ("OrderLine.kt", "roundToCents(unitPrice"), ("DiscountService.kt", "return roundToCents(")]),
    ("references", "R03 J decl, used from Kotlin and Java", "Order.java", "public BigDecimal subtotal()", "subtotal",
     [("DiscountService.kt", "val subtotal = order.subtotal()"), ("SeasonalDiscountRule.kt", "order.subtotal()"), ("AbstractDiscountRule.java", "Money.percent(order.subtotal()"), ("CheckoutService.java", "order.subtotal()")]),
    ("references", "R04 K property, used from Java", "OrderLine.kt", "val quantity: Int", "quantity",
     [("Order.java", "count += line.getQuantity();"), ("VolumeDiscountRule.java", "line.getQuantity() >= threshold")]),
    # Implementations
    ("implementation", "I01 K interface → J and K impls", "DiscountRule.kt", "interface DiscountRule", "DiscountRule",
     [("AbstractDiscountRule.java", "public abstract class AbstractDiscountRule"), ("SeasonalDiscountRule.kt", "class SeasonalDiscountRule(")]),
    ("implementation", "I02 J interface → K impl", "PaymentGateway.java", "public interface PaymentGateway", "PaymentGateway",
     [("CardPaymentGateway.kt", "class CardPaymentGateway")]),
    ("implementation", "I03 J abstract method → J and K overrides", "AbstractDiscountRule.java", "protected abstract boolean appliesTo(", "appliesTo",
     [("VolumeDiscountRule.java", "protected boolean appliesTo("), ("SeasonalDiscountRule.kt", "override fun appliesTo(")]),
    # Type hierarchy: expected names somewhere in the tree (2 levels)
    ("subtypes", "T01 subtypes of K interface (J, then J and K)", "DiscountRule.kt", "interface DiscountRule", "DiscountRule",
     ["AbstractDiscountRule", "VolumeDiscountRule", "SeasonalDiscountRule"]),
    ("supertypes", "T02 supertypes of K class (J, then K)", "SeasonalDiscountRule.kt", "class SeasonalDiscountRule(", "SeasonalDiscountRule",
     ["AbstractDiscountRule", "DiscountRule"]),
    ("subtypes", "T03 subtypes of J interface (K)", "PaymentGateway.java", "public interface PaymentGateway", "PaymentGateway",
     ["CardPaymentGateway"]),
    # Call hierarchy
    ("incoming", "C01 callers of K fn (from J)", "DiscountService.kt", "fun volumeDiscount(", "volumeDiscount", ["checkout"]),
    ("incoming", "C02 callers of J method (from K)", "Order.java", "public void markPaid()", "markPaid", ["charge"]),
    ("outgoing", "C03 calls out of J method (into K and J)", "CheckoutService.java", "public PaymentResult checkout(", "checkout",
     ["volumeDiscount", "applyDiscount", "create"]),
    # Workspace symbols
    ("symbol", "W01 workspace symbol, Kotlin class", None, "DiscountService", None, ["DiscountService.kt"]),
    ("symbol", "W02 workspace symbol, Java class", None, "AbstractDiscountRule", None, ["AbstractDiscountRule.java"]),
    # Sanity
    ("completion", "S01 completion in J on a K receiver", "CheckoutService.java", "discounts.volumeDiscount(order)", "volumeDiscount", ["volumeDiscount", "applicableRules"]),
    ("completion", "S02 completion in K on a J receiver", "DiscountService.kt", "val subtotal = order.subtotal()", "subtotal()", ["subtotal", "itemCount"]),
    ("diagnostics", "S03 Java file using Kotlin is clean", "CheckoutService.java", None, None, []),
    ("diagnostics", "S04 Kotlin file using Java is clean", "DiscountService.kt", None, None, []),
]
