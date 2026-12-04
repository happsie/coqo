// SPDX-License-Identifier: Apache-2.0

//! Mixed Java and Kotlin in a larger Maven reactor (#819): the classpath
//! glue of #83 (ADR 0041) on a generated project of eleven modules under
//! nested aggregators, with Java modules that use Kotlin ones, a module
//! with Kotlin only in its tests, a Kotlin-only module, a module whose
//! Kotlin compile fails, and Kotlin that needs another module's Java.
//!
//! The project is started three times through a real `coqod`: cold (never
//! compiled), again (a restart that finds Coqo's `.classpath` entries), and
//! after `mvn clean` (every `target/` gone, the entries still there). Each
//! time JDT LS must not say "missing required library" for Coqo's class
//! folders, no module may have build path errors, and Java→Kotlin and
//! Java→Java navigation must work. A `CHECK` line per item.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_protocol::Client;
use coqo_protocol::methods::intellisense::{self as ism, LanguageState};
use coqo_protocol::methods::lsp::{self as lspm, AtParams, DocParams, Pos, Target};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, RootId, WorkspaceId};

use super::{Checks, ask_until, budget, daemon_on, enabled, errors, repo, row, settle};

const G: &str = "com.acme.reactor";
const V: &str = "0.1.0-SNAPSHOT";

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text.trim_start()).unwrap();
}

fn aggregator(root: &Path, rel: &str, parent: &str, modules: &[&str]) {
    let modules: String = modules
        .iter()
        .map(|m| format!("    <module>{m}</module>\n"))
        .collect();
    let artifact = rel.rsplit('/').next().unwrap();
    write(
        root,
        &format!("{rel}/pom.xml"),
        &format!(
            r#"
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent><groupId>{G}</groupId><artifactId>{parent}</artifactId><version>{V}</version></parent>
  <artifactId>{artifact}</artifactId>
  <packaging>pom</packaging>
  <modules>
{modules}  </modules>
</project>
"#
        ),
    );
}

fn module(root: &Path, rel: &str, parent: &str, deps: &[&str], kotlin: bool, extra: &str) {
    let artifact = rel.rsplit('/').next().unwrap();
    let deps: String = deps
        .iter()
        .map(|a| {
            format!(
                "\n    <dependency><groupId>{G}</groupId><artifactId>{a}</artifactId>\
                 <version>{V}</version></dependency>"
            )
        })
        .collect();
    let kotlin = if kotlin {
        "\n      <plugin><groupId>org.jetbrains.kotlin</groupId>\
         <artifactId>kotlin-maven-plugin</artifactId></plugin>"
    } else {
        ""
    };
    write(
        root,
        &format!("{rel}/pom.xml"),
        &format!(
            r#"
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent><groupId>{G}</groupId><artifactId>{parent}</artifactId><version>{V}</version></parent>
  <artifactId>{artifact}</artifactId>
  <dependencies>{deps}{extra}
  </dependencies>
  <build>
    <plugins>{kotlin}
      <plugin><groupId>org.apache.maven.plugins</groupId><artifactId>maven-compiler-plugin</artifactId></plugin>
    </plugins>
  </build>
</project>
"#
        ),
    );
}

