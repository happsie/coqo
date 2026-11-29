// SPDX-License-Identifier: Apache-2.0

//! JetBrains' IntelliJ server itself (#460, ADR 0047): one process for
//! Java and Kotlin. Three checks:
//!
//! - `s1_mixed_cases`: spike S1's 36 navigation cases
//!   (`docs/spikes/s1-jvm-mixed/cases.py`) on `fixtures/checkout-service`,
//!   Java and Kotlin in the same modules, with no stitching: the server
//!   navigates across the two itself. It prints a scoreboard and fails
//!   naming every case that did not pass.
//! - `java_only_project` and `kotlin_only_project`: a small Maven project of
//!   one language each.
//!
//! They **skip** (pass, saying so) when the server is not installed, and
//! when it is not activated: it then says so itself, and the test prints
//! what it said. Coqo never accepts its EULA or activates it (ADR 0047):
//! accept the EULA and activate a license in JetBrains' own flow first (in
//! VS Code, or with the server's own `intellij-server license` command).
//! CI has no server.
//!
//! The server is `COQO_TEST_INTELLIJ_SERVER` (its `bin/intellij-server`;
//! the VS Code extension keeps it in
//! `~/.vscode/extensions/jetbrains.intellij-server-<version>-<platform>/server/`),
//! else `intellij-server` on `PATH`. The projects import with
//! `COQO_TEST_JAVA_HOME` (a JDK 21 or later) when set, else the JDK Coqo
//! picks. The first import downloads the fixture's Maven dependencies.
//!
//! ```sh
//! COQO_TEST_INTELLIJ_SERVER=~/.vscode/extensions/jetbrains.intellij-server-<v>-<platform>/server/bin/intellij-server \
//!   cargo test -p coqo-lsp-client --test intellij -- --nocapture --test-threads=1
//! ```

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coqo_lsp_client::lang::intellij;
use coqo_lsp_client::registry::{Lookup, resolve};
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::{Location, Pos, ServerState, Severity, Target};

use common::{Session, WS, copy_dir, fixture, scratch};

/// How long the server may take to import a project and answer.
const LOAD: Duration = Duration::from_secs(900);
/// How long one case may keep answering empty (indexes catch up after the
/// import).
const CASE: Duration = Duration::from_secs(60);

/// The user's server: `COQO_TEST_INTELLIJ_SERVER`, else on `PATH` (never
/// the free kotlin-lsp, which has the same name).
fn program() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("COQO_TEST_INTELLIJ_SERVER") {
        return Some(PathBuf::from(p));
    }
    resolve(&intellij::server(), &Lookup::default()).program
}

