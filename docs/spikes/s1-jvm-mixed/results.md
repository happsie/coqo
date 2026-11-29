## Summary

| | A · kotlin-lsp alone | B · JDT LS + kotlin-lsp, routed | B+s · B + stitching only | B* · B + classpath glue + stitching |
|---|---|---|---|---|
| Cases passed (cold run) | **14/36** | **15/36** | **30/36** | **35/36** |
| Cases passed (restart) | 14/36 | 15/36 | not run | 36/36 |
| Cold: first Kotlin result | 9.8 s | 10.6 s | 12.4 s | 5.0 s |
| Cold: first Java result | never | 12.7 s | 10.2 s | 6.0 s |
| Cold: import and indexing settled | 70.0 s | 13.2 s | 29.4 s | 6.5 s |
| Restart: first Kotlin result | 5.0 s | 5.1 s | – | 4.6 s |
| Restart: first Java result | never | 5.3 s | – | 4.8 s |
| Warm, all requests p50 / p95 | 1.9 / 26.9 ms | 10.9 / 33.3 ms | 19.0 / 146.5 ms | 9.4 / 71.9 ms |
| Warm, definition p50 / p95 | 1.6 / 7.9 ms | 11.2 / 19.2 ms | 18.5 / 322.2 ms | 6.1 / 61.9 ms |
| Warm, references p50 / p95 | 8.9 / 28.5 ms | 8.8 / 24.9 ms | 47.3 / 74.4 ms | 32.5 / 65.9 ms |
| RSS after the cases (kotlin-lsp + JDT LS) | 870 MB (870 + 0) | 1916 MB (896 + 1020) | 3104 MB (2149 + 955) | 2237 MB (1137 + 1100) |
| Peak RSS (kotlin-lsp + JDT LS) | 973 MB (973 + 0) | 2060 MB (1040 + 1020) | 3370 MB (2364 + 1006) | 2243 MB (1143 + 1100) |
| `.class` files in target/classes after start (mvn wrote 24) | 24 | 13 | 13 | 24 |
| Edit, no compile: Java → new Kotlin fn navigates | never | never | 0.2 s | 0.2 s |
| Edit, no compile: Java diagnostics clean | not analyzed | never | never | never |
| Edit, `mvnw compile -pl checkout-app -am` | n/a | 2.58 s, rc 1 | 3.55 s, rc 1 | 2.34 s, rc 0 |
| Edit, after compile: Java diagnostics clean | n/a | never | never | 0.8 s |

## Per case (cold run)

| Case | A | B | B+s | B* |
|---|---|---|---|---|
| D01 J→K method | ❌ | ❌ | ✅ | ✅ |
| D02 J→K class (field type) | ❌ | ❌ | ✅ | ✅ |
| D03 J→K top-level fn (@JvmName) | ❌ | ❌ | ✅ | ✅ |
| D04 J→K extension fn | ❌ | ❌ | ✅ | ✅ |
| D05 J→K data class getter | ❌ | ❌ | ✅ | ✅ |
| D06 J→K companion @JvmStatic | ❌ | ❌ | ✅ | ✅ |
| D07 J→K Companion.fn | ❌ | ❌ | ✅ | ✅ |
| D08 J→K const val | ❌ | ❌ | ✅ | ✅ |
| D09 J→K is-property getter | ❌ | ❌ | ✅ | ✅ |
| D10 J→K @JvmOverloads ctor | ❌ | ❌ | ✅ | ✅ |
| D11 J→K implemented interface | ❌ | ❌ | ✅ | ✅ |
| D12 K→J method | ✅ | ✅ | ✅ | ✅ |
| D13 K→J getter as property | ✅ | ✅ | ✅ | ✅ |
| D14 K→J interface method | ✅ | ✅ | ✅ | ✅ |
| D15 K→J superclass | ✅ | ✅ | ✅ | ✅ |
| D16 J→J control | ❌ | ✅ | ✅ | ✅ |
| D17 K→K control | ✅ | ✅ | ✅ | ✅ |
| R01 K decl, used from Java | ✅ | ✅ | ✅ | ✅ |
| R02 K top-level fn, used from Java and Kotlin | ✅ | ✅ | ✅ | ✅ |
| R03 J decl, used from Kotlin and Java | ❌ | ❌ | ✅ | ✅ |
| R04 K property, used from Java | ✅ | ✅ | ✅ | ✅ |
| I01 K interface → J and K impls | ✅ | ✅ | ✅ | ✅ |
| I02 J interface → K impl | ❌ | ❌ | ✅ | ✅ |
| I03 J abstract method → J and K overrides | ❌ | ❌ | ✅ | ✅ |
| T01 subtypes of K interface (J, then J and K) | ✅ | ✅ | ❌ | ✅ |
| T02 supertypes of K class (J, then K) | ✅ | ✅ | ❌ | ✅ |
| T03 subtypes of J interface (K) | ❌ | ❌ | ✅ | ✅ |
| C01 callers of K fn (from J) | ❌ | ❌ | ❌ | ✅ |
| C02 callers of J method (from K) | ❌ | ❌ | ✅ | ✅ |
| C03 calls out of J method (into K and J) | ❌ | ❌ | ❌ | ✅ |
| W01 workspace symbol, Kotlin class | ✅ | ✅ | ✅ | ✅ |
| W02 workspace symbol, Java class | ❌ | ❌ | ✅ | ✅ |
| S01 completion in J on a K receiver | ❌ | ❌ | ❌ | ✅ |
| S02 completion in K on a J receiver | ✅ | ✅ | ✅ | ✅ |
| S03 Java file using Kotlin is clean | ❌ | ❌ | ❌ | ❌ |
| S04 Kotlin file using Java is clean | ✅ | ✅ | ✅ | ✅ |