/// The root `pom.xml`: the fixture's mixed build (Kotlin first, then
/// javac), on the same parent and Kotlin version, so its dependencies are
/// the ones `checklist_jvm_mixed` already fetched.
const ROOT_POM: &str = r#"
<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent>
    <groupId>org.springframework.boot</groupId>
    <artifactId>spring-boot-starter-parent</artifactId>
    <version>4.1.2</version>
    <relativePath/>
  </parent>
  <groupId>com.acme.reactor</groupId>
  <artifactId>reactor</artifactId>
  <version>0.1.0-SNAPSHOT</version>
  <packaging>pom</packaging>
  <modules>
    <module>platform</module>
    <module>services</module>
    <module>apps</module>
    <module>legacy-java</module>
    <module>reports</module>
  </modules>
  <properties>
    <java.version>21</java.version>
    <kotlin.version>2.3.21</kotlin.version>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency><groupId>org.jetbrains.kotlin</groupId><artifactId>kotlin-stdlib</artifactId></dependency>
  </dependencies>
  <build>
    <pluginManagement>
      <plugins>
        <plugin>
          <groupId>org.jetbrains.kotlin</groupId>
          <artifactId>kotlin-maven-plugin</artifactId>
          <version>${kotlin.version}</version>
          <configuration><jvmTarget>${java.version}</jvmTarget></configuration>
          <executions>
            <execution><id>compile</id><phase>none</phase></execution>
            <execution><id>test-compile</id><phase>none</phase></execution>
            <execution>
              <id>kotlin-compile</id><phase>compile</phase><goals><goal>compile</goal></goals>
              <configuration><sourceDirs>
                <sourceDir>${project.basedir}/src/main/kotlin</sourceDir>
                <sourceDir>${project.basedir}/src/main/java</sourceDir>
              </sourceDirs></configuration>
            </execution>
            <execution>
              <id>kotlin-test-compile</id><phase>test-compile</phase><goals><goal>test-compile</goal></goals>
              <configuration><sourceDirs>
                <sourceDir>${project.basedir}/src/test/kotlin</sourceDir>
                <sourceDir>${project.basedir}/src/test/java</sourceDir>
              </sourceDirs></configuration>
            </execution>
          </executions>
        </plugin>
        <plugin>
          <groupId>org.apache.maven.plugins</groupId>
          <artifactId>maven-compiler-plugin</artifactId>
          <executions>
            <execution><id>default-compile</id><phase>none</phase></execution>
            <execution><id>default-testCompile</id><phase>none</phase></execution>
            <execution><id>java-compile</id><phase>compile</phase><goals><goal>compile</goal></goals></execution>
            <execution><id>java-test-compile</id><phase>test-compile</phase><goals><goal>testCompile</goal></goals></execution>
          </executions>
        </plugin>
      </plugins>
    </pluginManagement>
  </build>
</project>
"#;

