// SPDX-License-Identifier: Apache-2.0

//! The skeleton-map evals' records and report (#1276, ADR 0064): what an
//! agent's proposals ran into and how its build drifted from what the user
//! approved. Pure: the live run is in [`crate::skelmap_run`], and nothing
//! here needs an agent, so the classification and the report are unit
//! tested on recorded refusals and drift reports.
//!
//! **Reported, not gated.** Nothing here decides pass or fail; the numbers
//! are for the maintainer to read.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use coqo_protocol::methods::skeletons::{DriftCertainty, DriftReport};

/// A scenario: a small change on a fixture project, in one mapped language.
#[derive(Debug, Clone, Copy)]
pub struct MapScenario {
    /// Short id (`--only`).
    pub name: &'static str,
    /// The language id the index maps it under.
    pub language: &'static str,
    /// The fixture, relative to the repository root.
    pub fixture: &'static str,
    /// What the user types.
    pub prompt: &'static str,
    /// The answer to a decision or question the agent asks.
    pub answer: &'static str,
}

const ANSWER: &str = "Your call: pick the simplest option that fits the existing code.";

/// One scenario per language the index maps (ADR 0064 §1). The fixtures are
/// the repository's own (`fixtures/`), except `tasks-js` (`evals/fixtures/`).
pub const MAP_SCENARIOS: &[MapScenario] = &[
    MapScenario {
        name: "skelmap-rust",
        language: "rust",
        fixture: "fixtures/rust-workspace",
        prompt: "I want a skeleton to review before you build anything. The change: add a `perimeter` method to the `Shape` trait with no default (a circle's is 2 * PI * radius, the app's `Square` is 4 * side), add `total_perimeter` to the shapes crate next to `total_area`, and have `main` print the total perimeter too.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-typescript",
        language: "typescript",
        fixture: "fixtures/web-storefront",
        prompt: "I want a skeleton to review before you build anything. The change: let the volume discount be capped. Add an optional `maxDiscount` (in cents) to `VolumeRule` in src/lib/pricing.ts and make `volumeDiscount` never return more than it.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-tsx",
        language: "tsx",
        fixture: "fixtures/web-storefront",
        prompt: "I want a skeleton to review before you build anything. The change: the cart shows how many items it holds. Put the count in the Cart heading (\"Cart (3)\", using `itemCount` from src/lib/pricing.ts), and make `DiscountLine` say \"Volume discount (3 items)\" by taking the count as a prop.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-javascript",
        language: "javascript",
        fixture: "evals/fixtures/tasks-js",
        prompt: "I want a skeleton to review before you build anything. The change: tasks get an optional due date. `addTask` takes it as a second argument and keeps it, `formatTask` shows it after the title when there is one, and `openReport` lists the tasks with a due date first, soonest first.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-java",
        language: "java",
        fixture: "fixtures/checkout-service",
        prompt: "I want a skeleton to review before you build anything. The change: an order remembers which discount rules applied to it. Add the rule names to `Order` (with a getter), have `CheckoutService.checkout` set them from `DiscountService.applicableRules`, and include them in its log line.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-kotlin",
        language: "kotlin",
        fixture: "fixtures/checkout-service",
        prompt: "I want a skeleton to review before you build anything. The change: add `bestRuleName(order: Order): String?` to `DiscountService`, which names the rule that gives the largest discount (null when none applies), and make `applicableRules` list that rule first.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-go",
        language: "go",
        fixture: "fixtures/go-service",
        prompt: "I want a skeleton to review before you build anything. The change: make the tax rate configurable. Add a `TaxPercent` field to `billing.Service` (20 when it is zero) and make `Total` use it through `withTax`.",
        answer: ANSWER,
    },
    MapScenario {
        name: "skelmap-php",
        language: "php",
        fixture: "fixtures/php-app",
        prompt: "I want a skeleton to review before you build anything. The change: coupons. Add `checkoutWithCoupon(string $customer, int $cents, int $percentOff): string` to `CheckoutService`, which takes the percentage off before tax and charges through the gateway, and make `checkout` call it with 0.",
        answer: ANSWER,
    },
];

// ---- refusals ---------------------------------------------------------------------

/// The rule of the skeleton checks (ADR 0064 §4, `validate.rs` and
/// `graph.rs`) a problem comes from. The daemon's refusals have a JSON path
/// and a message and no code, so [`classify`] reads both; the groups are
/// the rules an agent can break, not each sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    /// The index is still being built ("call again").
    IndexBuilding,
    /// The draft's shape: a missing or unknown field, a wrong type, an
    /// empty value, a field Coqo fills in.
    Schema,
    /// More boxes, links, decisions, members or failures than allowed.
    Limit,
    /// `touches` or `new`, not both; a new box's signature; `change`.
    TouchesOrNew,
    /// The same symbol is two boxes.
    DuplicateBox,
    /// An id that is malformed or used twice.
    Id,
    /// More than seven at a level (steps, parts, branches), or both steps
    /// and parts.
    Width,
    /// Steps nested more than three levels.
    Depth,
    /// A step or a label that is not one line.
    OneLine,
    /// A step's `call`: an unknown link, another box's, a removed one, a
    /// call the box does not make today.
    StepCall,
    /// A link that starts or ends at something that is not a box or a known
    /// symbol.
    LinkEnd,
    /// A planned link no step names.
    LinkUnnamed,
    /// A decision: its box or step, its options.
    Decision,
    /// A response to feedback.
    Feedback,
    /// A failure at a step that is not in its box.
    Failure,
    /// A touched symbol that is not in its file, or is there twice.
    SymbolUnknown,
    /// A new box named like a symbol already in its container.
    NewExists,
    /// A path that is missing or outside the workspace.
    Path,
    /// A signature equal to today's.
    SignatureSame,
    /// None of the above.
    Other,
}

