# checkout-service

A multi-module Maven + Spring Boot service with **Java and Kotlin in the same modules**, calling each other in both directions. Coqo uses it to test the JVM language servers (spike S1, #8), cross-language code navigation, the maven mod's mixed-project doctor, live trace and end-to-end flows. The names follow the design mocks (`CheckoutService.java`, `DiscountService.kt`, `PricingConfig.kt`).

Pinned: Spring Boot 4.1.2, Kotlin 2.3.21, Maven 3.9.16 (through `mvnw`), Java 21 bytecode.

## Layout

```
pom.xml                  parent: Spring Boot parent, the mixed Kotlin+Java build in pluginManagement
checkout-core/           the domain, no Spring
  order/                 Order.java, OrderLine.kt (data class), OrderStatus.kt (enum)
  pricing/               DiscountRule.kt (interface), AbstractDiscountRule.java, VolumeDiscountRule.java,
                         SeasonalDiscountRule.kt, Money.kt (@file:JvmName("Money"))
  payment/               PaymentGateway.java (interface), CardPaymentGateway.kt, PaymentResult.kt
  loyalty/               LoyaltyClient.java (interface)
checkout-app/            the Spring Boot app: POST /checkout
  CheckoutController.java, CheckoutService.java, CheckoutRequest.java (record), OrderRepository.java,
  InMemoryLoyaltyClient.java, PricingConfiguration.java, DiscountService.kt, PricingConfig.kt
```

## The mixed build

Each module declares `kotlin-maven-plugin` and then `maven-compiler-plugin`; the parent configures them:

- `kotlin-maven-plugin` runs first, in executions `kotlin-compile` and `kotlin-test-compile`, with both `src/*/kotlin` and `src/*/java` as source dirs, so the Kotlin compiler reads the Java sources.
- `maven-compiler-plugin`'s `default-compile` and `default-testCompile` are disabled and re-added as `java-compile` and `java-test-compile`, so `javac` runs second and sees the compiled Kotlin classes.
- The executions inherited from `spring-boot-starter-parent` (`compile`, `test-compile`) are turned off. The `spring` compiler plugin (all-open) opens Spring-annotated Kotlin classes.

## Cross-language references

These are what navigation tests use. Every arrow is a real call, override or type use in the code.

| From | To | Kind |
|---|---|---|
| `CheckoutService.java` | `DiscountService.kt` `volumeDiscount` | Java calls a Kotlin class |
| `Order.java`, `AbstractDiscountRule.java` | `Money.kt` `roundToCents`, `percent` | Java calls a top-level function and an extension function (`Money.percent(x, rate)`) |
| `Order.java`, `VolumeDiscountRule.java` | `OrderLine.kt` `quantity`, `total()` | Java calls data class getters (`getQuantity()`) and methods |
| `PricingConfiguration.java` | `PricingConfig.kt` | Java reads data class properties and a companion `const val` |
| `PricingConfigTest.java` | `PricingConfig.kt` companion | `@JvmStatic defaults()`, plain `Companion.volumeOnly(...)`, `copy(...)` |
| `CheckoutController.java` | `PaymentResult.kt` `isApproved` | Java calls a Kotlin `is`-property getter |
| `PricingConfiguration.java` | `CardPaymentGateway.kt` | Java calls a `@JvmOverloads` constructor |
| `DiscountService.kt` | `Order.java`, `LoyaltyClient.java` | Kotlin calls Java methods and getters as properties (`order.customerId`) |
| `CardPaymentGateway.kt` | `PaymentGateway.java` | Kotlin implements a Java interface |
| `AbstractDiscountRule.java` | `DiscountRule.kt` | Java implements a Kotlin interface (and its `name` property as `getName()`) |
| `SeasonalDiscountRule.kt` | `AbstractDiscountRule.java` | Kotlin extends a Java class, overriding protected methods |
| `VolumeDiscountRule.java` | `AbstractDiscountRule.java` | Java extends Java (a same-language control) |

So the type hierarchy of `DiscountRule` (Kotlin) is `AbstractDiscountRule` (Java), then `VolumeDiscountRule` (Java) and `SeasonalDiscountRule` (Kotlin).

## Run it

Java 21 or newer (a JDK, not a JRE). `mvnw` downloads Maven on first use.

```sh
./mvnw verify                                       # compile, unit tests, Spring Boot test of POST /checkout
java -jar checkout-app/target/checkout-app-0.1.0-SNAPSHOT.jar   # serve on http://localhost:8080
curl -s localhost:8080/checkout -H 'Content-Type: application/json' \
  -d '{"customerId":"c-1","lines":[{"sku":"mug","quantity":12,"unitPrice":10.00}]}'
```

`POST /checkout` answers 201 with the `PaymentResult` when the card is charged, and 402 when it is declined (over 10,000.00). Customers whose id starts with `m-` are loyalty members.

## Debug it

- Tests: `./mvnw test -Dmaven.surefire.debug` waits for a debugger on port 5005 in each module's test run.
- The app: `java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=5005 -jar checkout-app/target/checkout-app-0.1.0-SNAPSHOT.jar`, then attach to port 5005. Breakpoints work in both `.java` and `.kt` files.