/// The sources: (path, text).
const SOURCES: &[(&str, &str)] = &[
    (
        "platform/common-kotlin/src/main/kotlin/com/acme/common/Money.kt",
        r#"
package com.acme.common

import java.math.BigDecimal

data class Money(val amount: BigDecimal, val currency: String) {
    fun plus(other: Money): Money = Money(amount + other.amount, currency)
}

object Ids {
    fun next(prefix: String): String = prefix + "-" + System.nanoTime()
}

fun formatMoney(m: Money): String = m.amount.toPlainString() + " " + m.currency
"#,
    ),
    (
        "platform/common-java/src/main/java/com/acme/commonj/Ledger.java",
        r#"
package com.acme.commonj;

import com.acme.common.Ids;
import com.acme.common.Money;
import com.acme.common.MoneyKt;

public class Ledger {
    public String record(Money m) {
        return Ids.INSTANCE.next("ledger") + MoneyKt.formatMoney(m);
    }
}
"#,
    ),
    (
        "platform/util-mixed/src/main/kotlin/com/acme/util/Retry.kt",
        r#"
package com.acme.util

class Retry(val times: Int) {
    fun <T> run(block: () -> T): T = block()
}
"#,
    ),
    (
        "platform/util-mixed/src/main/java/com/acme/util/Backoff.java",
        r#"
package com.acme.util;

public class Backoff {
    public Retry retry() {
        return new Retry(3);
    }
}
"#,
    ),
    (
        "services/orders/src/main/java/com/acme/orders/OrderService.java",
        r#"
package com.acme.orders;

import com.acme.common.Money;
import com.acme.commonj.Ledger;
import java.math.BigDecimal;

public class OrderService {
    private final Ledger ledger = new Ledger();

    public String place(String id) {
        Money total = new Money(BigDecimal.TEN, "EUR");
        return ledger.record(total.plus(total));
    }
}
"#,
    ),
    (
        "services/billing/src/main/kotlin/com/acme/billing/Invoice.kt",
        r#"
package com.acme.billing

import com.acme.common.Money

data class Invoice(val id: String, val total: Money)
"#,
    ),
    (
        "services/billing/src/main/java/com/acme/billing/BillingService.java",
        r#"
package com.acme.billing;

import com.acme.common.Money;
import com.acme.util.Backoff;
import com.acme.util.Retry;

public class BillingService {
    public Invoice bill(Money m) {
        Retry r = new Backoff().retry();
        return new Invoice("inv-" + r.getTimes(), m);
    }
}
"#,
    ),
    (
        "services/shipping/src/main/java/com/acme/shipping/ShippingService.java",
        r#"
package com.acme.shipping;

import com.acme.common.Money;
import java.math.BigDecimal;

public class ShippingService {
    public Money cost() {
        return new Money(BigDecimal.ONE, "EUR");
    }
}
"#,
    ),
    (
        "services/shipping/src/test/kotlin/com/acme/shipping/ShippingFixtures.kt",
        r#"
package com.acme.shipping

object ShippingFixtures {
    fun label(): String = "fixture"
}
"#,
    ),
    (
        "services/shipping/src/test/java/com/acme/shipping/ShippingServiceCheck.java",
        r#"
package com.acme.shipping;

public class ShippingServiceCheck {
    public String check() {
        return ShippingFixtures.INSTANCE.label() + new ShippingService().cost();
    }
}
"#,
    ),
    (
        "services/broken/src/main/kotlin/com/acme/broken/Thing.kt",
        r#"
package com.acme.broken

class Thing(val name: String)
"#,
    ),
    (
        "services/broken/src/main/java/com/acme/broken/UsesThing.java",
        r#"
package com.acme.broken;

public class UsesThing {
    public String name() {
        return new Thing("x").getName();
    }
}
"#,
    ),
    (
        "apps/web/api/src/main/java/com/acme/api/InvoiceController.java",
        r#"
package com.acme.api;

import com.acme.billing.BillingService;
import com.acme.billing.Invoice;
import com.acme.common.Money;
import com.acme.orders.OrderService;
import java.math.BigDecimal;

public class InvoiceController {
    private final BillingService billing = new BillingService();
    private final OrderService orders = new OrderService();

    public String invoice() {
        Invoice inv = billing.bill(new Money(BigDecimal.ONE, "EUR"));
        return inv.getId() + orders.place("o1");
    }
}
"#,
    ),
    (
        "apps/web/ui-kotlin/src/main/kotlin/com/acme/ui/Screen.kt",
        r#"
package com.acme.ui

import com.acme.api.InvoiceController

class Screen {
    fun render(): String = InvoiceController().invoice()
}
"#,
    ),
    (
        "reports/src/main/kotlin/com/acme/reports/Report.kt",
        r#"
package com.acme.reports

import com.acme.billing.Invoice

class Report(val invoices: List<Invoice>) {
    fun count(): Int = invoices.size
}
"#,
    ),
    (
        "apps/batch/src/main/java/com/acme/batch/NightlyJob.java",
        r#"
package com.acme.batch;

import com.acme.reports.Report;
import java.util.List;

public class NightlyJob {
    public int run() {
        return new Report(List.of()).count();
    }
}
"#,
    ),
    (
        "legacy-java/src/main/java/com/acme/legacy/Old.java",
        r#"
package com.acme.legacy;

public class Old {
    public int answer() {
        return 42;
    }
}
"#,
    ),
];

/// The modules with Kotlin sources (where the glue writes `.classpath`).
const KOTLIN_MODULES: &[&str] = &[
    "platform/common-kotlin",
    "platform/util-mixed",
    "services/billing",
    "services/shipping",
    "services/broken",
    "apps/web/ui-kotlin",
    "reports",
];