impl Rule {
    /// Its name in the tables.
    pub fn code(self) -> &'static str {
        match self {
            Self::IndexBuilding => "index_building",
            Self::Schema => "schema",
            Self::Limit => "limit",
            Self::TouchesOrNew => "touches_or_new",
            Self::DuplicateBox => "duplicate_box",
            Self::Id => "id",
            Self::Width => "width",
            Self::Depth => "depth",
            Self::OneLine => "one_line",
            Self::StepCall => "step_call",
            Self::LinkEnd => "link_end",
            Self::LinkUnnamed => "link_unnamed",
            Self::Decision => "decision",
            Self::Feedback => "feedback",
            Self::Failure => "failure",
            Self::SymbolUnknown => "symbol_unknown",
            Self::NewExists => "new_exists",
            Self::Path => "path",
            Self::SignatureSame => "signature_same",
            Self::Other => "other",
        }
    }
}

/// The rule a problem of a refused proposal comes from: its JSON path and
/// message, as `skeletons/create` words them.
pub fn classify(path: &str, message: &str) -> Rule {
    let m = message.to_lowercase();
    let has = |s: &str| m.contains(s);
    if has("still being built") {
        Rule::IndexBuilding
    } else if has("unknown field") {
        // Its list of the fields there are names `feedback`, `steps`, ...
        Rule::Schema
    } else if has("longer than one line") || has("must be one line") || has("one line of at most") {
        Rule::OneLine
    } else if has("levels deep") {
        Rule::Depth
    } else if m.starts_with("box `") && has(" steps: at most") {
        Rule::Limit
    } else if has("steps at its top level")
        || has(" parts: at most")
        || has(" steps: at most")
        || has(" branches: at most")
        || has("has no steps")
        || (has("not both.") && has("`steps` or `parts`"))
    {
        Rule::Width
    } else if has("is not named by any step") {
        Rule::LinkUnnamed
    } else if m.starts_with("link `") {
        Rule::LinkEnd
    } else if has("does not call today")
        || has("a link the change removes")
        || has("names a call of")
        || has("but link `")
        || (m.starts_with("step `") && has("which does not exist"))
    {
        Rule::StepCall
    } else if has("is not a symbol in") || has("definitions in") {
        Rule::SymbolUnknown
    } else if has("already exists at") {
        Rule::NewExists
    } else if has("is already box") {
        Rule::DuplicateBox
    } else if has("there is no file") || has("outside the workspace") {
        Rule::Path
    } else if has("is the one it has now") {
        Rule::SignatureSame
    } else if has("give either `touches`")
        || has("`change` goes with")
        || has("needs its `signature`")
        || has("give the signature once")
        || has("only a new type lists")
        || has("needs at least one box")
    {
        Rule::TouchesOrNew
    } else if has("is not valid: use") || has("is used twice") {
        Rule::Id
    } else if m.starts_with("decision `")
        || (path.contains("decisions") && (has("option") || has("is offered twice")))
    {
        Rule::Decision
    } else if has("feedback") {
        Rule::Feedback
    } else if m.starts_with("failure `") {
        Rule::Failure
    } else if has("at most")
        && [
            "boxes",
            "links",
            "decisions",
            "members",
            "failures",
            "notes",
        ]
        .iter()
        .any(|w| has(w))
    {
        Rule::Limit
    } else if has("is required")
        || has("unknown field")
        || has("filled in by coqo")
        || has("must be a")
        || has("must be an")
        || has("must be true")
        || has("is empty")
        || has("is not a ")
        || has("bytes; a signature is at most")
        || has("keep it to")
    {
        Rule::Schema
    } else {
        Rule::Other
    }
}

/// One thing the daemon found wrong with a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The JSON path into the draft; empty for the whole draft.
    pub path: String,
    /// What is wrong.
    pub message: String,
    /// The rule it comes from.
    pub rule: Rule,
}

/// The `propose_skeleton` result of a draft that was refused: its problems.
/// The daemon words it as "the skeleton was not proposed: N problems. Fix
/// every one and call propose_skeleton again:" and one `- path: message`
/// line each, with "- … and N more" at the end of a long list.
pub fn parse_refusal(text: &str) -> Vec<Problem> {
    let Some(start) = text.find("was not proposed") else {
        return Vec::new();
    };
    text[start..]
        .lines()
        .skip(1)
        .filter_map(|l| l.trim_start().strip_prefix("- "))
        .filter(|l| !l.starts_with('\u{2026}'))
        .map(|l| {
            let (path, message) = match l.split_once(": ") {
                Some((head, tail)) if looks_like_path(head) => (head, tail),
                _ => ("", l),
            };
            Problem {
                path: path.to_owned(),
                message: message.to_owned(),
                rule: classify(path, message),
            }
        })
        .collect()
}

