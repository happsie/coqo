#!/usr/bin/env python3
"""Writes the JVM click matrix's projects (#970): Java, Kotlin and mixed Maven
projects, single- and multi-module, each with the Maven wrapper, and a copy of
fixtures/checkout-service. Fresh each time: no `target/`, as a clone is.

Usage: make.py <dest> [project...]   (all of them when none is named)"""
import os, shutil, sys, textwrap

dest = sys.argv[1]
only = set(sys.argv[2:])
repo = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
KOTLIN = "2.3.21"

def w(root, path, text):
    p = os.path.join(root, path)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w") as f:
        f.write(textwrap.dedent(text).lstrip())

def wrapper(root):
    src = os.path.join(repo, "fixtures/checkout-service")
    shutil.copy(os.path.join(src, "mvnw"), root)
    os.makedirs(os.path.join(root, ".mvn/wrapper"), exist_ok=True)
    shutil.copy(os.path.join(src, ".mvn/wrapper/maven-wrapper.properties"),
                os.path.join(root, ".mvn/wrapper"))
    os.system(f"git -C {root} init -q")

def pom(artifact, packaging="jar", modules=(), deps="", build="", parent=None, props=""):
    mods = "".join(f"<module>{m}</module>" for m in modules)
    par = (f"<parent><groupId>com.acme</groupId><artifactId>{parent}</artifactId>"
           f"<version>1.0</version></parent>") if parent else ""
    gid = "" if parent else "<groupId>com.acme</groupId><version>1.0</version>"
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  {par}{gid}
  <artifactId>{artifact}</artifactId>
  <packaging>{packaging}</packaging>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <kotlin.version>{KOTLIN}</kotlin.version>{props}
  </properties>
  <modules>{mods}</modules>
  <dependencies>{deps}</dependencies>
  <build>{build}</build>