/// Write the reactor into `root`, with the fixture's Maven wrapper.
fn generate(root: &Path) {
    let fixture = repo().join("fixtures/checkout-service");
    std::fs::create_dir_all(root.join(".mvn/wrapper")).unwrap();
    for f in [
        "mvnw",
        "mvnw.cmd",
        ".mvn/wrapper/maven-wrapper.properties",
        // `target/` and the servers' files ignored, as in a real project:
        // the watcher tells no server about them.
        ".gitignore",
    ] {
        std::fs::copy(fixture.join(f), root.join(f)).unwrap();
    }
    write(root, "pom.xml", ROOT_POM);
    aggregator(
        root,
        "platform",
        "reactor",
        &["common-kotlin", "common-java", "util-mixed"],
    );
    aggregator(
        root,
        "services",
        "reactor",
        &["orders", "billing", "shipping", "broken"],
    );
    aggregator(root, "apps", "reactor", &["web", "batch"]);
    aggregator(root, "apps/web", "apps", &["api", "ui-kotlin"]);
    module(root, "platform/common-kotlin", "platform", &[], true, "");
    module(
        root,
        "platform/common-java",
        "platform",
        &["common-kotlin"],
        false,
        "",
    );
    module(
        root,
        "platform/util-mixed",
        "platform",
        &["common-kotlin"],
        true,
        "",
    );
    module(
        root,
        "services/orders",
        "services",
        &["common-kotlin", "common-java"],
        false,
        "",
    );
    module(
        root,
        "services/billing",
        "services",
        &["common-kotlin", "util-mixed"],
        true,
        "",
    );
    // Kotlin only in its tests.
    module(
        root,
        "services/shipping",
        "services",
        &["common-kotlin"],
        true,
        "",
    );
    // Its Kotlin compile fails, offline and online: a dependency that is in
    // no repository.
    module(
        root,
        "services/broken",
        "services",
        &["common-kotlin"],
        true,
        "\n    <dependency><groupId>com.acme.nowhere</groupId>\
         <artifactId>not-in-any-repo</artifactId><version>9.9.9</version></dependency>",
    );
    module(
        root,
        "apps/web/api",
        "web",
        &["billing", "orders", "common-kotlin"],
        false,
        "",
    );
    // Kotlin that needs another module's Java (compiled by JDT LS only).
    module(root, "apps/web/ui-kotlin", "web", &["api"], true, "");
    module(root, "reports", "reactor", &["billing"], true, "");
    module(
        root,
        "apps/batch",
        "apps",
        &["reports", "billing"],
        false,
        "",
    );
    module(root, "legacy-java", "reactor", &[], false, "");
    for (path, text) in SOURCES {
        write(root, path, text);
    }
    let git = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(git.success());
}

/// `mvn clean`, as the user runs it: every module's `target/` goes.
fn clean(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if !e.file_type().unwrap().is_dir() {
                continue;
            }
            if e.file_name() == "target" {
                std::fs::remove_dir_all(e.path()).unwrap();
            } else if e.file_name() != "src" {
                stack.push(e.path());
            }
        }
    }
}

/// JDT LS's log of this session.
fn jdtls_log(data: &Path, project: &str) -> String {
    let dir = data.join("lsp-logs/jdtls");
    let mut out = String::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{project}-"))
            && name.ends_with(".log")
            && !name.ends_with(".previous.log")
        {
            out.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
        }
    }
    out
}

/// The errors JDT LS put on each module itself (its folder, not a file)
/// in `log`, in order: (module, its errors). `services/broken`'s own
/// missing artifact is left out: that error is the project's, not Coqo's.
fn module_errors(log: &str, project: &Path) -> Vec<(String, Vec<String>)> {
    let prefix = format!("file://{}/", project.display());
    let mut out = Vec::new();
    for line in log.lines() {
        let Some((_, json)) = line.split_once("<-- notification textDocument/publishDiagnostics ")
        else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
            continue;
        };
        let Some(module) = v["uri"].as_str().and_then(|u| u.strip_prefix(&prefix)) else {
            continue;
        };
        if module.contains('.') || module.starts_with("services/broken") {
            continue;
        }
        let errors = v["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["severity"] == 1)
            .filter_map(|d| d["message"].as_str().map(str::to_owned))
            .collect();
        out.push((module.trim_end_matches('/').to_owned(), errors));
    }
    out
}

/// Every module error said in `log` (deduplicated), and the ones still
/// standing at its end.
fn build_path_problems(log: &str, project: &Path) -> (Vec<String>, Vec<String>) {
    let said = module_errors(log, project);
    let mut ever: Vec<String> = Vec::new();
    let mut last = std::collections::BTreeMap::new();
    for (module, errors) in said {
        for e in &errors {
            let e = format!("{module}: {e}");
            if !ever.contains(&e) {
                ever.push(e);
            }
        }
        last.insert(module, errors);
    }
    let standing = last
        .into_iter()
        .flat_map(|(m, es)| es.into_iter().map(move |e| format!("{m}: {e}")))
        .collect();
    (ever, standing)
}

struct Session {
    client: Client,
    ws: WorkspaceId,
    root: RootId,
}