## Failure details (cold run)

**A · kotlin-lsp alone:** 22 failed.

- D01 J→K method: none
- D02 J→K class (field type): none
- D03 J→K top-level fn (@JvmName): none
- D04 J→K extension fn: none
- D05 J→K data class getter: none
- D06 J→K companion @JvmStatic: none
- D07 J→K Companion.fn: none
- D08 J→K const val: none
- D09 J→K is-property getter: none
- D10 J→K @JvmOverloads ctor: none
- D11 J→K implemented interface: none
- D16 J→J control: none
- R03 J decl, used from Kotlin and Java: 0/4 expected; none
- I02 J interface → K impl: 0/1 expected; none
- I03 J abstract method → J and K overrides: 0/2 expected; none
- T03 subtypes of J interface (K): 0/1: []
- C01 callers of K fn (from J): 0/1: ['DiscountServiceTest.members get the loyalty bonus()', 'DiscountServiceTest.the best rule wins()', 'DiscountServiceTest.the discount is capped()']
- C02 callers of J method (from K): 0/1: []
- C03 calls out of J method (into K and J): 0/3: []
- W02 workspace symbol, Java class: 0 symbols: []
- S01 completion in J on a K receiver: 0/2 of 0 items
- S03 Java file using Kotlin is clean: not analyzed (0 diagnostics from kotlin-lsp on a .java file)

**B · JDT LS + kotlin-lsp, routed:** 21 failed.