/// Start the server on `root` and wait until it has imported it. `None`
/// (skip) when it is missing, or says it is not activated or did not
/// accept the EULA: then what it said is printed.
async fn session(name: &str, root: PathBuf, data: PathBuf) -> Option<Session> {
    let Some(program) = program() else {
        eprintln!(
            "skipped: JetBrains' IntelliJ server is not installed (set COQO_TEST_INTELLIJ_SERVER)"
        );
        return None;
    };
    let s = Session::start(vec![(intellij::server(), program)], root, data, LOAD).await;
    if let Some(jdk) = std::env::var_os("COQO_TEST_JAVA_HOME") {
        s.host.set_option(
            intellij::ID,
            intellij::JAVA_HOME,
            serde_json::json!(PathBuf::from(jdk).display().to_string()),
        );
    }
    s.log(&format!("{name}: starting"));
    s.mgr.start(WS, intellij::ID).await.unwrap();
    let t0 = Instant::now();
    let deadline = t0 + LOAD;
    loop {
        let info = s.info(intellij::ID).await;
        let inst = info.instances.first();
        if let Some(notice) = inst.and_then(|i| i.notice.clone()) {
            eprintln!("skipped: the server is not activated. It says: {notice}");
            return None;
        }
        match inst.map(|i| i.state) {
            Some(ServerState::Ready) => break,
            Some(ServerState::Failed | ServerState::Missing) => {
                let why = inst.and_then(|i| i.message.clone()).unwrap_or_default();
                eprintln!(
                    "skipped: the server did not start ({why}). Accept its EULA and activate it \
                     in JetBrains' own flow, then run this again."
                );
                return None;
            }
            _ => {}
        }
        assert!(Instant::now() < deadline, "never imported: {info:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let info = s.info(intellij::ID).await;
    let inst = &info.instances[0];
    s.log(&format!(
        "{name}: imported in {:.1} s, version {:?}, rss {:?} MB",
        t0.elapsed().as_secs_f64(),
        info.command.version,
        inst.rss_bytes.map(|b| b / 1_048_576)
    ));
    // Coqo's licensing rule, on the real process.
    if let Some(pid) = inst.pid {
        let out = std::process::Command::new("ps")
            .args(["-ww", "-o", "args=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let args = String::from_utf8_lossy(&out.stdout);
        for flag in intellij::NEVER_PASSED {
            assert!(!args.contains(flag), "Coqo passed {flag}: {args}");
        }
        assert!(args.contains("--stdio"), "{args}");
    }
    Some(s)
}

/// The workspace file named `name` (relative), outside build output.
fn find_rel(root: &Path, name: &str) -> Option<String> {
    fn walk(dir: &Path, name: &str, root: &Path) -> Option<String> {
        let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                if e.file_name() == "target" || e.file_name() == ".git" {
                    continue;
                }
                if let Some(found) = walk(&p, name, root) {
                    return Some(found);
                }
            } else if e.file_name().to_str() == Some(name) {
                return Some(p.strip_prefix(root).ok()?.display().to_string());
            }
        }
        None
    }
    walk(root, name, root)
}

/// The 0-based line of the first line of `text` containing `sub`.
fn line_of(text: &str, sub: &str) -> u32 {
    let i = text
        .lines()
        .position(|l| l.contains(sub))
        .unwrap_or_else(|| panic!("{sub:?} not found"));
    u32::try_from(i).unwrap()
}

/// S1's position rule: the first line containing `at`, at the first
/// `token` at or after it (else the line's first `token`).
fn pos(text: &str, at: &str, token: &str) -> Pos {
    for (i, line) in text.lines().enumerate() {
        if let Some(start) = line.find(at) {
            let col = line[start..]
                .find(token)
                .map(|c| c + start)
                .or_else(|| line.find(token))
                .unwrap_or_else(|| panic!("{token:?} not in {line:?}"));
            return Pos::new(u32::try_from(i).unwrap(), u32::try_from(col).unwrap());
        }
    }
    panic!("{at:?} not found");
}

// ---- spike S1's cases --------------------------------------------------------------

const CORE: &str = "checkout-core/src/main";
const APP: &str = "checkout-app/src/main";
const APPT: &str = "checkout-app/src/test";

/// `cases.py`'s `F`: the files by name.
fn file(name: &str) -> Option<String> {
    let (base, rest) = match name {
        "Order.java" => (CORE, "java/com/acme/checkout/order/Order.java"),
        "OrderLine.kt" => (CORE, "kotlin/com/acme/checkout/order/OrderLine.kt"),
        "Money.kt" => (CORE, "kotlin/com/acme/checkout/pricing/Money.kt"),
        "DiscountRule.kt" => (CORE, "kotlin/com/acme/checkout/pricing/DiscountRule.kt"),
        "AbstractDiscountRule.java" => (
            CORE,
            "java/com/acme/checkout/pricing/AbstractDiscountRule.java",
        ),
        "VolumeDiscountRule.java" => (
            CORE,
            "java/com/acme/checkout/pricing/VolumeDiscountRule.java",
        ),
        "SeasonalDiscountRule.kt" => (
            CORE,
            "kotlin/com/acme/checkout/pricing/SeasonalDiscountRule.kt",
        ),
        "LoyaltyClient.java" => (CORE, "java/com/acme/checkout/loyalty/LoyaltyClient.java"),
        "PaymentGateway.java" => (CORE, "java/com/acme/checkout/payment/PaymentGateway.java"),
        "PaymentResult.kt" => (CORE, "kotlin/com/acme/checkout/payment/PaymentResult.kt"),
        "CardPaymentGateway.kt" => (
            CORE,
            "kotlin/com/acme/checkout/payment/CardPaymentGateway.kt",
        ),
        "CheckoutController.java" => (APP, "java/com/acme/checkout/CheckoutController.java"),
        "CheckoutService.java" => (APP, "java/com/acme/checkout/CheckoutService.java"),
        "OrderRepository.java" => (APP, "java/com/acme/checkout/OrderRepository.java"),
        "InMemoryLoyaltyClient.java" => (APP, "java/com/acme/checkout/InMemoryLoyaltyClient.java"),
        "PricingConfiguration.java" => (APP, "java/com/acme/checkout/PricingConfiguration.java"),
        "DiscountService.kt" => (APP, "kotlin/com/acme/checkout/DiscountService.kt"),
        "PricingConfig.kt" => (APP, "kotlin/com/acme/checkout/PricingConfig.kt"),
        "PricingConfigTest.java" => (APPT, "java/com/acme/checkout/PricingConfigTest.java"),
        _ => return None,
    };
    Some(format!("{base}/{rest}"))
}

/// `cases.py`'s `T`: declarations used as targets.
fn target(key: &str) -> (&'static str, &'static str) {
    match key {
        "volumeDiscount" => ("DiscountService.kt", "fun volumeDiscount("),
        "DiscountService" => ("DiscountService.kt", "class DiscountService("),
        "roundToCents" => ("Money.kt", "fun roundToCents("),
        "percent" => ("Money.kt", "fun BigDecimal.percent("),
        "quantity" => ("OrderLine.kt", "val quantity: Int"),
        "defaults" => ("PricingConfig.kt", "fun defaults()"),
        "volumeOnly" => ("PricingConfig.kt", "fun volumeOnly("),
        "MAX_ALLOWED_PERCENT" => ("PricingConfig.kt", "const val MAX_ALLOWED_PERCENT"),
        "isApproved" => ("PaymentResult.kt", "val isApproved: Boolean"),
        "CardPaymentGateway" => ("CardPaymentGateway.kt", "class CardPaymentGateway"),
        "DiscountRule" => ("DiscountRule.kt", "interface DiscountRule"),
        "subtotal" => ("Order.java", "public BigDecimal subtotal()"),
        "getCustomerId" => ("Order.java", "public String getCustomerId()"),
        "isMember" => ("LoyaltyClient.java", "boolean isMember("),
        "AbstractDiscountRule" => (
            "AbstractDiscountRule.java",
            "public abstract class AbstractDiscountRule",
        ),
        "AbstractDiscountRule()" => (
            "AbstractDiscountRule.java",
            "protected AbstractDiscountRule(String name)",
        ),
        "create" => ("OrderRepository.java", "public Order create("),
        "applyDiscount" => ("Order.java", "public void applyDiscount("),
        "OrderLine" => ("OrderLine.kt", "data class OrderLine("),
        _ => panic!("no target {key}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Definition,
    References,
    Implementation,
    Subtypes,
    Supertypes,
    Incoming,
    Outgoing,
    Symbol,
    Completion,
    Diagnostics,
}

/// What a case expects.
enum Want {
    /// Any of these targets (`T` keys).
    AnyTarget(&'static [&'static str]),
    /// Every one of these sites: (file, line substring, or any line).
    AllSites(&'static [(&'static str, Option<&'static str>)]),
    /// Every one of these names (type or call hierarchy, completion), or
    /// file names (workspace symbols).
    AllNames(&'static [&'static str]),
    /// No errors.
    Clean,
}

struct Case {
    kind: Kind,
    id: &'static str,
    file: &'static str,
    at: &'static str,
    token: &'static str,
    want: Want,
}

const fn case(
    kind: Kind,
    id: &'static str,
    file: &'static str,
    at: &'static str,
    token: &'static str,
    want: Want,
) -> Case {
    Case {
        kind,
        id,
        file,
        at,
        token,
        want,
    }
}

use Kind::*;
use Want::*;

/// `cases.py`'s `CASES`, in order.
const CASES: &[Case] = &[
    // Java -> Kotlin, go to definition (anchored in .java)
    case(
        Definition,
        "D01 J→K method",
        "CheckoutService.java",
        "discounts.volumeDiscount(order)",
        "volumeDiscount",
        AnyTarget(&["volumeDiscount"]),
    ),
    case(
        Definition,
        "D02 J→K class (field type)",
        "CheckoutService.java",
        "private final DiscountService discounts;",
        "DiscountService",
        AnyTarget(&["DiscountService"]),
    ),
    case(
        Definition,
        "D03 J→K top-level fn (@JvmName)",
        "Order.java",
        "return Money.roundToCents(sum);",
        "roundToCents",
        AnyTarget(&["roundToCents"]),
    ),
    case(
        Definition,
        "D04 J→K extension fn",
        "AbstractDiscountRule.java",
        "return Money.percent(",
        "percent",
        AnyTarget(&["percent"]),
    ),
    case(
        Definition,
        "D05 J→K data class getter",
        "Order.java",
        "count += line.getQuantity();",
        "getQuantity",
        AnyTarget(&["quantity"]),
    ),
    case(
        Definition,
        "D06 J→K companion @JvmStatic",
        "PricingConfigTest.java",
        "PricingConfig.defaults();",
        "defaults",
        AnyTarget(&["defaults"]),
    ),
    case(
        Definition,
        "D07 J→K Companion.fn",
        "PricingConfigTest.java",
        "PricingConfig.Companion.volumeOnly(",
        "volumeOnly",
        AnyTarget(&["volumeOnly"]),
    ),
    case(
        Definition,
        "D08 J→K const val",
        "PricingConfiguration.java",
        "> PricingConfig.MAX_ALLOWED_PERCENT)",
        "MAX_ALLOWED_PERCENT",
        AnyTarget(&["MAX_ALLOWED_PERCENT"]),
    ),
    case(
        Definition,
        "D09 J→K is-property getter",
        "CheckoutController.java",
        "result.isApproved()",
        "isApproved",
        AnyTarget(&["isApproved"]),
    ),
    case(
        Definition,
        "D10 J→K @JvmOverloads ctor",
        "PricingConfiguration.java",
        "return new CardPaymentGateway();",
        "CardPaymentGateway",
        AnyTarget(&["CardPaymentGateway"]),
    ),
    case(
        Definition,
        "D11 J→K implemented interface",
        "AbstractDiscountRule.java",
        "implements DiscountRule",
        "DiscountRule",
        AnyTarget(&["DiscountRule"]),
    ),
    // Kotlin -> Java, go to definition (anchored in .kt)
    case(
        Definition,
        "D12 K→J method",
        "DiscountService.kt",
        "val subtotal = order.subtotal()",
        "subtotal()",
        AnyTarget(&["subtotal"]),
    ),
    case(
        Definition,
        "D13 K→J getter as property",
        "DiscountService.kt",
        "loyalty.isMember(order.customerId)",
        "customerId",
        AnyTarget(&["getCustomerId"]),
    ),
    case(
        Definition,
        "D14 K→J interface method",
        "DiscountService.kt",
        "loyalty.isMember(order.customerId)",
        "isMember",
        AnyTarget(&["isMember"]),
    ),
    case(
        Definition,
        "D15 K→J superclass",
        "SeasonalDiscountRule.kt",
        ") : AbstractDiscountRule(",
        "AbstractDiscountRule",
        AnyTarget(&["AbstractDiscountRule", "AbstractDiscountRule()"]),
    ),
    // Same-language controls
    case(
        Definition,
        "D16 J→J control",
        "CheckoutService.java",
        "Order order = orders.create(req);",
        "create",
        AnyTarget(&["create"]),
    ),
    case(
        Definition,
        "D17 K→K control",
        "OrderLine.kt",
        "fun total(): BigDecimal = roundToCents(",
        "roundToCents",
        AnyTarget(&["roundToCents"]),
    ),
    // Find references (anchored at the declaration)
    case(
        References,
        "R01 K decl, used from Java",
        "DiscountService.kt",
        "fun volumeDiscount(",
        "volumeDiscount",
        AllSites(&[
            (
                "CheckoutService.java",
                Some("discounts.volumeDiscount(order)"),
            ),
            ("DiscountServiceTest.kt", None),
        ]),
    ),
    case(
        References,
        "R02 K top-level fn, used from Java and Kotlin",
        "Money.kt",
        "fun roundToCents(",
        "roundToCents",
        AllSites(&[
            ("Order.java", Some("return Money.roundToCents(sum);")),
            ("Order.java", Some("this.discount = Money.roundToCents(")),
            ("OrderLine.kt", Some("roundToCents(unitPrice")),
            ("DiscountService.kt", Some("return roundToCents(")),
        ]),
    ),
    case(
        References,
        "R03 J decl, used from Kotlin and Java",
        "Order.java",
        "public BigDecimal subtotal()",
        "subtotal",
        AllSites(&[
            (
                "DiscountService.kt",
                Some("val subtotal = order.subtotal()"),
            ),
            ("SeasonalDiscountRule.kt", Some("order.subtotal()")),
            (
                "AbstractDiscountRule.java",
                Some("Money.percent(order.subtotal()"),
            ),
            ("CheckoutService.java", Some("order.subtotal()")),
        ]),
    ),
    case(
        References,
        "R04 K property, used from Java",
        "OrderLine.kt",
        "val quantity: Int",
        "quantity",
        AllSites(&[
            ("Order.java", Some("count += line.getQuantity();")),
            (
                "VolumeDiscountRule.java",
                Some("line.getQuantity() >= threshold"),
            ),
        ]),
    ),
    // Implementations
    case(
        Implementation,
        "I01 K interface → J and K impls",
        "DiscountRule.kt",
        "interface DiscountRule",
        "DiscountRule",
        AllSites(&[
            (
                "AbstractDiscountRule.java",
                Some("public abstract class AbstractDiscountRule"),
            ),
            (
                "SeasonalDiscountRule.kt",
                Some("class SeasonalDiscountRule("),
            ),
        ]),
    ),
    case(
        Implementation,
        "I02 J interface → K impl",
        "PaymentGateway.java",
        "public interface PaymentGateway",
        "PaymentGateway",
        AllSites(&[("CardPaymentGateway.kt", Some("class CardPaymentGateway"))]),
    ),
    case(
        Implementation,
        "I03 J abstract method → J and K overrides",
        "AbstractDiscountRule.java",
        "protected abstract boolean appliesTo(",
        "appliesTo",
        AllSites(&[
            (
                "VolumeDiscountRule.java",
                Some("protected boolean appliesTo("),
            ),
            ("SeasonalDiscountRule.kt", Some("override fun appliesTo(")),
        ]),
    ),
    // Type hierarchy: expected names somewhere in the tree (2 levels)
    case(
        Subtypes,
        "T01 subtypes of K interface (J, then J and K)",
        "DiscountRule.kt",
        "interface DiscountRule",
        "DiscountRule",
        AllNames(&[
            "AbstractDiscountRule",
            "VolumeDiscountRule",
            "SeasonalDiscountRule",
        ]),
    ),
    case(
        Supertypes,
        "T02 supertypes of K class (J, then K)",
        "SeasonalDiscountRule.kt",
        "class SeasonalDiscountRule(",
        "SeasonalDiscountRule",
        AllNames(&["AbstractDiscountRule", "DiscountRule"]),
    ),
    case(
        Subtypes,
        "T03 subtypes of J interface (K)",
        "PaymentGateway.java",
        "public interface PaymentGateway",
        "PaymentGateway",
        AllNames(&["CardPaymentGateway"]),
    ),
    // Call hierarchy
    case(
        Incoming,
        "C01 callers of K fn (from J)",
        "DiscountService.kt",
        "fun volumeDiscount(",
        "volumeDiscount",
        AllNames(&["checkout"]),
    ),
    case(
        Incoming,
        "C02 callers of J method (from K)",
        "Order.java",
        "public void markPaid()",
        "markPaid",
        AllNames(&["charge"]),
    ),
    case(
        Outgoing,
        "C03 calls out of J method (into K and J)",
        "CheckoutService.java",
        "public PaymentResult checkout(",
        "checkout",
        AllNames(&["volumeDiscount", "applyDiscount", "create"]),
    ),
    // Workspace symbols
    case(
        Symbol,
        "W01 workspace symbol, Kotlin class",
        "",
        "DiscountService",
        "",
        AllNames(&["DiscountService.kt"]),
    ),
    case(
        Symbol,
        "W02 workspace symbol, Java class",
        "",
        "AbstractDiscountRule",
        "",
        AllNames(&["AbstractDiscountRule.java"]),
    ),
    // Sanity
    case(
        Completion,
        "S01 completion in J on a K receiver",
        "CheckoutService.java",
        "discounts.volumeDiscount(order)",
        "volumeDiscount",
        AllNames(&["volumeDiscount", "applicableRules"]),
    ),
    case(
        Completion,
        "S02 completion in K on a J receiver",
        "DiscountService.kt",
        "val subtotal = order.subtotal()",
        "subtotal()",
        AllNames(&["subtotal", "itemCount"]),
    ),
    case(
        Diagnostics,
        "S03 Java file using Kotlin is clean",
        "CheckoutService.java",
        "",
        "",
        Clean,
    ),
    case(
        Diagnostics,
        "S04 Kotlin file using Java is clean",
        "DiscountService.kt",
        "",
        "",
        Clean,
    ),
];

struct Fixture<'a> {
    s: &'a Session,
    root: PathBuf,
}

impl Fixture<'_> {
    fn rel(&self, name: &str) -> String {
        file(name)
            .or_else(|| find_rel(&self.root, name))
            .unwrap_or_else(|| panic!("no {name} in the fixture"))
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join(self.rel(name))).unwrap()
    }

    /// Whether `loc` is at `(name, sub)`: in that file, on the line
    /// containing `sub` (any line when `None`).
    fn at(&self, loc: &Location, name: &str, sub: Option<&str>) -> bool {
        let Target::Workspace { path, .. } = &loc.target else {
            return false;
        };
        if Path::new(path).file_name().and_then(|n| n.to_str()) != Some(name) {
            return false;
        }
        let Some(sub) = sub else { return true };
        let line = line_of(&self.text(name), sub);
        [Some(loc.range), loc.selection]
            .into_iter()
            .flatten()
            .any(|r| r.start.line <= line && line <= r.end.line)
    }

    /// Run `c` once: whether it passed, and what came back.
    async fn run(&self, c: &Case) -> (bool, String) {
        let s = self.s;
        let doc = (!c.file.is_empty()).then(|| s.doc(&self.rel(c.file)));
        let p = (!c.token.is_empty()).then(|| pos(&self.text(c.file), c.at, c.token));
        let summary = |locs: &[Location]| {
            locs.iter()
                .map(|l| match &l.target {
                    Target::Workspace { path, .. } => format!(
                        "{}:{}",
                        Path::new(path).file_name().unwrap().to_string_lossy(),
                        l.selection.unwrap_or(l.range).start.line + 1
                    ),
                    Target::Virtual { name, .. } => format!("virtual {name}"),
                    Target::External { path } => format!("external {path}"),
                })
                .take(8)
                .collect::<Vec<_>>()
                .join(", ")
        };
        match (c.kind, &c.want) {
            (Definition, AnyTarget(keys)) => {
                let doc = doc.unwrap();
                match s.mgr.definition(None, &doc, p.unwrap()).await {
                    Ok(r) => {
                        let ok = r.locations.iter().any(|l| {
                            keys.iter().any(|k| {
                                let (name, sub) = target(k);
                                self.at(l, name, Some(sub))
                            })
                        });
                        (ok, summary(&r.locations))
                    }
                    Err(e) => (false, e.message),
                }
            }
            (References | Implementation, AllSites(sites)) => {
                let doc = doc.unwrap();
                let r = if c.kind == References {
                    s.mgr.references(None, &doc, p.unwrap(), false).await
                } else {
                    s.mgr.implementation(None, &doc, p.unwrap()).await
                };
                match r {
                    Ok(r) => {
                        let found = sites
                            .iter()
                            .filter(|(name, sub)| {
                                r.locations.iter().any(|l| self.at(l, name, *sub))
                            })
                            .count();
                        (
                            found == sites.len(),
                            format!(
                                "{found}/{} expected; {}",
                                sites.len(),
                                summary(&r.locations)
                            ),
                        )
                    }
                    Err(e) => (false, e.message),
                }
            }
            (Subtypes | Supertypes, AllNames(want)) => {
                let doc = doc.unwrap();
                let items = match s.mgr.prepare_type_hierarchy(&doc, p.unwrap()).await {
                    Ok(r) => r.items,
                    Err(e) => return (false, e.message),
                };
                let mut names = Vec::new();
                let mut frontier = items;
                for _ in 0..2 {
                    let mut next = Vec::new();
                    for item in &frontier {
                        let r = if c.kind == Subtypes {
                            s.mgr.subtypes(WS, &item.handle).await
                        } else {
                            s.mgr.supertypes(WS, &item.handle).await
                        };
                        for child in r.map(|r| r.items).unwrap_or_default() {
                            names.push(child.name.clone());
                            next.push(child);
                        }
                    }
                    frontier = next;
                }
                let found = want
                    .iter()
                    .filter(|w| names.iter().any(|n| n == *w))
                    .count();
                (
                    found == want.len(),
                    format!("{found}/{}: {names:?}", want.len()),
                )
            }
            (Incoming | Outgoing, AllNames(want)) => {
                let doc = doc.unwrap();
                let items = match s.mgr.prepare_call_hierarchy(&doc, p.unwrap()).await {
                    Ok(r) => r.items,
                    Err(e) => return (false, e.message),
                };
                let mut names = Vec::new();
                for item in &items {
                    let r = if c.kind == Incoming {
                        s.mgr.incoming_calls(WS, &item.handle).await
                    } else {
                        s.mgr.outgoing_calls(WS, &item.handle).await
                    };
                    names.extend(
                        r.map(|r| r.calls)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|c| c.item.name),
                    );
                }
                let base = |n: &str| n.split('(').next().unwrap_or(n).to_owned();
                let found = want
                    .iter()
                    .filter(|w| names.iter().any(|n| base(n) == **w))
                    .count();
                (
                    found == want.len(),
                    format!("{found}/{}: {names:?}", want.len()),
                )
            }
            (Symbol, AllNames(files)) => match s.mgr.workspace_symbols(None, WS, c.at, 200).await {
                Ok(r) => {
                    let paths: Vec<String> = r
                        .symbols
                        .iter()
                        .filter_map(|sym| match &sym.target {
                            Target::Workspace { path, .. } => Some(path.clone()),
                            _ => None,
                        })
                        .collect();
                    let ok = files
                        .iter()
                        .all(|f| paths.iter().any(|p| p.ends_with(&format!("/{f}"))));
                    (
                        ok,
                        format!(
                            "{} symbols: {:?}",
                            paths.len(),
                            paths.iter().take(6).collect::<Vec<_>>()
                        ),
                    )
                }
                Err(e) => (false, e.message),
            },
            (Completion, AllNames(want)) => {
                let doc = doc.unwrap();
                match s.mgr.completion(None, &doc, p.unwrap(), None).await {
                    Ok(r) => {
                        let base = |n: &str| n.split('(').next().unwrap_or(n).trim().to_owned();
                        let found = want
                            .iter()
                            .filter(|w| r.items.iter().any(|i| base(&i.label) == **w))
                            .count();
                        (
                            found == want.len(),
                            format!("{found}/{} of {} items", want.len(), r.items.len()),
                        )
                    }
                    Err(e) => (false, e.message),
                }
            }
            (Diagnostics, Clean) => {
                let doc = doc.unwrap();
                match s.mgr.diagnostics(&doc).await {
                    Ok(r) => {
                        let errors: Vec<String> = r
                            .diagnostics
                            .iter()
                            .filter(|d| d.severity == Some(Severity::Error))
                            .map(|d| d.message.chars().take(90).collect())
                            .collect();
                        (
                            errors.is_empty(),
                            format!("{} errors: {:?}", errors.len(), errors),
                        )
                    }
                    Err(e) => (false, e.message),
                }
            }
            _ => unreachable!("{}", c.id),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s1_mixed_cases() {
    let dir = scratch("intellij-s1");
    let root = dir.join("checkout-service");
    copy_dir(&fixture("checkout-service"), &root);
    let Some(s) = session("checkout-service", root.clone(), dir.join("data")).await else {
        return;
    };
    let f = Fixture { s: &s, root };
    for name in [
        "CheckoutService.java",
        "Order.java",
        "DiscountService.kt",
        "OrderLine.kt",
        "Money.kt",
        "AbstractDiscountRule.java",
        "SeasonalDiscountRule.kt",
        "PaymentGateway.java",
        "DiscountRule.kt",
        "PricingConfigTest.java",
        "PricingConfiguration.java",
        "CheckoutController.java",
    ] {
        s.open(&f.rel(name));
    }
    assert_eq!(CASES.len(), 36);
    let mut failed = Vec::new();
    for c in CASES {
        let t0 = Instant::now();
        let deadline = t0 + CASE;
        let (ok, what) = loop {
            let (ok, what) = f.run(c).await;
            if ok || Instant::now() >= deadline {
                break (ok, what);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        let mark = if ok { "PASS" } else { "FAIL" };
        s.log(&format!(
            "{mark} {:<48} {:>6} ms  {what}",
            c.id,
            t0.elapsed().as_millis()
        ));
        if !ok {
            failed.push(format!("{}: {what}", c.id));
        }
    }
    s.log(&format!(
        "S1 on the IntelliJ server: {}/{} cases",
        CASES.len() - failed.len(),
        CASES.len()
    ));
    assert!(failed.is_empty(), "failed cases:\n{}", failed.join("\n"));
}

// ---- one language per project ------------------------------------------------------

const POM_JAVA: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.acme</groupId>
  <artifactId>java-only</artifactId>
  <version>0.1.0</version>
  <properties>
    <maven.compiler.release>21</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
</project>
"#;

const GREETER: &str = "package com.acme;

public class Greeter {
    private final String name;

    public Greeter(String name) {
        this.name = name;
    }

    public String greeting() {
        return \"Hello, \" + name;
    }
}
";

const APP_JAVA: &str = "package com.acme;

import java.util.List;

public class App {
    public static void main(String[] args) {
        Greeter greeter = new Greeter(\"Coqo\");
        List<String> lines = List.of(greeter.greeting());
        System.out.println(lines.size());
    }
}
";

const POM_KOTLIN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.acme</groupId>
  <artifactId>kotlin-only</artifactId>
  <version>0.1.0</version>
  <properties>
    <kotlin.version>2.3.21</kotlin.version>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.jetbrains.kotlin</groupId>
      <artifactId>kotlin-stdlib</artifactId>
      <version>${kotlin.version}</version>
    </dependency>
  </dependencies>
  <build>
    <sourceDirectory>src/main/kotlin</sourceDirectory>
    <plugins>
      <plugin>
        <groupId>org.jetbrains.kotlin</groupId>
        <artifactId>kotlin-maven-plugin</artifactId>
        <version>${kotlin.version}</version>
        <configuration>
          <jvmTarget>21</jvmTarget>
        </configuration>
        <executions>
          <execution>
            <id>compile</id>
            <goals>
              <goal>compile</goal>
            </goals>
          </execution>
        </executions>
      </plugin>
    </plugins>
  </build>
</project>
"#;

const MONEY_KT: &str = "package com.acme

data class Money(val cents: Long) {
    operator fun plus(other: Money): Money = Money(cents + other.cents)

    fun format(): String = \"%d.%02d\".format(cents / 100, cents % 100)
}
";

const CART_KT: &str = "package com.acme

class Cart {
    private val items = mutableListOf<Money>()

    fun add(price: Money) {
        items.add(price)
    }

    fun total(): Money = items.fold(Money(0)) { sum, m -> sum + m }
}
";

fn write(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

fn errors(r: &coqo_protocol::methods::lsp::DiagnosticsResult) -> Vec<String> {
    r.diagnostics
        .iter()
        .filter(|d| d.severity == Some(Severity::Error))
        .map(|d| d.message.clone())
        .collect()
}

fn in_rel(locs: &[Location], rel: &str) -> bool {
    locs.iter()
        .any(|l| matches!(&l.target, Target::Workspace { path, .. } if path == rel))
}

/// Edit `rel` in the buffer with `bad` inserted before `anchor`: an error
/// shows, and goes once the edit is undone.
async fn an_error_comes_and_goes(s: &Session, root: &Path, rel: &str, anchor: &str, bad: &str) {
    let doc = s.doc(rel);
    let text = std::fs::read_to_string(root.join(rel)).unwrap();
    s.until(
        "diagnostics (clean)",
        || s.mgr.diagnostics(&doc),
        |r| r.as_ref().is_ok_and(|r| errors(r).is_empty()),
    )
    .await
    .unwrap();
    let off = text.find(anchor).unwrap();
    s.mgr
        .change_doc(WS, &root.join(rel), &[TextEdit::new(off..off, bad)], 1)
        .unwrap();
    s.until(
        "diagnostics (an error)",
        || s.mgr.diagnostics(&doc),
        |r| r.as_ref().is_ok_and(|r| !errors(r).is_empty()),
    )
    .await
    .unwrap();
    s.mgr
        .change_doc(
            WS,
            &root.join(rel),
            &[TextEdit::new(off..off + bad.len(), "")],
            2,
        )
        .unwrap();
    s.until(
        "diagnostics (clean again)",
        || s.mgr.diagnostics(&doc),
        |r| r.as_ref().is_ok_and(|r| errors(r).is_empty()),
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn java_only_project() {
    let dir = scratch("intellij-java");
    let root = dir.join("java-only");
    const GREETER_RS: &str = "src/main/java/com/acme/Greeter.java";
    const APP_RS: &str = "src/main/java/com/acme/App.java";
    write(
        &root,
        &[
            ("pom.xml", POM_JAVA),
            (GREETER_RS, GREETER),
            (APP_RS, APP_JAVA),
        ],
    );
    let Some(s) = session("java-only", root.clone(), dir.join("data")).await else {
        return;
    };
    let app = s.open(APP_RS);
    s.open(GREETER_RS);
    let (doc, greeter_doc) = (s.doc(APP_RS), s.doc(GREETER_RS));
    // Definition across files.
    let p = common::at(&app, "greeter.greeting()", 0, "greeter.".len());
    s.until(
        "definition",
        || s.mgr.definition(None, &doc, p),
        |r| r.as_ref().is_ok_and(|r| in_rel(&r.locations, GREETER_RS)),
    )
    .await
    .unwrap();
    // Into the JDK: a library class, as a virtual document with its text.
    let p = common::at(&app, "List.of", 0, 1);
    let jdk = s
        .until(
            "definition into the JDK",
            || s.mgr.definition(None, &doc, p),
            |r| {
                r.as_ref().is_ok_and(|r| {
                    r.locations.iter().any(|l| {
                        matches!(&l.target, Target::Virtual { .. } | Target::External { .. })
                    })
                })
            },
        )
        .await
        .unwrap();
    let l = &jdk.locations[0];
    if matches!(l.target, Target::Virtual { .. }) {
        let text = s
            .mgr
            .virtual_document(WS, intellij::ID, &l.uri)
            .await
            .unwrap();
        assert!(
            text.text.contains("interface List"),
            "{}",
            &text.text[..text.text.len().min(300)]
        );
    }
    // References from the declaration.
    let greeter = std::fs::read_to_string(root.join(GREETER_RS)).unwrap();
    let p = common::at(
        &greeter,
        "public String greeting()",
        0,
        "public String ".len(),
    );
    s.until(
        "references",
        || s.mgr.references(None, &greeter_doc, p, false),
        |r| r.as_ref().is_ok_and(|r| in_rel(&r.locations, APP_RS)),
    )
    .await
    .unwrap();
    // Completion on a receiver.
    let p = common::at(&app, "greeter.greeting()", 0, "greeter.".len());
    s.until(
        "completion",
        || s.mgr.completion(None, &doc, p, Some(".")),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.items.iter().any(|i| i.label.starts_with("greeting")))
        },
    )
    .await
    .unwrap();
    an_error_comes_and_goes(
        &s,
        &root,
        APP_RS,
        "        System.out",
        "        int broken = \"no\";\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kotlin_only_project() {
    let dir = scratch("intellij-kotlin");
    let root = dir.join("kotlin-only");
    const MONEY: &str = "src/main/kotlin/com/acme/Money.kt";
    const CART: &str = "src/main/kotlin/com/acme/Cart.kt";
    write(
        &root,
        &[("pom.xml", POM_KOTLIN), (MONEY, MONEY_KT), (CART, CART_KT)],
    );
    let Some(s) = session("kotlin-only", root.clone(), dir.join("data")).await else {
        return;
    };
    let cart = s.open(CART);
    let money = s.open(MONEY);
    let (doc, money_doc) = (s.doc(CART), s.doc(MONEY));
    // Definition across files: the operator `+` is `Money.plus`.
    let p = common::at(&cart, "Money(0)", 0, 0);
    s.until(
        "definition",
        || s.mgr.definition(None, &doc, p),
        |r| r.as_ref().is_ok_and(|r| in_rel(&r.locations, MONEY)),
    )
    .await
    .unwrap();
    // Into the standard library: `mutableListOf`, outside the project.
    let p = common::at(&cart, "mutableListOf", 0, 1);
    s.until(
        "definition into the standard library",
        || s.mgr.definition(None, &doc, p),
        |r| {
            r.as_ref().is_ok_and(|r| {
                r.locations
                    .iter()
                    .any(|l| !matches!(&l.target, Target::Workspace { .. }))
            })
        },
    )
    .await
    .unwrap();
    // References of a declaration.
    let p = common::at(&money, "operator fun plus", 0, "operator fun ".len());
    s.until(
        "references",
        || s.mgr.references(None, &money_doc, p, false),
        |r| r.as_ref().is_ok_and(|r| in_rel(&r.locations, CART)),
    )
    .await
    .unwrap();
    // Completion on a receiver.
    let p = common::at(&cart, "items.add(price)", 0, "items.".len());
    s.until(
        "completion",
        || s.mgr.completion(None, &doc, p, Some(".")),
        |r| {
            r.as_ref()
                .is_ok_and(|r| r.items.iter().any(|i| i.label.starts_with("add")))
        },
    )
    .await
    .unwrap();
    an_error_comes_and_goes(
        &s,
        &root,
        CART,
        "        items.add",
        "        val broken: Int = \"no\"\n",
    )
    .await;
}