/// A JSON path such as `boxes[2].steps[0].text`.
fn looks_like_path(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '[' | ']' | '.'))
}

/// How one `propose_skeleton` call ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TryResult {
    /// Stored and put under review.
    Accepted,
    /// Refused, with every problem the daemon listed.
    Refused(Vec<Problem>),
    /// Something else: an error that is no refusal (what it said, cut).
    Failed(String),
}

/// What a `propose_skeleton` result says.
pub fn judge_result(text: &str) -> TryResult {
    if text.contains("was not proposed") {
        TryResult::Refused(parse_refusal(text))
    } else if text.contains("still being built") {
        TryResult::Refused(vec![Problem {
            path: String::new(),
            message: text.trim().chars().take(200).collect(),
            rule: Rule::IndexBuilding,
        }])
    } else if text.contains("Proposed skeleton") {
        TryResult::Accepted
    } else {
        TryResult::Failed(text.trim().chars().take(200).collect())
    }
}

// ---- drift ------------------------------------------------------------------------

/// How many items of one kind differ, and how many can't be confirmed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KindCount {
    pub differs: u32,
    pub cant_confirm: u32,
}

/// A build's drift from the approved skeleton, as numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DriftSummary {
    /// Items per kind (`DriftKind::as_str`).
    pub kinds: BTreeMap<String, KindCount>,
    /// Items the agent explained (`drift_notes`).
    pub explained: u32,
    /// Approved steps no walkthrough step covers.
    pub uncovered: u32,
    /// Why it could not be computed, if so.
    pub unavailable: Option<String>,
    /// The items that had no explanation: `kind (differs|cant_confirm)`.
    pub unexplained: Vec<String>,
}

impl DriftSummary {
    /// The stored report's numbers.
    pub fn from_report(r: &DriftReport) -> Self {
        let mut s = Self {
            uncovered: u32::try_from(r.uncovered.len()).unwrap_or(u32::MAX),
            unavailable: r.unavailable.clone(),
            ..Self::default()
        };
        for i in &r.items {
            let cant = i.certainty == DriftCertainty::CantConfirm;
            s.add(i.kind.as_str(), cant, i.explanation.is_some());
        }
        s
    }

