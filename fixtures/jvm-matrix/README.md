# JVM click matrix

Java and Kotlin navigation checked the way a user meets it (#970): a real
`coqod`, the bolt's own switch, JDT LS and kotlin-lsp installed by Coqo, and
Ctrl/Cmd+clicks through the UI. Every click names the place it must land.

| Project | What it is | Languages |
|---|---|---|
| `java-single` | One Maven module; commons-lang3 for a jar | Java |
| `java-multi` | `core` and `app`, `app` using `core` | Java |
| `kotlin-single` | One module, `kotlin-maven-plugin` | Kotlin |
| `kotlin-multi` | `core` and `app` | Kotlin |
| `mixed-single` | Java and Kotlin in one module, calling each other | Java, Kotlin |
| `mixed-multi` | The same split into `core` and `app` | Java, Kotlin |
| `checkout-service` | A copy of [`../checkout-service`](../checkout-service/): Spring Boot, multi-module, mixed | Java, Kotlin |

`make.py <folder> [project…]` writes them, with the Maven wrapper and no
`target/`, as a fresh clone is. `specs/<project>.specs` lists the clicks, one
a line:

```text
click | app/src/main/java/com/acme/shop/Cart.java | Money.of@6 | Money.java line 4
impl  | core/src/main/java/com/acme/shop/PriceRule.java | apply@1 | HalfOff.java line 5
refs  | core/src/main/kotlin/com/acme/shop/Item.kt | discounted@1 | Cart.ktx1;Checkout.javax1
click | > | AbstractList<E>@3 | read-only;AbstractList
```

`click` is a Ctrl/Cmd+click on the character `@n` into the text; `def`,
`decl`, `type`, `impl` and `refs` ask for that kind there. The last column
lists, `;` between them, texts the screen must show afterwards (a tab and
line, a read-only tab, a results panel's files). `>` clicks in the read-only
tab the previous click opened. A click on a declaration shows its usages
(#1036): `picker=Some` and the files it lists, or the tab and line of the
only one.

## Running it

```sh
fixtures/jvm-matrix/run.sh java-multi java
fixtures/jvm-matrix/run-all.sh
```

Each prints a table, `PASS`/`FAIL` per click with what the screen showed.
The whole log is in `~/.cache/coqo-jvm-matrix/out/<project>.log` and the
servers' own logs under its data folder's `lsp-logs/`.

- `COQO_MATRIX_DATA=<folder>` keeps Coqo's data (servers, JDKs) between
  runs; by default each project starts from an empty one, so Coqo installs
  everything, as on a new machine.
- `COQO_MATRIX_DIR=<folder>` puts the projects and logs elsewhere.

It needs Python 3 and a network: Maven downloads the dependencies, Coqo the
servers and the JDK.