- D01 J→K method: none
- D02 J→K class (field type): none
- D03 J→K top-level fn (@JvmName): none
- D04 J→K extension fn: none
- D05 J→K data class getter: none
- D06 J→K companion @JvmStatic: none
- D07 J→K Companion.fn: none
- D08 J→K const val: none
- D09 J→K is-property getter: none
- D10 J→K @JvmOverloads ctor: none
- D11 J→K implemented interface: none
- R03 J decl, used from Kotlin and Java: 2/4 expected; CheckoutService.java:30, Order.java:73, Order.java:78, AbstractDiscountRule.java:28
- I02 J interface → K impl: 0/1 expected; none
- I03 J abstract method → J and K overrides: 1/2 expected; VolumeDiscountRule.java:19
- T03 subtypes of J interface (K): 0/1: []
- C01 callers of K fn (from J): 0/1: ['DiscountServiceTest.members get the loyalty bonus()', 'DiscountServiceTest.the best rule wins()', 'DiscountServiceTest.the discount is capped()']
- C02 callers of J method (from K): 0/1: []
- C03 calls out of J method (into K and J): 2/3: ['applyDiscount(BigDecimal) : void', 'create(CheckoutRequest) : Order', 'getDiscount() : BigDecimal', 'getId() : String', 'info(String, Object...) : void',
- W02 workspace symbol, Java class: 0 symbols: []
- S01 completion in J on a K receiver: 0/2 of 0 items
- S03 Java file using Kotlin is clean: 7 errors: ['The import com.acme.checkout.payment.PaymentResult cannot be resolved', 'DiscountService cannot be resolved to a type', 'DiscountService cannot be r

**B+s · B + stitching only:** 6 failed.

- T01 subtypes of K interface (J, then J and K): 2/3: ['AbstractDiscountRule', 'VolumeDiscountRule']
- T02 supertypes of K class (J, then K): 1/2: ['AbstractDiscountRule', 'Object']
- C01 callers of K fn (from J): 0/1: ['DiscountServiceTest.members get the loyalty bonus()', 'DiscountServiceTest.the best rule wins()', 'DiscountServiceTest.the discount is capped()']
- C03 calls out of J method (into K and J): 2/3: ['applyDiscount(BigDecimal) : void', 'create(CheckoutRequest) : Order', 'getDiscount() : BigDecimal', 'getId() : String', 'info(String, Object...) : void',
- S01 completion in J on a K receiver: 0/2 of 0 items
- S03 Java file using Kotlin is clean: 7 errors: ['The import com.acme.checkout.payment.PaymentResult cannot be resolved', 'DiscountService cannot be resolved to a type', 'DiscountService cannot be r

**B* · B + classpath glue + stitching:** 1 failed.

- S03 Java file using Kotlin is clean: 7 errors: ['The import com.acme.checkout.payment.PaymentResult cannot be resolved', 'DiscountService cannot be resolved to a type', 'DiscountService cannot be r

## Edit scenario, raw

- A · kotlin-lsp alone: `{"no_compile": {"definition_ok_after_s": null, "java_clean_after_s": null, "java_errors": []}}`
- B · JDT LS + kotlin-lsp, routed: `{"no_compile": {"definition_ok_after_s": null, "java_clean_after_s": null, "java_errors": ["The import com.acme.checkout.payment.PaymentResult cannot be resolved", "DiscountService cannot be resolved to a type", "DiscountService cannot be resolved to a type"]}, "after_kotlin_compile": {"compile_s": 2.58, "compile_rc": 1, "compile_errors": ["[ERROR] $S1_TOOLS/results/B/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/CheckoutService.java:[31,31] cannot access PaymentResult", "[ERROR] $S1_TOOLS/results/B/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/OrderRepository.java:[21,81] incompatible types: java.util.List<com.acme.checkout.order.OrderLine> cannot be converted to java.util.List<OrderLine>", "[ERROR] $S1_TOOLS/results/B/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/PricingConfiguration.java:[19,16] incompatible types: com.acme.checkout.pricing.VolumeDiscountRule cannot be converted to com.acme.checkout.pricing.DiscountRule"], "definition_ok_after_s": null, "java_clean_after_s": null, "java_errors": ["The import com.acme.checkout.payment.PaymentResult cannot be resolved", "DiscountService cannot be resolved to a type", "DiscountService cannot be resolved to a type"]}}`
- B+s · B + stitching only: `{"no_compile": {"definition_ok_after_s": 0.182897550999769, "java_clean_after_s": null, "java_errors": ["The import com.acme.checkout.payment.PaymentResult cannot be resolved", "DiscountService cannot be resolved to a type", "DiscountService cannot be resolved to a type"]}, "after_kotlin_compile": {"compile_s": 3.55, "compile_rc": 1, "compile_errors": ["[ERROR] $S1_TOOLS/results/Bstitch/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/CheckoutService.java:[31,31] cannot access PaymentResult", "[ERROR] $S1_TOOLS/results/Bstitch/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/OrderRepository.java:[21,81] incompatible types: java.util.List<com.acme.checkout.order.OrderLine> cannot be converted to java.util.List<OrderLine>", "[ERROR] $S1_TOOLS/results/Bstitch/ws/checkout-service/checkout-app/src/main/java/com/acme/checkout/PricingConfiguration.java:[19,16] incompatible types: com.acme.checkout.pricing.VolumeDiscountRule cannot be converted to com.acme.checkout.pricing.DiscountRule"], "definition_ok_after_s": 0.10693907299719285, "java_clean_after_s": null, "java_errors": ["The import com.acme.checkout.payment.PaymentResult cannot be resolved", "DiscountService cannot be resolved to a type", "DiscountService cannot be resolved to a type"]}}`
- B* · B + classpath glue + stitching: `{"no_compile": {"definition_ok_after_s": 0.1901934199995594, "java_clean_after_s": null, "java_errors": ["The method loyaltyBonus(Order) is undefined for the type DiscountService"]}, "after_kotlin_compile": {"compile_s": 2.34, "compile_rc": 0, "compile_errors": [], "definition_ok_after_s": 0.009523225999146234, "java_clean_after_s": 0.7847520020004595, "java_errors": []}}`