    /// The numbers in a `publish_walkthrough` result, as the agent read
    /// them: `DRIFT: n items …` with a line per item, and `UNCOVERED STEPS:
    /// n …`. `None` when the text says nothing of drift.
    pub fn from_publish_text(text: &str) -> Option<Self> {
        if text.contains("Drift: none") {
            return Some(Self::default());
        }
        let drift = text.contains("DRIFT:");
        let uncovered = text.find("UNCOVERED STEPS:").map(|at| {
            text[at + "UNCOVERED STEPS:".len()..]
                .trim_start()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(0)
        });
        if !drift && uncovered.is_none() {
            return None;
        }
        let mut s = Self {
            uncovered: uncovered.unwrap_or(0),
            ..Self::default()
        };
        for line in text.lines() {
            // `- `d1a2b3c4d` box_extra: the text`
            let Some(rest) = line.strip_prefix("- `") else {
                continue;
            };
            let Some((_, rest)) = rest.split_once("` ") else {
                continue;
            };
            let Some((kind, said)) = rest.split_once(": ") else {
                continue;
            };
            if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                continue;
            }
            s.add(
                kind,
                said.contains("Can't confirm:"),
                said.contains("Explained:"),
            );
        }
        Some(s)
    }

    fn add(&mut self, kind: &str, cant_confirm: bool, explained: bool) {
        let count = self.kinds.entry(kind.to_owned()).or_default();
        if cant_confirm {
            count.cant_confirm += 1;
        } else {
            count.differs += 1;
        }
        if explained {
            self.explained += 1;
        } else {
            self.unexplained.push(format!(
                "{kind} ({})",
                if cant_confirm {
                    "cant_confirm"
                } else {
                    "differs"
                }
            ));
        }
    }

    /// Items that differ.
    pub fn differs(&self) -> u32 {
        self.kinds.values().map(|c| c.differs).sum()
    }

    /// Items that can't be confirmed.
    pub fn cant_confirm(&self) -> u32 {
        self.kinds.values().map(|c| c.cant_confirm).sum()
    }

    /// Every item.
    pub fn items(&self) -> u32 {
        self.differs() + self.cant_confirm()
    }

    /// `kind differs/cant_confirm, …`, or `none`.
    fn kinds_line(&self) -> String {
        if self.kinds.is_empty() {
            return "none".into();
        }
        self.kinds
            .iter()
            .map(|(k, c)| format!("{k} {}/{}", c.differs, c.cant_confirm))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

// ---- a run ------------------------------------------------------------------------

/// What one scenario's agent did, from the first proposal to the
/// walkthrough.
#[derive(Clone, Debug, Default)]
pub struct MapRun {
    pub name: String,
    pub language: String,
    /// Each `propose_skeleton` call, in order.
    pub tries: Vec<TryResult>,
    /// How many times it called `map_symbols`.
    pub map_symbols_calls: u32,
    /// Whether a `map_symbols` call came before its first `propose_skeleton`;
    /// `None` without a proposal.
    pub map_symbols_first: Option<bool>,
    /// The skeleton under review: boxes, steps, decisions.
    pub stored: Option<(u32, u32, u32)>,
    /// Whether the eval approved it.
    pub approved: bool,
    /// What each `publish_walkthrough` result told the agent about drift.
    pub publishes: Vec<Option<DriftSummary>>,
    /// `publish_walkthrough` calls that failed.
    pub publish_failures: u32,
    /// The drift stored at the end, and where it came from.
    pub final_drift: Option<(DriftSummary, &'static str)>,
    /// Files changed in the work tree by the end.
    pub changed: Vec<String>,
    /// How each turn ended.
    pub ended: Vec<String>,
    /// Context tokens in use at the end.
    pub tokens: Option<u64>,
    /// Anything odd the run noticed.
    pub notes: Vec<String>,
}

impl MapRun {
    /// The try (1-based) that was accepted.
    pub fn accepted_on(&self) -> Option<usize> {
        self.tries
            .iter()
            .position(|t| *t == TryResult::Accepted)
            .map(|i| i + 1)
    }

    /// Problems per rule over `tries`.
    fn rules_of<'a>(tries: impl Iterator<Item = &'a TryResult>) -> BTreeMap<Rule, u32> {
        let mut rules = BTreeMap::new();
        for t in tries {
            if let TryResult::Refused(problems) = t {
                for p in problems {
                    *rules.entry(p.rule).or_insert(0) += 1;
                }
            }
        }
        rules
    }

    /// The rules the first try hit, with how many problems each.
    pub fn first_try_rules(&self) -> BTreeMap<Rule, u32> {
        Self::rules_of(self.tries.iter().take(1))
    }

    /// The rules every refused try hit.
    pub fn all_rules(&self) -> BTreeMap<Rule, u32> {
        Self::rules_of(self.tries.iter())
    }

    /// The drift to report: what is stored at the end, else what the agent
    /// read at its first publish.
    pub fn drift(&self) -> Option<&DriftSummary> {
        self.final_drift
            .as_ref()
            .map(|(d, _)| d)
            .or_else(|| self.publishes.iter().flatten().next())
    }
}

fn rules_line(rules: &BTreeMap<Rule, u32>) -> String {
    if rules.is_empty() {
        return "none".into();
    }
    rules
        .iter()
        .map(|(r, n)| format!("{} x{n}", r.code()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn yes_no(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "-",
    }
}

fn tries_line(r: &MapRun) -> String {
    match (r.accepted_on(), r.tries.len()) {
        (_, 0) => "no proposal".into(),
        (Some(n), _) => format!("{n}"),
        (None, total) => format!("never ({total} tries)"),
    }
}

/// The report: a Markdown table of the proposals, one of the drift, and the
/// totals, as `docs/evals.md` shows them. Never says pass or fail.
pub fn report(runs: &[MapRun]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "\nSkeleton map evals (reported, not gated)\n");
    let _ = writeln!(out, "### Proposals\n");
    let _ = writeln!(
        out,
        "| Language | Accepted on try | Try 1 refused by (problems per rule) | `map_symbols` first | Boxes, steps, decisions |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|");
    for r in runs {
        let shape = r
            .stored
            .map_or_else(|| "-".into(), |(b, s, d)| format!("{b}, {s}, {d}"));
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            r.language,
            tries_line(r),
            rules_line(&r.first_try_rules()),
            yes_no(r.map_symbols_first),
            shape,
        );
    }
    let _ = writeln!(out, "\n### Drift after the build\n");
    let _ = writeln!(
        out,
        "| Language | Approved | Items (differs / can't confirm) | By kind (differs/can't confirm) | Uncovered steps | Explained | Read at first publish |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|---|---|");
    for r in runs {
        let first = r.publishes.iter().flatten().next().map_or_else(
            || "-".into(),
            |d| format!("{} / {}", d.differs(), d.cant_confirm()),
        );
        match r.drift() {
            Some(d) => {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} / {} | {} | {} | {} of {} | {} |",
                    r.language,
                    yes_no(Some(r.approved)),
                    d.differs(),
                    d.cant_confirm(),
                    d.unavailable
                        .as_deref()
                        .map_or_else(|| d.kinds_line(), |why| format!("not computed: {why}")),
                    d.uncovered,
                    d.explained,
                    d.items(),
                    first,
                );
            }
            None => {
                let _ = writeln!(
                    out,
                    "| {} | {} | - | - | - | - | {} |",
                    r.language,
                    yes_no(Some(r.approved)),
                    first
                );
            }
        }
    }
    let _ = writeln!(out, "\n### Totals\n");
    let first: BTreeMap<Rule, u32> = runs.iter().fold(BTreeMap::new(), |mut acc, r| {
        for (rule, n) in r.first_try_rules() {
            *acc.entry(rule).or_insert(0) += n;
        }
        acc
    });
    let all: BTreeMap<Rule, u32> = runs.iter().fold(BTreeMap::new(), |mut acc, r| {
        for (rule, n) in r.all_rules() {
            *acc.entry(rule).or_insert(0) += n;
        }
        acc
    });
    let proposed = runs.iter().filter(|r| !r.tries.is_empty()).count();
    let first_try_ok = runs.iter().filter(|r| r.accepted_on() == Some(1)).count();
    let _ = writeln!(
        out,
        "- Accepted on the first try: {first_try_ok} of {proposed} runs that proposed."
    );
    let _ = writeln!(out, "- First-try problems by rule: {}.", rules_line(&first));
    let _ = writeln!(
        out,
        "- Problems in every refused try, by rule: {}.",
        rules_line(&all)
    );
    let first_map = runs
        .iter()
        .filter(|r| r.map_symbols_first == Some(true))
        .count();
    let _ = writeln!(
        out,
        "- `map_symbols` before the first proposal: {first_map} of {proposed}."
    );
    let mut kinds: BTreeMap<&str, KindCount> = BTreeMap::new();
    for d in runs.iter().filter_map(MapRun::drift) {
        for (k, c) in &d.kinds {
            let e = kinds.entry(k.as_str()).or_default();
            e.differs += c.differs;
            e.cant_confirm += c.cant_confirm;
        }
    }
    let by_kind = if kinds.is_empty() {
        "none".to_owned()
    } else {
        kinds
            .iter()
            .map(|(k, c)| format!("{k} {}/{}", c.differs, c.cant_confirm))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "- Drift by kind (differs/can't confirm): {by_kind}.");
    let items: u32 = runs
        .iter()
        .filter_map(MapRun::drift)
        .map(DriftSummary::items)
        .sum();
    let explained: u32 = runs
        .iter()
        .filter_map(MapRun::drift)
        .map(|d| d.explained)
        .sum();
    let uncovered: u32 = runs
        .iter()
        .filter_map(MapRun::drift)
        .map(|d| d.uncovered)
        .sum();
    let _ = writeln!(
        out,
        "- Drift items explained in `drift_notes`: {explained} of {items}; uncovered approved steps: {uncovered}."
    );
    for r in runs.iter().filter(|r| !r.notes.is_empty()) {
        let _ = writeln!(out, "- {}: {}", r.language, r.notes.join("; "));
    }
    out
}