</project>
"""

LANG3 = """<dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId><version>3.17.0</version></dependency>"""
STDLIB = """<dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId><version>${kotlin.version}</version></dependency>"""
CORE_DEP = """<dependency><groupId>com.acme</groupId><artifactId>core</artifactId><version>1.0</version></dependency>"""

# Kotlin only: the Kotlin plugin compiles src/main/kotlin.
KOTLIN_BUILD = """
    <sourceDirectory>src/main/kotlin</sourceDirectory>
    <testSourceDirectory>src/test/kotlin</testSourceDirectory>
    <plugins><plugin>
      <groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId>
      <version>${kotlin.version}</version>
      <configuration><jvmTarget>17</jvmTarget></configuration>
      <executions>
        <execution><id>compile</id><goals><goal>compile</goal></goals></execution>
        <execution><id>test-compile</id><goals><goal>test-compile</goal></goals></execution>
      </executions>
    </plugin></plugins>"""

# Mixed: Kotlin first over both source folders, then javac (Kotlin's docs).
MIXED_BUILD = """
    <plugins>
    <plugin>
      <groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-maven-plugin</artifactId>
      <version>${kotlin.version}</version>
      <configuration><jvmTarget>17</jvmTarget></configuration>
      <executions>
        <execution><id>compile</id><goals><goal>compile</goal></goals>
          <configuration><sourceDirs>
            <sourceDir>${project.basedir}/src/main/kotlin</sourceDir>
            <sourceDir>${project.basedir}/src/main/java</sourceDir>
          </sourceDirs></configuration></execution>
        <execution><id>test-compile</id><goals><goal>test-compile</goal></goals>
          <configuration><sourceDirs>
            <sourceDir>${project.basedir}/src/test/kotlin</sourceDir>
            <sourceDir>${project.basedir}/src/test/java</sourceDir>
          </sourceDirs></configuration></execution>
      </executions>
    </plugin>
    <plugin>
      <groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId>
      <version>3.13.0</version>
      <executions>
        <execution><id>default-compile</id><phase>none</phase></execution>
        <execution><id>default-testCompile</id><phase>none</phase></execution>
        <execution><id>java-compile</id><phase>compile</phase><goals><goal>compile</goal></goals></execution>
        <execution><id>java-test-compile</id><phase>test-compile</phase><goals><goal>testCompile</goal></goals></execution>
      </executions>
    </plugin>
    </plugins>"""

J = "src/main/java/com/acme/shop/"
K = "src/main/kotlin/com/acme/shop/"

JAVA_CORE = {
    J + "Money.java": """
        package com.acme.shop;

        public record Money(long cents) {
            public static Money of(long cents) {
                return new Money(cents);
            }

            public Money plus(Money other) {
                return new Money(cents + other.cents);
            }
        }
        """,
    J + "PriceRule.java": """
        package com.acme.shop;

        public interface PriceRule {
            Money apply(Money price);
        }
        """,
    J + "Item.java": """
        package com.acme.shop;

        public record Item(String name, Money price) {}
        """,
}
JAVA_APP = {
    J + "HalfOff.java": """
        package com.acme.shop;

        public class HalfOff implements PriceRule {
            @Override
            public Money apply(Money price) {
                return Money.of(price.cents() / 2);
            }
        }
        """,
    J + "Cart.java": """
        package com.acme.shop;

        import java.util.ArrayList;
        import java.util.List;
        import org.apache.commons.lang3.StringUtils;

        public class Cart {
            private final List<Item> items = new ArrayList<>();
            private final PriceRule rule = new HalfOff();

            public void add(Item item) {
                items.add(item);
            }

            public Money total() {
                Money sum = Money.of(0);
                for (Item item : items) {
                    sum = sum.plus(rule.apply(item.price()));
                }
                return sum;
            }

            public String label(Item item) {
                return StringUtils.capitalize(item.name());
            }
        }
        """,
}

KOTLIN_CORE = {
    K + "Money.kt": """
        package com.acme.shop

        data class Money(val cents: Long) {
            operator fun plus(other: Money) = Money(cents + other.cents)
        }

        fun Long.toMoney() = Money(this)
        """,
    K + "PriceRule.kt": """
        package com.acme.shop

        interface PriceRule {
            fun apply(price: Money): Money
        }
        """,
    K + "Item.kt": """
        package com.acme.shop

        data class Item(val name: String, val price: Money)
        """,
}
KOTLIN_APP = {
    K + "HalfOff.kt": """
        package com.acme.shop

        object HalfOff : PriceRule {
            override fun apply(price: Money) = Money(price.cents / 2)
        }
        """,
    K + "Cart.kt": """
        package com.acme.shop

        class Cart(private val rule: PriceRule = HalfOff) {
            private val items = mutableListOf<Item>()

            fun add(item: Item) {
                items.add(item)
            }

            fun total(): Money = items.map { rule.apply(it.price) }.fold(0L.toMoney()) { a, b -> a + b }

            fun names(): List<String> = items.map { it.name }.sorted()
        }
        """,
}

# Mixed: Java's Money/PriceRule, Kotlin's Item/HalfOff/Cart, and Java calling Kotlin.
MIXED_CORE = {
    J + "Money.java": JAVA_CORE[J + "Money.java"],
    J + "PriceRule.java": JAVA_CORE[J + "PriceRule.java"],
    K + "Item.kt": """
        package com.acme.shop

        data class Item(val name: String, val price: Money)

        fun Item.discounted(rule: PriceRule): Money = rule.apply(price)
        """,
}
MIXED_APP = {
    K + "HalfOff.kt": """
        package com.acme.shop

        class HalfOff : PriceRule {
            override fun apply(price: Money): Money = Money.of(price.cents() / 2)
        }
        """,
    K + "Cart.kt": """
        package com.acme.shop

        class Cart(private val rule: PriceRule = HalfOff()) {
            val items = mutableListOf<Item>()

            fun total(): Money = items.map { it.discounted(rule) }.fold(Money.of(0)) { a, b -> a.plus(b) }
        }
        """,
    J + "Checkout.java": """
        package com.acme.shop;

        public class Checkout {
            public Money run(Cart cart, Item extra) {
                cart.getItems().add(extra);
                Money first = ItemKt.discounted(extra, new HalfOff());
                return cart.total().plus(first).plus(extra.getPrice());
            }
        }
        """,
}

def project(name, build, deps, files_core, files_app, multi):
    if only and name not in only:
        return
    root = os.path.join(dest, name)
    shutil.rmtree(root, ignore_errors=True)
    os.makedirs(root)
    if multi:
        w(root, "pom.xml", pom(name, "pom", modules=("core", "app")))
        w(root, "core/pom.xml", pom("core", deps=deps, build=build, parent=name))
        w(root, "app/pom.xml", pom("app", deps=deps + CORE_DEP, build=build, parent=name))
        for p, t in files_core.items():
            w(root, "core/" + p, t)
        for p, t in files_app.items():
            w(root, "app/" + p, t)
    else:
        w(root, "pom.xml", pom(name, deps=deps, build=build))
        for p, t in {**files_core, **files_app}.items():
            w(root, p, t)
    wrapper(root)

project("java-single", "", LANG3, JAVA_CORE, JAVA_APP, False)
project("java-multi", "", LANG3, JAVA_CORE, JAVA_APP, True)
project("kotlin-single", KOTLIN_BUILD, STDLIB, KOTLIN_CORE, KOTLIN_APP, False)
project("kotlin-multi", KOTLIN_BUILD, STDLIB, KOTLIN_CORE, KOTLIN_APP, True)
project("mixed-single", MIXED_BUILD, STDLIB, MIXED_CORE, MIXED_APP, False)
project("mixed-multi", MIXED_BUILD, STDLIB, MIXED_CORE, MIXED_APP, True)

if not only or "checkout-service" in only:
    co = os.path.join(dest, "checkout-service")
    shutil.rmtree(co, ignore_errors=True)
    shutil.copytree(os.path.join(repo, "fixtures/checkout-service"), co,
                    ignore=shutil.ignore_patterns("target", ".classpath", ".project", ".settings"))
    os.system(f"git -C {co} init -q")