async fn start(tmp: &Path, data: &Path, project: &Path, log: &str) -> (super::Daemon, Session) {
    let (daemon, client) = daemon_on(tmp, data, "", log).await;
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(project.display().to_string()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    for ext in ["java", "kt"] {
        let lang = row(&client, &ws.id, ext).await;
        client
            .request::<ism::Set>(ism::SetParams {
                workspace: ws.id.clone(),
                language: lang.id.clone(),
                on: true,
            })
            .await
            .unwrap();
    }
    let s = Session {
        root: ws.roots[0].id,
        ws: ws.id,
        client,
    };
    (daemon, s)
}

/// One start of the project: ready, the glue, no build path problems with
/// Coqo's folders, navigation.
async fn round(
    checks: &mut Checks,
    name: &str,
    s: &Session,
    data: &Path,
    project: &Path,
    glue_log: &Path,
) {
    let budget = budget();
    for ext in ["java", "kt"] {
        let (ready, took) = settle(&s.client, &s.ws, ext, budget).await;
        checks.add(
            &format!("{name}: .{ext} ready"),
            ready.state == LanguageState::Ready,
            format!(
                "{} {:?} after {:.1}s, message {:?}",
                ready.server,
                ready.state,
                took.as_secs_f64(),
                ready.message
            ),
        );
    }
    // The glue's pass: coqod logs it.
    let t = Instant::now();
    let glued = || {
        std::fs::read_to_string(glue_log)
            .unwrap_or_default()
            .contains("Kotlin classes for JDT LS")
    };
    while t.elapsed() < budget && !glued() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let entries: Vec<&str> = KOTLIN_MODULES
        .iter()
        .copied()
        .filter(|m| {
            std::fs::read_to_string(project.join(m).join(".classpath"))
                .is_ok_and(|c| c.contains("coqo-kotlin-classes"))
        })
        .collect();
    checks.add(
        &format!("{name}: glue ran"),
        glued(),
        format!(
            "after {:.1}s; .classpath entries in {}/{} Kotlin modules",
            t.elapsed().as_secs_f64(),
            entries.len(),
            KOTLIN_MODULES.len()
        ),
    );
    let doc = |path: &str| DocParams {
        workspace: s.ws.clone(),
        root: s.root,
        path: path.into(),
        rev: None,
    };
    // Java that uses Kotlin from other modules builds: no errors.
    for path in [
        "services/orders/src/main/java/com/acme/orders/OrderService.java",
        "apps/batch/src/main/java/com/acme/batch/NightlyJob.java",
        "services/shipping/src/test/java/com/acme/shipping/ShippingServiceCheck.java",
    ] {
        let r = ask_until(
            Duration::from_secs(120),
            || s.client.request::<lspm::Diagnostics>(doc(path)),
            |r| r.is_ok() && errors(r).is_empty(),
        )
        .await;
        checks.add(
            &format!("{name}: no errors in {}", path.rsplit('/').next().unwrap()),
            r.is_ok() && errors(&r).is_empty(),
            format!("{:?}", errors(&r)),
        );
    }
    // What JDT LS said settles a moment after the last change.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (ever, standing) = build_path_problems(&jdtls_log(data, "reactor"), project);
    let ours: Vec<&String> = ever.iter().filter(|p| p.contains("coqo-kotlin")).collect();
    checks.add(
        &format!("{name}: no missing library for Coqo's folders, ever"),
        ours.is_empty(),
        format!("{} said: {ours:?}", ours.len()),
    );
    checks.add(
        &format!("{name}: no module errors, ever"),
        ever.is_empty(),
        format!("{} said: {ever:?}", ever.len()),
    );
    checks.add(
        &format!("{name}: no module errors standing"),
        standing.is_empty(),
        format!("{} standing: {standing:?}", standing.len()),
    );
    let java_row = row(&s.client, &s.ws, "java").await;
    let message = java_row.message.clone().unwrap_or_default();
    checks.add(
        &format!("{name}: Java row"),
        java_row.state == LanguageState::Ready
            && !message.contains("coqo-kotlin")
            && !message.contains("build path"),
        format!("{:?} {:?}", java_row.state, java_row.message),
    );
    // The glue said what it can't do, once: `services/broken`'s Kotlin
    // never compiles. (The row has one notice, and JDT LS's own about that
    // module's `pom.xml` may have replaced it since; coqod logs each.)
    let daemon_log = std::fs::read_to_string(glue_log).unwrap_or_default();
    let said: Vec<&str> = daemon_log
        .lines()
        .filter(|l| l.contains("Kotlin classes not visible to Java"))
        .collect();
    checks.add(
        &format!("{name}: the glue says the failed compile, once"),
        said.len() == 1
            && said[0].contains("the Kotlin compile failed in services/broken.")
            && !said[0].contains("common-kotlin"),
        format!(
            "{:?}",
            said.iter()
                .map(|l| l.rsplit("notice").next().unwrap_or(l))
                .collect::<Vec<_>>()
        ),
    );
    // Navigation: Java → Kotlin across modules, Java → Java.
    for (id, path, needle, token, want) in [
        (
            "J→K class across modules",
            "services/orders/src/main/java/com/acme/orders/OrderService.java",
            "new Money(",
            "Money",
            "Money.kt",
        ),
        (
            "J→K member",
            "services/orders/src/main/java/com/acme/orders/OrderService.java",
            "total.plus(",
            "plus",
            "Money.kt",
        ),
        (
            "J→J across modules",
            "services/orders/src/main/java/com/acme/orders/OrderService.java",
            "ledger.record(",
            "record",
            "Ledger.java",
        ),
        (
            "J→K Kotlin-only module",
            "apps/batch/src/main/java/com/acme/batch/NightlyJob.java",
            "new Report(",
            "Report",
            "Report.kt",
        ),
        (
            "J→K test Kotlin",
            "services/shipping/src/test/java/com/acme/shipping/ShippingServiceCheck.java",
            "ShippingFixtures.INSTANCE",
            "ShippingFixtures",
            "ShippingFixtures.kt",
        ),
    ] {
        let text = std::fs::read_to_string(project.join(path)).unwrap();
        let (n, line) = text
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(needle))
            .unwrap();
        let col = line.find(needle).unwrap() + needle.find(token).unwrap();
        let at = AtParams {
            workspace: s.ws.clone(),
            root: s.root,
            path: path.into(),
            at: Pos::new(n as u32, col as u32),
            rev: None,
        };
        let hit = |r: &Result<lspm::NavResult, coqo_protocol::ProtocolError>| {
            r.as_ref().is_ok_and(|r| {
                r.locations.iter().any(
                    |l| matches!(&l.target, Target::Workspace { path, .. } if path.ends_with(want)),
                )
            })
        };
        let r = ask_until(
            Duration::from_secs(60),
            || s.client.request::<lspm::Definition>(at.clone()),
            hit,
        )
        .await;
        checks.add(
            &format!("{name}: {id}"),
            hit(&r),
            format!("{:?}", r.map(|r| r.locations)),
        );
    }
}