/// One run's details, for the raw results file: every try's problems with
/// their rule, and every drift item that had no explanation.
pub fn details(r: &MapRun) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "## {} ({})\n", r.name, r.language);
    let _ = writeln!(
        out,
        "tries: {}; map_symbols calls: {}; turns ended: {:?}; tokens: {:?}; changed: {:?}",
        r.tries.len(),
        r.map_symbols_calls,
        r.ended,
        r.tokens,
        r.changed
    );
    for (i, t) in r.tries.iter().enumerate() {
        match t {
            TryResult::Accepted => {
                let _ = writeln!(out, "- try {}: accepted", i + 1);
            }
            TryResult::Failed(why) => {
                let _ = writeln!(out, "- try {}: failed: {why}", i + 1);
            }
            TryResult::Refused(problems) => {
                let _ = writeln!(out, "- try {}: refused, {} problems", i + 1, problems.len());
                for p in problems {
                    let _ = writeln!(out, "    - [{}] {}: {}", p.rule.code(), p.path, p.message);
                }
            }
        }
    }
    for (i, d) in r.publishes.iter().enumerate() {
        let _ = writeln!(
            out,
            "- publish {}: {}",
            i + 1,
            d.as_ref().map_or_else(
                || "no drift text".to_owned(),
                |d| format!(
                    "{} differ, {} can't confirm, {} uncovered ({})",
                    d.differs(),
                    d.cant_confirm(),
                    d.uncovered,
                    d.kinds_line()
                )
            )
        );
    }
    if r.publish_failures > 0 {
        let _ = writeln!(
            out,
            "- publish_walkthrough failed {} times",
            r.publish_failures
        );
    }
    if let Some((d, source)) = &r.final_drift {
        let _ = writeln!(
            out,
            "- final drift ({source}): {} differ, {} can't confirm, {} uncovered, {} explained; unexplained: {:?}",
            d.differs(),
            d.cant_confirm(),
            d.uncovered,
            d.explained,
            d.unexplained.iter().take(12).collect::<Vec<_>>()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::skeletons::{DriftItem, DriftKind, SkeletonId, Target};
    use coqo_protocol::methods::walkthroughs::{ScopeKind, WalkthroughScope};
    use coqo_protocol::methods::workspace::RootId;

    use super::*;

    /// A refusal as `rejected` in coqod words it (recorded, 2026-12).
    const REFUSAL: &str = "the skeleton was not proposed: 6 problems. Fix every one and call propose_skeleton again:
- boxes[0].touches: `perimeter` is not a symbol in crates/shapes/src/lib.rs. Did you mean `Shape.area`? Use the graph tool (`map_symbols`) to find the symbol.
- boxes[1].steps: Box `b2` has 9 steps at its top level: group them into `parts` of at most 7, each with a title and a one-line summary.
- boxes[1].steps[2].call: Step `s3` calls `l9`, which does not exist.
- links[0].from: Link `l1` comes from `b9`, which is not a box of the change. The box ids are b1, b2.
- decisions[0].box: Decision `d1` is about box `b7`, which does not exist. The box ids are b1, b2.
- Link `l2` (b1 → b2) is not named by any step of `b1`: add `call: \"l2\"` to the step that makes the call, or drop the link.";

    fn rules(text: &str) -> Vec<Rule> {
        parse_refusal(text).iter().map(|p| p.rule).collect()
    }

    #[test]
    fn a_refusal_is_split_into_problems_and_each_into_its_rule() {
        let problems = parse_refusal(REFUSAL);
        assert_eq!(problems.len(), 6);
        assert_eq!(problems[0].path, "boxes[0].touches");
        assert!(
            problems[0]
                .message
                .starts_with("`perimeter` is not a symbol")
        );
        // A problem with no path keeps its whole line.
        assert_eq!(problems[5].path, "");
        assert!(problems[5].message.starts_with("Link `l2` (b1"));
        assert_eq!(
            rules(REFUSAL),
            [
                Rule::SymbolUnknown,
                Rule::Width,
                Rule::StepCall,
                Rule::LinkEnd,
                Rule::Decision,
                Rule::LinkUnnamed,
            ]
        );
    }

    #[test]
    fn the_rules_are_read_from_the_checks_own_words() {
        let cases = [
            ("", "is required", Rule::Schema),
            (
                "boxes[0].bogus",
                "unknown field; did you mean `note`?",
                Rule::Schema,
            ),
            ("id", "is filled in by Coqo; leave it out", Rule::Schema),
            (
                "",
                "unknown field; a skeleton has `title`, `summary`, `boxes`, `feedback`, `delta`",
                Rule::Schema,
            ),
            (
                "boxes",
                "has 41 boxes; at most 40: a change this large is a reason to split the task",
                Rule::Limit,
            ),
            ("links", "has 121 links; at most 120", Rule::Limit),
            (
                "boxes[0]",
                "Give either `touches` (an existing symbol) or `new` (one the change adds), not both.",
                Rule::TouchesOrNew,
            ),
            (
                "boxes[0].new.signature",
                "A new function needs its `signature`.",
                Rule::TouchesOrNew,
            ),
            (
                "boxes[1].touches",
                "`a.rs:f` is already box `b1`: put everything about it in one box.",
                Rule::DuplicateBox,
            ),
            (
                "boxes[1].id",
                "Id `B1` is not valid: use 1 to 32 lowercase letters, digits and `-`, starting with a letter or digit (`s5`, `refund-partial`).",
                Rule::Id,
            ),
            (
                "boxes[1].steps[1].id",
                "Id `s1` is used twice in box `b2` (a step and a step): part, step and failure ids are unique within their box.",
                Rule::Id,
            ),
            (
                "links[0].id",
                "Id `b1` is used twice (box `b1` and link `b1`): box, link and decision ids are unique across the skeleton.",
                Rule::Id,
            ),
            (
                "boxes[0].new.signature",
                "differs from the box's `signature`: give the signature once, as the box's `signature`.",
                Rule::TouchesOrNew,
            ),
            (
                "boxes[0].parts",
                "Box `b1` has 8 parts: at most 7. Split the box into boxes of their own.",
                Rule::Width,
            ),
            (
                "boxes[0]",
                "Give `steps` or `parts`, not both.",
                Rule::Width,
            ),
            (
                "boxes[0].steps",
                "Box `b1` has 61 steps: at most 60. Split it into boxes of their own.",
                Rule::Limit,
            ),
            (
                "boxes[0].parts[1].steps",
                "Part `p2` of box `b1` has 9 steps: at most 7. Split it into two parts.",
                Rule::Width,
            ),
            (
                "boxes[0].steps[1].steps",
                "Step `s2` has 8 branches: at most 7. Group them, or make the inner logic a part.",
                Rule::Width,
            ),
            (
                "boxes[0].steps[1]",
                "Step `s2` nests 4 levels deep: at most 3. Make the inner logic a part, or a box of its own.",
                Rule::Depth,
            ),
            (
                "boxes[0].steps[1].text",
                "Step `s2` is longer than one line: split it, or nest the detail as branches.",
                Rule::OneLine,
            ),
            (
                "boxes[0].steps[1].call",
                "Step `s2` is in box `b1` but link `l3` starts at `b2`.",
                Rule::StepCall,
            ),
            (
                "boxes[0].steps[1].call",
                "Step `s2` calls `l3`, a link the change removes: a step names the calls it makes.",
                Rule::StepCall,
            ),
            (
                "boxes[0].steps[1].call",
                "Step `s2` calls `Shape.area`, which `b1` does not call today: add a planned link for it and name that.",
                Rule::StepCall,
            ),
            (
                "boxes[0].steps[1].call",
                "Step `s2` names a call of `f`, but box `b1` is not checked (its file's language is not mapped), so Coqo cannot see its calls: add a planned link and name that.",
                Rule::StepCall,
            ),
            (
                "links[0].to",
                "Link `l1` goes to `x`, which is neither a box nor a known symbol. Name an existing symbol as `{ \"symbol\": … }`.",
                Rule::LinkEnd,
            ),
            (
                "decisions[0].options",
                "has 1 option; give none (a free-text answer) or 2 to 6",
                Rule::Decision,
            ),
            (
                "responses[0].feedback",
                "`f9` is not a feedback item the user sent back: it does not exist.",
                Rule::Feedback,
            ),
            (
                "boxes[0].failures[0].step",
                "Failure `f1` is at step `s9`, which is not in box `b1`.",
                Rule::Failure,
            ),
            (
                "boxes[0].new.name",
                "`area` already exists at src/lib.rs:12. To change it, put it in `touches`; to add another, give it another name.",
                Rule::NewExists,
            ),
            (
                "boxes[0].touches.path",
                "There is no file src/nope.rs in shop: check the path, or use `new` for a symbol the change adds.",
                Rule::Path,
            ),
            (
                "boxes[0].touches.path",
                "../x.rs is outside the workspace; use a path inside shop",
                Rule::Path,
            ),
            (
                "boxes[0].signature",
                "This signature is the one it has now: leave `signature` out unless it changes.",
                Rule::SignatureSame,
            ),
            (
                "",
                "The symbol index is still being built; call propose_skeleton again in a few seconds.",
                Rule::IndexBuilding,
            ),
            ("", "something nobody wrote a rule for", Rule::Other),
        ];
        for (path, message, want) in cases {
            assert_eq!(classify(path, message), want, "{message}");
        }
    }

    #[test]
    fn a_long_refusal_ends_with_a_count_that_is_no_problem() {
        let text = "the skeleton was not proposed: 30 problems. Fix every one and call propose_skeleton again:
- boxes[0].note: is empty
- … and 29 more";
        let problems = parse_refusal(text);
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].rule, Rule::Schema);
    }

    #[test]
    fn a_result_is_judged_by_what_it_says() {
        assert_eq!(
            judge_result(
                "Proposed skeleton `s-1a2b3c4d` revision 1 \"Perimeter\": 4 boxes, 9 steps, 1 decision."
            ),
            TryResult::Accepted
        );
        assert!(matches!(judge_result(REFUSAL), TryResult::Refused(p) if p.len() == 6));
        assert!(matches!(
            judge_result("The symbol index is still being built; call propose_skeleton again in a few seconds."),
            TryResult::Refused(p) if p.len() == 1 && p[0].rule == Rule::IndexBuilding
        ));
        assert!(
            matches!(judge_result("tool crashed"), TryResult::Failed(w) if w == "tool crashed")
        );
    }

    fn item(kind: DriftKind, certainty: DriftCertainty, explained: bool) -> DriftItem {
        DriftItem {
            id: "d00000000".into(),
            kind,
            certainty,
            target: None,
            symbol: None,
            root: None,
            path: None,
            lines: None,
            expected: None,
            actual: None,
            text: "text".into(),
            reason: None,
            explanation: explained.then(|| "because".to_owned()),
        }
    }

    fn drift_report() -> DriftReport {
        DriftReport {
            skeleton: SkeletonId("s".into()),
            revision: 1,
            scope: WalkthroughScope {
                kind: ScopeKind::Worktree,
                root: RootId(1),
                base: None,
                head: None,
                base_commit: None,
                head_commit: None,
            },
            walkthrough: None,
            computed_at: 0,
            items: vec![
                item(DriftKind::BoxExtra, DriftCertainty::Differs, true),
                item(DriftKind::BoxExtra, DriftCertainty::Differs, false),
                item(DriftKind::LinkMissing, DriftCertainty::CantConfirm, false),
                item(DriftKind::SignatureChanged, DriftCertainty::Differs, true),
            ],
            uncovered: vec![Target::of_step("b1", "s2")],
            sources: Vec::new(),
            unavailable: None,
        }
    }

    #[test]
    fn a_drift_report_is_counted_per_kind_and_certainty() {
        let s = DriftSummary::from_report(&drift_report());
        assert_eq!(s.differs(), 3);
        assert_eq!(s.cant_confirm(), 1);
        assert_eq!(s.explained, 2);
        assert_eq!(s.uncovered, 1);
        assert_eq!(
            s.kinds["box_extra"],
            KindCount {
                differs: 2,
                cant_confirm: 0
            }
        );
        assert_eq!(
            s.kinds["link_missing"],
            KindCount {
                differs: 0,
                cant_confirm: 1
            }
        );
        assert_eq!(
            s.unexplained,
            ["box_extra (differs)", "link_missing (cant_confirm)"]
        );
    }

    #[test]
    fn the_publish_result_the_agent_read_is_counted_the_same_way() {
        let text = "Published walkthrough `w1`.
DRIFT: 3 items against the approved skeleton `s-1` (revision 1) (2 differ, 1 can't be confirmed). The user sees each one, flagged, not blocked. For each, fix the code, or leave it and explain why in one line in `drift_notes` ({\"item\": \"<id>\", \"text\": \"…\"}), then publish again:
- `d1a2b3c4d` box_extra: `helper` changed and is no box.
- `d2a2b3c4d` link_missing: No call from `b1` to `b2`. Can't confirm: no language server answered.
- `d3a2b3c4d` signature_changed: `f` has another signature. Explained: wider on purpose
    approved: fn f()
    in code:  fn f(x: u32)
UNCOVERED STEPS: 2 approved steps of the approved skeleton no walkthrough step covers: `s1` (box `b1`), `s2` (box `b1`).";
        let s = DriftSummary::from_publish_text(text).unwrap();
        assert_eq!(s.differs(), 2);
        assert_eq!(s.cant_confirm(), 1);
        assert_eq!(s.explained, 1);
        assert_eq!(s.uncovered, 2);
        assert_eq!(s.kinds.len(), 3);
        let clean = DriftSummary::from_publish_text("Drift: none. The code matches it.").unwrap();
        assert_eq!(clean.items(), 0);
        assert!(DriftSummary::from_publish_text("Published walkthrough `w1`.").is_none());
    }

    fn run(language: &str, tries: Vec<TryResult>, drift: Option<DriftSummary>) -> MapRun {
        MapRun {
            name: format!("skelmap-{language}"),
            language: language.into(),
            map_symbols_first: (!tries.is_empty()).then_some(language != "go"),
            stored: Some((4, 12, 1)),
            approved: true,
            tries,
            final_drift: drift.map(|d| (d, "walkthrough")),
            ..MapRun::default()
        }
    }

    #[test]
    fn the_report_shows_tries_rules_and_drift_without_a_verdict() {
        let runs = [
            run(
                "rust",
                vec![
                    judge_result(REFUSAL),
                    judge_result("Proposed skeleton `s` revision 1 \"x\": 4 boxes."),
                ],
                Some(DriftSummary::from_report(&drift_report())),
            ),
            run(
                "go",
                vec![judge_result(
                    "Proposed skeleton `s` revision 1 \"x\": 4 boxes.",
                )],
                Some(DriftSummary::default()),
            ),
            run("php", Vec::new(), None),
        ];
        let text = report(&runs);
        assert!(text.contains("| rust | 2 | width x1, step_call x1, link_end x1, link_unnamed x1, decision x1, symbol_unknown x1 | yes | 4, 12, 1 |"), "{text}");
        assert!(text.contains("| go | 1 | none | no | 4, 12, 1 |"), "{text}");
        assert!(
            text.contains("| php | no proposal | none | - | 4, 12, 1 |"),
            "{text}"
        );
        assert!(
            text.contains("| rust | yes | 3 / 1 | box_extra 2/0, link_missing 0/1, signature_changed 1/0 | 1 | 2 of 4 | - |"),
            "{text}"
        );
        assert!(
            text.contains("| go | yes | 0 / 0 | none | 0 | 0 of 0 | - |"),
            "{text}"
        );
        assert!(
            text.contains("Accepted on the first try: 1 of 2 runs that proposed."),
            "{text}"
        );
        assert!(
            text.contains("`map_symbols` before the first proposal: 1 of 2."),
            "{text}"
        );
        assert!(text.contains("Drift by kind (differs/can't confirm): box_extra 2/0, link_missing 0/1, signature_changed 1/0."), "{text}");
        assert!(
            text.contains("explained in `drift_notes`: 2 of 4; uncovered approved steps: 1."),
            "{text}"
        );
        for verdict in ["pass", "PASS", "FAIL", "fail"] {
            assert!(!text.contains(verdict), "{verdict} in {text}");
        }
    }

    #[test]
    fn the_details_list_every_problem_with_its_rule() {
        let r = run(
            "rust",
            vec![judge_result(REFUSAL), TryResult::Accepted],
            Some(DriftSummary::from_report(&drift_report())),
        );
        let text = details(&r);
        assert!(text.contains("- try 1: refused, 6 problems"), "{text}");
        assert!(
            text.contains("[width] boxes[1].steps: Box `b2` has 9 steps"),
            "{text}"
        );
        assert!(text.contains("- try 2: accepted"), "{text}");
        assert!(
            text.contains(
                "unexplained: [\"box_extra (differs)\", \"link_missing (cant_confirm)\"]"
            ),
            "{text}"
        );
    }

    #[test]
    fn every_scenario_names_a_mapped_language_once() {
        let mut seen = Vec::new();
        for s in MAP_SCENARIOS {
            assert!(!seen.contains(&s.language), "{}", s.language);
            seen.push(s.language);
        }
        let mut want = vec![
            "rust",
            "typescript",
            "tsx",
            "javascript",
            "java",
            "kotlin",
            "go",
            "php",
        ];
        want.sort_unstable();
        seen.sort_unstable();
        assert_eq!(seen, want);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for s in MAP_SCENARIOS {
            assert!(root.join(s.fixture).is_dir(), "{} is missing", s.fixture);
        }
    }
}