/// The reactor checklist of #819 (see the module docs).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real language servers; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
async fn checklist_jvm_reactor() {
    if !enabled() {
        return;
    }
    let data = std::env::var_os("COQO_SMOKE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("smoke-data"));
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("reactor");
    generate(&project);
    let mut checks = Checks::default();
    for (name, before) in [
        ("cold", None),
        ("restart", Some("restart")),
        ("after mvn clean", Some("clean")),
    ] {
        if before == Some("clean") {
            clean(&project);
        }
        let log = format!("checklist-jvm-reactor-{}", name.replace(' ', "-"));
        let run = tmp.path().join(&log);
        let (daemon, s) = start(&run, &data, &project, &log).await;
        round(
            &mut checks,
            name,
            &s,
            &data,
            &project,
            &data.join(format!("{log}.log")),
        )
        .await;
        drop(s);
        drop(daemon);
        // JDT LS and kotlin-lsp go with their stdin.
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    println!("CHECKLIST jvm-reactor (11 modules, nested aggregators)");
    for (item, pass, detail) in &checks.0 {
        println!(
            "CHECK {item}: {} — {detail}",
            if *pass { "pass" } else { "FAIL" }
        );
    }
    let failed: Vec<&str> = checks
        .0
        .iter()
        .filter(|l| !l.1)
        .map(|l| l.0.as_str())
        .collect();
    assert!(failed.is_empty(), "failed: {failed:?}");
}
