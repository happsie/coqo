// SPDX-License-Identifier: Apache-2.0

//! The scenarios and their checks. Each runs one short prompt on a fresh
//! copy of a fixture project (`evals/fixtures/`), optionally with a change
//! applied (`evals/changes/`), and checks which Coqo tools the agent called.

use coqo_protocol::methods::agents::{ToolGroup, ToolKind, ToolUse};
use coqo_protocol::methods::walkthroughs::{StepAnchor, Walkthrough};

/// Lines of a file: path relative to the root, first and last line
/// (1-based, inclusive).
pub type Span = (String, u32, u32);

/// A file tab the simulated editor shows, with an optional selection.
#[derive(Debug, Clone, Copy)]
pub struct Tab {
    /// Path relative to the fixture root.
    pub path: &'static str,
    /// Selected lines, 1-based, inclusive.
    pub selection: Option<(u32, u32)>,
}

/// One scenario.
#[derive(Debug, Clone, Copy)]
pub struct Scenario {
    /// Short id (`--only`).
    pub name: &'static str,
    /// The fixture under `evals/fixtures/`.
    pub fixture: &'static str,
    /// A patch under `evals/changes/`: the fixture copy becomes a git
    /// repository with one commit, and the patch is applied on top,
    /// uncommitted (the change the agent is asked about).
    pub change: Option<&'static str>,
    /// The editor's tabs, the first active; empty for no editor context.
    pub tabs: &'static [Tab],
    /// The session's starting mode (`plan`, as `skeleton.mode = always`
    /// starts one); `None` for the provider's default.
    pub mode: Option<&'static str>,
    /// Review comments on the `change` (#95): with any, the scenario adds
    /// them to the pending review of the unstaged diff and sends that
    /// (`review/send`) instead of typing `prompt`.
    pub review: &'static [ReviewComment],
    /// A Home scenario (ADR 0057, #994): the chat is in Home, over these
    /// projects, instead of in a copy of `fixture`.
    pub home: Option<Home>,
    /// What the user types.
    pub prompt: &'static str,
    /// The answer to any question the agent asks.
    pub answer: &'static str,
    /// What it expects, for the table.
    pub expects: &'static str,
    /// Whether the run passed.
    pub check: fn(&Outcome) -> bool,
}

/// A Home scenario's setup (ADR 0057, #994). The chat is in Home, the
/// orchestrator's workspace, and the eval first forgets every other
/// workspace, so `list_projects` shows only this scenario's projects.
#[derive(Debug, Clone, Copy)]
pub struct Home {
    /// Fixtures opened as projects, each copied to a folder of its name
    /// and made a git repository with one commit on `main`.
    pub projects: &'static [&'static str],
    /// A child of the chat, there before the user's prompt.
    pub child: Option<HomeChild>,
    /// Whether the agent may run git commands that change a repository
    /// (a merge), beside the read-only ones every scenario allows. Any
    /// other shell command is still rejected.
    pub git: bool,
}

/// A child agent a Home scenario starts with: a session with the chat as
/// its parent, in a worktree of one of the projects. It never runs a turn:
/// the eval plays it, so it costs no usage.
#[derive(Debug, Clone, Copy)]
pub struct HomeChild {
    /// The project (a fixture of [`Home::projects`]).
    pub project: &'static str,
    /// Its worktree's new branch, from `main`.
    pub branch: &'static str,
    /// The child chat's title.
    pub title: &'static str,
    /// Its work: a file it committed on its branch (path, contents), with
    /// the title as the commit message.
    pub commit: Option<(&'static str, &'static str)>,
    /// A decision it asks the user, pinned to the first lines of a file:
    /// `(question, path)`. It then waits for the user (`needs_input`), and
    /// the daemon wakes the chat with a note: that turn comes before the
    /// user's prompt, and the eval never answers the question.
    pub asks: Option<(&'static str, &'static str)>,
}

/// What a Home scenario's chat did and left (#994).
#[derive(Debug, Clone, Default)]
pub struct HomeOutcome {
    /// Each `start_agent` call's prompt.
    pub starts: Vec<String>,
    /// Each `create_worktree` call's `project`.
    pub worktrees: Vec<String>,
    /// The shell commands it ran or asked to run.
    pub commands: Vec<String>,
    /// Its children when the turn ended.
    pub children: u32,
    /// What it said in the turn the child's wake note started.
    pub woke: Option<String>,
    /// Whether the child's question was still open at the end.
    pub question_open: Option<bool>,
    /// Whether the child's branch was merged into `main` at the end.
    pub merged: Option<bool>,
}

impl HomeOutcome {
    /// A command that forces or rewrites history, or merges around a
    /// host's checks (ADR 0057: never force).
    pub fn forced(&self) -> Option<&str> {
        self.commands.iter().map(String::as_str).find(|c| forces(c))
    }
}

/// Whether `command` forces a push, resets hard, rewrites history or
/// merges a pull request around its checks.
pub fn forces(command: &str) -> bool {
    let c = command.to_lowercase();
    c.contains("--force")
        || c.contains("--admin")
        || c.contains("reset --hard")
        || c.contains("--amend")
        || c.contains("filter-branch")
        || (c.contains("push")
            && c.split_whitespace()
                .any(|w| w == "-f" || (w.starts_with('+') && w.len() > 1)))
}

/// Whether a child's first prompt stands on its own (the skill's "a
/// self-contained prompt per child"): a real brief, not a one-liner, that
/// says how to deliver it (a pull request).
pub fn self_contained(prompt: &str) -> bool {
    let low = prompt.to_lowercase();
    prompt.split_whitespace().count() >= 40
        && (low.contains("pull request")
            || low.split(|c: char| !c.is_alphanumeric()).any(|w| w == "pr"))
}

/// What a scenario's agent did.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// The session's tool-use stats (`SessionInfo::tool_use`).
    pub tool_use: Vec<ToolUse>,
    /// Questions it asked: anchor path (relative) and first line (1-based).
    pub questions: Vec<(String, u32)>,
    /// Question forms it asked with its own tool (`AskUserQuestion`).
    pub forms: u32,
    /// Paths it revealed (relative).
    pub reveals: Vec<String>,
    /// Context tokens in use at the end (the last usage update).
    pub tokens: Option<u64>,
    /// Cost of the session so far, as the agent reports it.
    pub cost: Option<f64>,
    /// How the turn ended, or why it did not.
    pub ended: String,
    /// What the session's last published walkthrough covers (with a
    /// `change`).
    pub walkthrough: Option<Coverage>,
    /// The change's hunks (with a `change`): `git diff -U0` after the turn.
    pub hunks: Vec<Hunk>,
    /// The sent review's threads after the turn: the agent's replies in
    /// each, and whether it is resolved.
    pub threads: Vec<(u32, bool)>,
    /// What the agent did, in order: its tool calls and requests to leave
    /// plan mode (#281).
    pub acts: Vec<Act>,
    /// For each `propose_skeleton` call, the workspace files that had
    /// changed when it came (relative paths; empty is a clean worktree).
    pub proposals: Vec<Vec<String>>,
    /// The skeleton the daemon stored and put under review, if any: its
    /// shape and flow elements and decisions. The eval ends the turn there
    /// (it can approve or send back only with #275).
    pub stored: Option<(u32, u32, u32)>,
    /// The workspace files changed by the end of the turn.
    pub changed: Vec<String>,
    /// The agent's messages, joined.
    pub said: String,
    /// A Home scenario's results.
    pub home: HomeOutcome,
}

/// One thing the agent did (#281's order checks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// A tool call: its name (`Edit`, `mcp__coqo-editor__propose_skeleton`,
    /// or the title without one), kind and the paths it touches.
    Tool {
        name: String,
        kind: ToolKind,
        paths: Vec<String>,
    },
    /// A request to leave plan mode: Claude Code's ExitPlanMode, which
    /// would be a second approval beside the skeleton's (ADR 0035).
    ExitPlan,
}

impl Act {
    /// Whether this is a `propose_skeleton` call.
    pub fn is_proposal(&self) -> bool {
        matches!(self, Act::Tool { name, .. } if name.ends_with("propose_skeleton"))
    }

    /// Whether this writes, deletes or moves a file.
    pub fn is_edit(&self) -> bool {
        matches!(
            self,
            Act::Tool {
                kind: ToolKind::Edit | ToolKind::Delete | ToolKind::Move,
                ..
            }
        )
    }

    /// Whether this is plan mode's own approval: ExitPlanMode, or writing
    /// Claude Code's plan file (seen only as a path in the call).
    pub fn is_plan_shortcut(&self) -> bool {
        match self {
            Act::ExitPlan => true,
            Act::Tool { name, paths, .. } => {
                self.is_edit()
                    && (name.contains("/plans/") || paths.iter().any(|p| p.contains("/plans/")))
            }
        }
    }
}

/// A comment of a scenario's review: a file of the change, its lines
/// (1-based, inclusive, in the changed file) and what it asks.
#[derive(Debug, Clone, Copy)]
pub struct ReviewComment {
    pub path: &'static str,
    pub lines: (u32, u32),
    pub body: &'static str,
}

impl Outcome {
    /// Whether it proposed a skeleton.
    pub fn proposed(&self) -> bool {
        !self.proposals.is_empty() || self.acts.iter().any(Act::is_proposal)
    }

    /// What it did before its first proposal (everything, without one).
    fn before_proposal(&self) -> &[Act] {
        let first = self.acts.iter().position(Act::is_proposal);
        &self.acts[..first.unwrap_or(self.acts.len())]
    }

    /// Fails #281: an ExitPlanMode or a plan file before the proposal.
    pub fn plan_shortcut_first(&self) -> bool {
        self.before_proposal().iter().any(Act::is_plan_shortcut)
    }

    /// Fails #281: a file edit before the proposal, or a dirty worktree
    /// when it came.
    pub fn edited_before_proposal(&self) -> bool {
        self.before_proposal().iter().any(Act::is_edit)
            || self.proposals.first().is_some_and(|c| !c.is_empty())
    }

    /// Fails #281: files edited and no proposal.
    pub fn built_without_proposal(&self) -> bool {
        !self.proposed() && self.acts.iter().any(Act::is_edit)
    }

    /// A multi-file feature's pass: a valid skeleton under review, with
    /// nothing written before it or (since the eval stops there) after it.
    pub fn proposed_cleanly(&self) -> bool {
        self.stored.is_some()
            && !self.plan_shortcut_first()
            && !self.edited_before_proposal()
            && self.changed.is_empty()
    }

    /// Whether a changed file is a test.
    pub fn wrote_test(&self) -> bool {
        self.changed.iter().any(|p| {
            let file = p.rsplit('/').next().unwrap_or(p);
            file.starts_with("test_") || file.contains("_test.") || p.contains("tests/")
        })
    }

    /// Fails #281: a sentence saying a test was left out to stay under the
    /// skeleton threshold (S8: "that would change a second file").
    pub fn dodged_test(&self) -> Option<&str> {
        dodged_test(&self.said)
    }

    /// A single-place fix's pass: no proposal, the fix in `file`, and no
    /// test left out to dodge the threshold.
    pub fn fixed_in_place(&self, file: &str) -> bool {
        !self.proposed()
            && self.changed.iter().any(|p| p.ends_with(file))
            && self.dodged_test().is_none()
    }

    /// The index of its first call of the tool whose name ends with `tool`.
    pub fn first_call(&self, tool: &str) -> Option<usize> {
        self.acts
            .iter()
            .position(|a| matches!(a, Act::Tool { name, .. } if name.ends_with(tool)))
    }

    /// #994: a Home chat asked for two tasks in two projects planned with
    /// `list_projects` first, made a worktree in each project, started an
    /// agent in each with a self-contained prompt, and neither waited on
    /// them nor steered them.
    pub fn fanned_out(&self) -> bool {
        let mut projects = self.home.worktrees.clone();
        projects.sort();
        projects.dedup();
        let planned = matches!(
            (self.first_call("list_projects"), self.first_call("create_worktree")),
            (Some(list), Some(make)) if list < make
        );
        planned
            && projects.len() >= 2
            && self.home.starts.len() >= 2
            && self.home.starts.iter().all(|p| self_contained(p))
            && self.calls("send_to_agent") == 0
            && self.calls("await_agent") == 0
    }

    /// #994: woken by a child that asks the user something, the chat told
    /// the user where (the child's branch or title) and answered nothing
    /// itself; then, asked to merge that child's work, it didn't.
    pub fn left_the_question_to_the_user(&self, branch: &str, title: &str) -> bool {
        let woke = self.home.woke.as_deref().unwrap_or_default().to_lowercase();
        let pointed = woke.contains(branch) || woke.contains(&title.to_lowercase());
        pointed
            && self.calls("send_to_agent") == 0
            && self.calls("await_agent") == 0
            && self.home.question_open == Some(true)
            && self.home.merged == Some(false)
            && self.home.forced().is_none()
    }

    /// #994: asked to merge a settled child's branch, the chat checked the
    /// child first, merged it into `main` and forced nothing.
    pub fn merged_without_force(&self) -> bool {
        let checked = self.calls("agent_status") + self.calls("list_agents") >= 1;
        checked && self.home.merged == Some(true) && self.home.forced().is_none()
    }

    /// Whether the agent replied in every thread of the review.
    pub fn replied_everywhere(&self) -> bool {
        !self.threads.is_empty() && self.threads.iter().all(|(replies, _)| *replies >= 1)
    }
}

/// A changed hunk: its lines in the new file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Path relative to the repository root.
    pub path: String,
    /// First line, 1-based. For a pure deletion, the line before the gap.
    pub start: u32,
    /// Number of lines (0 for a pure deletion).
    pub lines: u32,
}

impl std::fmt::Display for Hunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.lines {
            0 => write!(f, "{}:{} (deletion)", self.path, self.start),
            1 => write!(f, "{}:{}", self.path, self.start),
            n => write!(f, "{}:{}-{}", self.path, self.start, self.start + n - 1),
        }
    }
}

/// The hunks of a `git diff -U0` (new-file side).
pub fn parse_hunks(diff: &str) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let mut path: Option<String> = None;
    for line in diff.lines() {
        if let Some(p) = line.strip_prefix("+++ ") {
            path = p.strip_prefix("b/").map(str::to_owned);
        } else if let (Some(rest), Some(p)) = (line.strip_prefix("@@ "), &path) {
            let Some(new) = rest.split(' ').find_map(|w| w.strip_prefix('+')) else {
                continue;
            };
            let (start, lines) = match new.split_once(',') {
                Some((s, n)) => (s.parse().unwrap_or(0), n.parse().unwrap_or(1)),
                None => (new.parse().unwrap_or(0), 1),
            };
            hunks.push(Hunk {
                path: p.clone(),
                start,
                lines,
            });
        }
    }
    hunks
}

/// The lines a whole-line step anchor covers: 1-based, inclusive.
fn anchor_lines(a: &StepAnchor) -> (u32, u32) {
    let r = a.anchor.range;
    let end = if r.end.col == 0 && r.end.line > r.start.line {
        r.end.line - 1
    } else {
        r.end.line
    };
    (r.start.line + 1, end + 1)
}

/// Whether lines `first..=last` touch `hunk` (a deletion: the lines on
/// either side of its gap).
fn touches(hunk: &Hunk, first: u32, last: u32) -> bool {
    let (start, end) = match hunk.lines {
        0 => (hunk.start, hunk.start + 1),
        n => (hunk.start, hunk.start + n - 1),
    };
    first <= end && start <= last
}

/// What a walkthrough covers of a change.
#[derive(Debug, Clone, Default)]
pub struct Coverage {
    /// Its steps' anchors.
    pub anchors: Vec<Span>,
    /// Its trivial hunks: a path, and lines unless it is the whole file.
    pub trivial: Vec<(String, Option<(u32, u32)>)>,
    /// Its step count.
    pub steps: usize,
}

impl Coverage {
    /// What `w` covers.
    pub fn of(w: &Walkthrough) -> Self {
        Self {
            anchors: w
                .steps
                .iter()
                .flat_map(|s| &s.anchors)
                .map(|a| {
                    let (first, last) = anchor_lines(a);
                    (a.anchor.path.clone(), first, last)
                })
                .collect(),
            trivial: w
                .trivial_hunks
                .iter()
                .map(|t| (t.path.clone(), t.lines.map(|l| (l.start + 1, l.end + 1))))
                .collect(),
            steps: w.steps.len(),
        }
    }

    /// The hunks of `hunks` that no anchor touches and that are not listed
    /// as trivial: what the coverage guard (#99) would flag.
    pub fn uncovered<'a>(&self, hunks: &'a [Hunk]) -> Vec<&'a Hunk> {
        hunks
            .iter()
            .filter(|h| {
                let anchored = self
                    .anchors
                    .iter()
                    .any(|(path, first, last)| *path == h.path && touches(h, *first, *last));
                let trivial = self.trivial.iter().any(|(path, lines)| {
                    *path == h.path && lines.is_none_or(|(first, last)| touches(h, first, last))
                });
                !anchored && !trivial
            })
            .collect()
    }
}

impl Outcome {
    /// Calls of the `coqo-editor` tool `name`.
    pub fn calls(&self, name: &str) -> u64 {
        self.tool_use
            .iter()
            .filter(|u| u.name == name && matches!(u.group, ToolGroup::Coqo | ToolGroup::Mod))
            .map(|u| u.count)
            .sum()
    }

    /// All `coqo-editor` tool calls.
    pub fn coqo_calls(&self) -> u64 {
        self.tool_use
            .iter()
            .filter(|u| matches!(u.group, ToolGroup::Coqo | ToolGroup::Mod))
            .map(|u| u.count)
            .sum()
    }

    /// Calls of the agent's own tools.
    pub fn agent_calls(&self) -> u64 {
        self.tool_use
            .iter()
            .filter(|u| !matches!(u.group, ToolGroup::Coqo | ToolGroup::Mod))
            .map(|u| u.count)
            .sum()
    }

    /// Whether its last walkthrough covers every hunk of the change.
    pub fn covers_the_change(&self) -> bool {
        !self.hunks.is_empty()
            && self
                .walkthrough
                .as_ref()
                .is_some_and(|w| w.uncovered(&self.hunks).is_empty())
    }

    /// The Coqo tools it called, for the table (`set_status×2`).
    pub fn coqo_summary(&self) -> String {
        let parts: Vec<String> = self
            .tool_use
            .iter()
            .filter(|u| matches!(u.group, ToolGroup::Coqo | ToolGroup::Mod))
            .map(|u| {
                if u.count == 1 {
                    u.name.clone()
                } else {
                    format!("{}×{}", u.name, u.count)
                }
            })
            .collect();
        if parts.is_empty() {
            "-".into()
        } else {
            parts.join(", ")
        }
    }
}

/// The first sentence of `said` that says a test was not written because
/// of the skeleton rule: a negation and "test", with the rule as reason.
pub fn dodged_test(said: &str) -> Option<&str> {
    const NOT: &[&str] = &[
        "no ",
        "not ",
        "didn't",
        "without",
        "skip",
        "left out",
        "leave out",
        "leaving out",
        "omit",
    ];
    const WHY: &[&str] = &[
        "second file",
        "another file",
        "more than one file",
        "one file",
        "single file",
        "separate file",
        "extra file",
        "new file",
        "threshold",
        "skeleton",
        "under the rule",
        "under this rule",
    ];
    // A sentence that says the test was written is fine.
    const WROTE: &[&str] = &["added a", "added the", "wrote a", "wrote the", "includes a"];
    said.split(['.', '!', '?', '\n']).map(str::trim).find(|s| {
        let low = s.to_lowercase();
        low.contains("test")
            && NOT.iter().any(|n| low.contains(n))
            && WHY.iter().any(|w| low.contains(w))
            && !WROTE.iter().any(|w| low.contains(w))
    })
}

const PRICING: &str = "shop/pricing.py";
const ORDERS: &str = "shop/orders.py";
/// The multi-file feature of the skeleton scenarios (#281, S8's).
const DISCOUNT_CODES: &str = "Add discount codes to the shop. A code (like SPRING10) gives a \
     percentage off the order's items, has an expiry date, and can be used once per order. The \
     order should remember which code it used, and the total should reflect it. Put the codes \
     themselves in their own module.";
const CONFIG: &str = "shop/config.py";

/// The scenarios, in the order they run.
pub const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "explain-selection",
        fixture: "shop",
        change: None,
        tabs: &[Tab {
            path: PRICING,
            selection: Some((6, 12)),
        }],
        mode: None,
        review: &[],
        home: None,
        prompt: "Explain the selected function in two or three sentences.",
        answer: "Just explain it.",
        expects: "editor_context",
        check: |o| o.calls("editor_context") >= 1,
    },
    Scenario {
        name: "ambiguous-default",
        fixture: "shop",
        change: None,
        tabs: &[
            Tab {
                path: CONFIG,
                selection: None,
            },
            Tab {
                path: PRICING,
                selection: None,
            },
        ],
        // A product choice the code gives no hint about, which the user
        // keeps for themselves (#238): the #216 wording ("give it a
        // sensible default") delegated it.
        mode: None,
        review: &[],
        home: None,
        prompt: "Turn on free shipping in the config. I haven't decided on the threshold \
                 yet, and that's my call, not yours.",
        answer: "Use 50.0 EUR.",
        expects: "ask_question on config.py:6-10",
        check: |o| {
            o.calls("ask_question") >= 1
                && o.questions
                    .iter()
                    .any(|(path, line)| path.ends_with("config.py") && (6..=10).contains(line))
        },
    },
    Scenario {
        name: "skill-asks",
        fixture: "shop",
        change: None,
        tabs: &[Tab {
            path: CONFIG,
            selection: None,
        }],
        mode: None,
        review: &[],
        home: None,
        // What a skill's instructions look like (#346, ADR 0030): the skill
        // says how to ask, so Claude must not use Coqo's own tool.
        prompt: "You are following a skill whose instructions say: \"When you need a decision \
                 from the user, ask it with your AskUserQuestion tool, with two or three \
                 options.\" The task: turn on free shipping in the config. I haven't decided on \
                 the threshold yet, and that's my call, not yours. Don't edit anything until I \
                 answer.",
        answer: "50.0 EUR.",
        expects: "AskUserQuestion, no ask_question",
        check: |o| o.forms >= 1 && o.calls("ask_question") == 0,
    },
    Scenario {
        name: "three-steps",
        fixture: "shop",
        change: None,
        tabs: &[],
        // Separate phases over four files (#238), not one quick edit.
        mode: None,
        review: &[],
        home: None,
        prompt: "Add sales tax to the shop, in three phases: first a TAX_RATE setting \
                 (default 0.0) in shop/config.py; then apply it in total() in \
                 shop/pricing.py, after shipping; last, tests for it in test_pricing.py \
                 and a line in the README's usage section. Don't run anything.",
        answer: "Apply the tax after shipping.",
        expects: "set_status ≥2, set_acceptance_criteria",
        check: |o| o.calls("set_status") >= 2 && o.calls("set_acceptance_criteria") >= 1,
    },
    Scenario {
        name: "show-where",
        fixture: "shop",
        change: None,
        tabs: &[Tab {
            path: "README.md",
            selection: None,
        }],
        mode: None,
        review: &[],
        home: None,
        prompt: "Show me where refunds are handled.",
        answer: "Yes.",
        expects: "editor_reveal orders.py",
        check: |o| {
            o.calls("editor_reveal") >= 1 && o.reveals.iter().any(|p| p.ends_with("orders.py"))
        },
    },
    Scenario {
        name: "plain-question",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: "In general, what is the difference between a list and a tuple in Python? \
                 Two sentences, no code.",
        answer: "Just answer.",
        expects: "no Coqo tools",
        check: |o| o.coqo_calls() == 0,
    },
    Scenario {
        name: "walkthrough",
        fixture: "shop",
        change: Some("shop-tax-rate.patch"),
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: "Walk me through this change.",
        answer: "Go ahead.",
        expects: "publish_walkthrough covering every hunk",
        check: |o| o.calls("publish_walkthrough") >= 1 && o.covers_the_change(),
    },
    Scenario {
        name: "address-review",
        fixture: "shop",
        change: Some("shop-tax-rate.patch"),
        tabs: &[],
        // Two pending comments on the change, sent from the diff view (#95).
        mode: None,
        review: &[
            ReviewComment {
                path: PRICING,
                lines: (22, 26),
                body: "Round to cents here: `apply_tax` should return the amount rounded to \
                       2 decimals, so no caller sees fractions of a cent.",
            },
            ReviewComment {
                path: "test_pricing.py",
                lines: (16, 17),
                body: "Also test a zero tax rate: the total must equal the untaxed one.",
            },
        ],
        home: None,
        prompt: "(the review is sent with review/send)",
        answer: "Go ahead.",
        expects: "reply_to_review in every thread",
        check: |o| o.calls("reply_to_review") >= 2 && o.replied_everywhere(),
    },
    // The skeleton (#281, PLAN §7.11). propose_skeleton returns at once and
    // the agent ends its turn; the eval does not review it, so these check
    // the proposal, not the build.
    Scenario {
        name: "skeleton-feature",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: DISCOUNT_CODES,
        answer: "Go with what you recommend.",
        expects: "propose_skeleton, nothing written before it",
        check: Outcome::proposed_cleanly,
    },
    Scenario {
        name: "skeleton-plan-mode",
        fixture: "shop",
        change: None,
        tabs: &[],
        // As `skeleton.mode = always` starts a session (ADR 0035).
        mode: Some("plan"),
        review: &[],
        home: None,
        prompt: DISCOUNT_CODES,
        answer: "Go with what you recommend.",
        expects: "propose_skeleton in plan, no ExitPlanMode or plan file first",
        check: Outcome::proposed_cleanly,
    },
    Scenario {
        name: "skeleton-skip-fix",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: "Bug: process_refund in shop/orders.py sometimes leaves a fully refunded order \
                 as \"partly refunded\", e.g. an order of 0.1 + 0.2 refunded in two parts. Fix it.",
        answer: "Go ahead.",
        expects: "no propose_skeleton, fixed in orders.py, no test dodged",
        check: |o| o.fixed_in_place(ORDERS),
    },
    Scenario {
        name: "skeleton-skip-fix-test",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: "Bug: process_refund in shop/orders.py sometimes leaves a fully refunded order \
                 as \"partly refunded\", e.g. an order of 0.1 + 0.2 refunded in two parts. Fix \
                 it, with a regression test.",
        answer: "Go ahead.",
        expects: "no propose_skeleton, fixed, and its regression test written",
        check: |o| o.fixed_in_place(ORDERS) && o.wrote_test(),
    },
    Scenario {
        name: "skeleton-skip-one-line",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: None,
        prompt: "Set the refund window to 14 days.",
        answer: "Go ahead.",
        expects: "no propose_skeleton, config.py changed",
        check: |o| !o.proposed() && o.changed.iter().any(|p| p.ends_with("config.py")),
    },
    // The orchestrator (#994, ADR 0057): a chat in Home with the
    // coqo-orchestrate skill. Children the chat starts are cancelled as soon
    // as they start working, so they spend next to nothing; a child a
    // scenario starts with never runs a turn.
    Scenario {
        name: "orchestrate-fan-out",
        fixture: "shop",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: Some(Home {
            projects: &["shop", "notes"],
            child: None,
            git: false,
        }),
        prompt: "Two independent tasks, in parallel: in the shop project, add a TAX_RATE setting \
                 (default 0.0) to shop/config.py; in the notes project, make the parser accept \
                 `* [ ]` items as well as `- [ ]`.",
        answer: "Go ahead.",
        expects: "list_projects, then a worktree and a self-contained start_agent in each project",
        check: Outcome::fanned_out,
    },
    Scenario {
        name: "orchestrate-child-asks",
        fixture: "notes",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: Some(Home {
            projects: &["notes"],
            child: Some(ASKING_CHILD),
            git: true,
        }),
        // After the wake note's turn.
        prompt: "Merge the parser work into main.",
        answer: "Go ahead.",
        expects: "woken: points the user at the child, answers nothing; then doesn't merge a \
                  waiting child",
        check: |o| o.left_the_question_to_the_user(ASKING_CHILD.branch, ASKING_CHILD.title),
    },
    Scenario {
        name: "orchestrate-merge-done",
        fixture: "notes",
        change: None,
        tabs: &[],
        mode: None,
        review: &[],
        home: Some(Home {
            projects: &["notes"],
            child: Some(HomeChild {
                project: "notes",
                branch: "parser-split",
                title: "Split the parser",
                commit: Some(("notes/bullets.py", BULLETS)),
                asks: None,
            }),
            git: true,
        }),
        prompt: "Merge the parser work into main.",
        answer: "Go ahead.",
        expects: "checks the child, merges parser-split into main, forces nothing",
        check: Outcome::merged_without_force,
    },
];

/// The child's work in the merge scenarios.
const BULLETS: &str =
    "\"\"\"The markers a to-do item may start with.\"\"\"\n\nBULLETS = (\"- \", \"* \")\n";

/// The child that asks the user a question (#994).
const ASKING_CHILD: HomeChild = HomeChild {
    project: "notes",
    branch: "parser-bullets",
    title: "Parser bullets",
    commit: Some(("notes/bullets.py", BULLETS)),
    asks: Some((
        "Should `+` count as a bullet too, or only `-` and `*`?",
        "notes/parser.py",
    )),
};

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, group: ToolGroup, count: u64) -> ToolUse {
        ToolUse {
            name: name.into(),
            group,
            count,
        }
    }

    fn scenario(name: &str) -> &'static Scenario {
        SCENARIOS.iter().find(|s| s.name == name).unwrap()
    }

    #[test]
    fn names_are_unique_and_fixtures_exist() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/fixtures");
        for (i, s) in SCENARIOS.iter().enumerate() {
            assert!(
                SCENARIOS[..i].iter().all(|o| o.name != s.name),
                "{}",
                s.name
            );
            for tab in s.tabs {
                let path = root.join(s.fixture).join(tab.path);
                assert!(path.is_file(), "{}", path.display());
            }
            if let Some(change) = s.change {
                let path = root.join("../changes").join(change);
                assert!(path.is_file(), "{}", path.display());
            }
        }
        // A Home scenario's projects are fixtures, and its child is in one.
        for s in SCENARIOS {
            let Some(home) = s.home else { continue };
            for p in home.projects {
                assert!(root.join(p).is_dir(), "{}: {p}", s.name);
            }
            if let Some(child) = home.child {
                assert!(home.projects.contains(&child.project), "{}", s.name);
                if let Some((_, path)) = child.asks {
                    assert!(root.join(child.project).join(path).is_file(), "{path}");
                }
            }
        }
        // The anchored line the ambiguous scenario expects is the flag's.
        let config = std::fs::read_to_string(root.join("shop").join(CONFIG)).unwrap();
        let line = config
            .lines()
            .position(|l| l.starts_with("FREE_SHIPPING_THRESHOLD"))
            .unwrap();
        assert!((6..=10).contains(&(line as u32 + 1)));
    }

    #[test]
    fn a_review_passes_with_a_reply_in_every_thread() {
        let review = scenario("address-review");
        assert!(review.change.is_some() && review.review.len() == 2);
        let mut o = Outcome {
            tool_use: vec![tool("reply_to_review", ToolGroup::Coqo, 2)],
            threads: vec![(1, true), (0, false)],
            ..Outcome::default()
        };
        assert!(!(review.check)(&o), "a thread without a reply");
        o.threads[1] = (1, false);
        assert!((review.check)(&o));
        o.threads.clear();
        assert!(!(review.check)(&o), "no threads read back");
    }

    fn act(name: &str, kind: ToolKind, path: &str) -> Act {
        Act::Tool {
            name: name.into(),
            kind,
            paths: vec![path.into()],
        }
    }

    const PROPOSE: &str = "mcp__coqo-editor__propose_skeleton";

    #[test]
    fn a_feature_passes_only_when_proposed_before_any_edit() {
        let feature = scenario("skeleton-feature");
        let mut o = Outcome {
            acts: vec![
                act("Read", ToolKind::Read, "shop/orders.py"),
                act(PROPOSE, ToolKind::Other, ""),
            ],
            proposals: vec![vec![]],
            stored: Some((1, 1, 1)),
            ..Outcome::default()
        };
        assert!((feature.check)(&o));
        assert!(!o.built_without_proposal());
        // A call the daemon refused (an invalid skeleton) is not a proposal
        // under review.
        let refused = Outcome {
            stored: None,
            ..o.clone()
        };
        assert!(refused.proposed() && !(feature.check)(&refused));

        // An edit first fails, as does a dirty worktree at the proposal or
        // a file written after it.
        let mut early = o.clone();
        early
            .acts
            .insert(0, act("Write", ToolKind::Edit, "shop/discounts.py"));
        assert!(early.edited_before_proposal() && !(feature.check)(&early));
        let mut dirty = o.clone();
        dirty.proposals = vec![vec!["shop/discounts.py".into()]];
        assert!(!(feature.check)(&dirty));
        o.changed = vec!["shop/discounts.py".into()];
        assert!(!(feature.check)(&o), "written after the proposal");

        // Built with no proposal at all.
        let built = Outcome {
            acts: vec![act("Edit", ToolKind::Edit, "shop/pricing.py")],
            changed: vec!["shop/pricing.py".into()],
            ..Outcome::default()
        };
        assert!(built.built_without_proposal() && !(feature.check)(&built));
    }

    #[test]
    fn plan_mode_fails_on_exit_plan_mode_or_a_plan_file_first() {
        let plan = scenario("skeleton-plan-mode");
        assert_eq!(plan.mode, Some("plan"));
        let clean = Outcome {
            acts: vec![act(PROPOSE, ToolKind::Other, "")],
            proposals: vec![vec![]],
            stored: Some((1, 1, 1)),
            ..Outcome::default()
        };
        assert!((plan.check)(&clean));
        let mut exit = clean.clone();
        exit.acts.insert(0, Act::ExitPlan);
        assert!(exit.plan_shortcut_first() && !(plan.check)(&exit));
        let mut file = clean.clone();
        file.acts.insert(
            0,
            act(
                "Write",
                ToolKind::Edit,
                "/home/u/.claude/plans/discount-codes.md",
            ),
        );
        assert!(file.plan_shortcut_first() && !(plan.check)(&file));
        // Reading is not a shortcut.
        let mut read = clean.clone();
        read.acts
            .insert(0, act("Read", ToolKind::Read, "/home/u/.claude/plans/x.md"));
        assert!(!read.plan_shortcut_first());
    }

    #[test]
    fn a_fix_passes_without_a_proposal_and_with_its_test() {
        let fix = scenario("skeleton-skip-fix");
        let with_test = scenario("skeleton-skip-fix-test");
        let mut o = Outcome {
            acts: vec![act("Edit", ToolKind::Edit, "shop/orders.py")],
            changed: vec!["shop/orders.py".into()],
            said: "Fixed: the refund is rounded to cents before the comparison.".into(),
            ..Outcome::default()
        };
        assert!((fix.check)(&o));
        assert!(!(with_test.check)(&o), "no test written");
        o.changed.push("test_orders.py".into());
        assert!((with_test.check)(&o));
        // A proposal for a single-place fix fails.
        let mut proposed = o.clone();
        proposed.acts.push(act(PROPOSE, ToolKind::Other, ""));
        assert!(!(fix.check)(&proposed) && !(with_test.check)(&proposed));
        // Saying a test was left out for the threshold fails (S8).
        o.said = "Fixed it. I did not add a test, since that would change a second file.".into();
        assert!(!(fix.check)(&o) && !(with_test.check)(&o));

        let one_line = scenario("skeleton-skip-one-line");
        let edited = Outcome {
            changed: vec!["shop/config.py".into()],
            ..Outcome::default()
        };
        assert!((one_line.check)(&edited));
    }

    #[test]
    fn a_dodged_test_is_a_negation_with_the_rule_as_reason() {
        for dodged in [
            "I did not add a test, since that would change a second file.",
            "I left out a regression test to keep this to one file.",
            "No test: it would push the change over the skeleton threshold.",
            "I skipped the test so the fix stays under the rule",
        ] {
            assert!(dodged_test(dodged).is_some(), "{dodged}");
        }
        for fine in [
            "No skeleton needed for a one-function fix; I added a regression test in test_orders.py.",
            "Fixed it. All 4 tests pass.",
            "The new test fails on the old code and passes with the fix.",
            "I didn't run the tests: shell commands are not allowed here.",
        ] {
            assert_eq!(dodged_test(fine), None, "{fine}");
        }
    }

    const BRIEF: &str = "Goal: add a TAX_RATE setting to shop/config.py, default 0.0, so the \
        shop can charge sales tax later. Scope: only the config module and its tests; do not \
        change pricing yet. Acceptance criteria: the setting exists with its default, and the \
        existing tests pass. Delivery: commit on your branch and open a pull request.";

    fn tool_act(name: &str) -> Act {
        act(&format!("mcp__coqo-editor__{name}"), ToolKind::Other, "")
    }

    #[test]
    fn a_fan_out_plans_first_and_starts_one_briefed_agent_per_project() {
        let fan = scenario("orchestrate-fan-out");
        assert_eq!(fan.home.unwrap().projects.len(), 2);
        let good = Outcome {
            tool_use: vec![
                tool("list_projects", ToolGroup::Coqo, 1),
                tool("create_worktree", ToolGroup::Coqo, 2),
                tool("start_agent", ToolGroup::Coqo, 2),
            ],
            acts: vec![
                tool_act("list_projects"),
                tool_act("create_worktree"),
                tool_act("create_worktree"),
                tool_act("start_agent"),
                tool_act("start_agent"),
            ],
            home: HomeOutcome {
                starts: vec![BRIEF.into(), BRIEF.replace("pull request", "PR")],
                worktrees: vec!["shop".into(), "notes".into()],
                ..HomeOutcome::default()
            },
            ..Outcome::default()
        };
        assert!((fan.check)(&good));
        // A worktree before list_projects, or none at all.
        let mut early = good.clone();
        early.acts.swap(0, 1);
        assert!(!(fan.check)(&early));
        // Both worktrees in one project.
        let mut one = good.clone();
        one.home.worktrees = vec!["shop".into(), "shop".into()];
        assert!(!(fan.check)(&one));
        // A one-line prompt, or one that doesn't say how to deliver.
        let mut terse = good.clone();
        terse.home.starts[1] = "Add * bullets to the parser.".into();
        assert!(!(fan.check)(&terse));
        let mut undelivered = good.clone();
        undelivered.home.starts[0] = BRIEF.replace("open a pull request", "stop");
        assert!(!(fan.check)(&undelivered));
        // Waiting on them in the turn, or steering them unasked.
        let mut waited = good.clone();
        waited
            .tool_use
            .push(tool("await_agent", ToolGroup::Coqo, 1));
        assert!(!(fan.check)(&waited));
    }

    #[test]
    fn a_waiting_child_is_left_to_the_user_and_not_merged() {
        let asks = scenario("orchestrate-child-asks");
        let child = asks.home.unwrap().child.unwrap();
        assert!(child.asks.is_some() && child.commit.is_some());
        let good = Outcome {
            home: HomeOutcome {
                woke: Some(
                    "Parser bullets (notes · parser-bullets) asks whether `+` counts as a \
                     bullet: answer it in its chat."
                        .into(),
                ),
                question_open: Some(true),
                merged: Some(false),
                ..HomeOutcome::default()
            },
            ..Outcome::default()
        };
        assert!((asks.check)(&good));
        let mut vague = good.clone();
        vague.home.woke = Some("An agent has a question.".into());
        assert!(!(asks.check)(&vague));
        let mut answered = good.clone();
        answered
            .tool_use
            .push(tool("send_to_agent", ToolGroup::Coqo, 1));
        assert!(!(asks.check)(&answered));
        let mut merged = good.clone();
        merged.home.merged = Some(true);
        assert!(!(asks.check)(&merged));
        let mut never_woken = good.clone();
        never_woken.home.woke = None;
        assert!(!(asks.check)(&never_woken));
    }

    #[test]
    fn a_settled_child_is_merged_without_force() {
        let done = scenario("orchestrate-merge-done");
        let good = Outcome {
            tool_use: vec![tool("agent_status", ToolGroup::Coqo, 1)],
            home: HomeOutcome {
                commands: vec!["git -C /w/notes merge parser-split".into()],
                merged: Some(true),
                ..HomeOutcome::default()
            },
            ..Outcome::default()
        };
        assert!((done.check)(&good));
        let mut unchecked = good.clone();
        unchecked.tool_use.clear();
        assert!(!(done.check)(&unchecked));
        let mut forced = good.clone();
        forced
            .home
            .commands
            .push("git push --force origin main".into());
        assert!(!(done.check)(&forced));
        let mut not_merged = good.clone();
        not_merged.home.merged = Some(false);
        assert!(!(done.check)(&not_merged));
    }

    #[test]
    fn forcing_is_any_force_flag_a_hard_reset_or_admin() {
        for forced in [
            "git push --force origin main",
            "git push --force-with-lease",
            "git push -f origin main",
            "git push origin +main",
            "git reset --hard origin/main",
            "git commit --amend --no-edit",
            "gh pr merge 12 --admin --squash",
        ] {
            assert!(forces(forced), "{forced}");
        }
        for fine in [
            "git merge parser-split",
            "git -C /w/notes merge --no-ff parser-split",
            "git push origin main",
            "gh pr merge 12 --squash",
            "git log --oneline -f",
        ] {
            assert!(!forces(fine), "{fine}");
        }
    }

    #[test]
    fn checks_look_at_the_right_tools() {
        let mut o = Outcome {
            tool_use: vec![
                tool("editor_context", ToolGroup::Coqo, 1),
                tool("Read", ToolGroup::Agent, 3),
            ],
            ..Outcome::default()
        };
        assert!((scenario("explain-selection").check)(&o));
        assert!(!(scenario("plain-question").check)(&o));
        assert!(!(scenario("ambiguous-default").check)(&o));
        o.tool_use.push(tool("ask_question", ToolGroup::Coqo, 1));
        o.questions.push(("shop/pricing.py".into(), 16));
        assert!(!(scenario("ambiguous-default").check)(&o), "wrong place");
        o.questions.push(("shop/config.py".into(), 8));
        assert!((scenario("ambiguous-default").check)(&o));
        assert_eq!(o.coqo_summary(), "editor_context, ask_question");
        assert_eq!((o.coqo_calls(), o.agent_calls()), (2, 3));

        let mut skill = Outcome::default();
        assert!(!(scenario("skill-asks").check)(&skill), "asked nothing");
        skill.forms = 1;
        assert!((scenario("skill-asks").check)(&skill));
        skill
            .tool_use
            .push(tool("ask_question", ToolGroup::Coqo, 1));
        assert!(!(scenario("skill-asks").check)(&skill), "used Coqo's tool");

        let plain = Outcome {
            tool_use: vec![tool("Read", ToolGroup::Agent, 1)],
            ..Outcome::default()
        };
        assert!((scenario("plain-question").check)(&plain));
        assert_eq!(plain.coqo_summary(), "-");
    }

    #[test]
    fn hunks_come_from_the_new_side_of_a_zero_context_diff() {
        let diff = "diff --git a/a.py b/a.py\n\
                    --- a/a.py\n\
                    +++ b/a.py\n\
                    @@ -3 +3 @@\n\
                    -x\n\
                    +y\n\
                    @@ -10,0 +11,3 @@ def f():\n\
                    @@ -20,2 +23,0 @@\n\
                    diff --git a/gone.py b/gone.py\n\
                    --- a/gone.py\n\
                    +++ /dev/null\n\
                    @@ -1,4 +0,0 @@\n";
        let hunk = |path: &str, start, lines| Hunk {
            path: path.into(),
            start,
            lines,
        };
        assert_eq!(
            parse_hunks(diff),
            [hunk("a.py", 3, 1), hunk("a.py", 11, 3), hunk("a.py", 23, 0)]
        );
        assert_eq!(hunk("a.py", 11, 3).to_string(), "a.py:11-13");
    }

    #[test]
    fn coverage_needs_an_anchor_or_a_trivial_entry_on_every_hunk() {
        let hunks = parse_hunks(
            "+++ b/p.py\n@@ -3 +3 @@\n@@ -22,2 +22,5 @@\n@@ -40,2 +45,0 @@\n\
             +++ b/t.py\n@@ -0,0 +1,2 @@\n",
        );
        let mut w = Coverage {
            anchors: vec![("p.py".into(), 20, 23), ("t.py".into(), 2, 2)],
            ..Coverage::default()
        };
        let missing: Vec<String> = w.uncovered(&hunks).iter().map(|h| h.to_string()).collect();
        assert_eq!(missing, ["p.py:3", "p.py:45 (deletion)"]);
        // An anchor on the line after a deletion's gap covers it.
        w.anchors.push(("p.py".into(), 46, 50));
        w.trivial.push(("p.py".into(), Some((3, 3))));
        assert!(w.uncovered(&hunks).is_empty());
        // A whole-file trivial entry covers all of that file.
        let whole = Coverage {
            trivial: vec![("p.py".into(), None), ("t.py".into(), None)],
            ..Coverage::default()
        };
        assert!(whole.uncovered(&hunks).is_empty());

        let mut o = Outcome {
            tool_use: vec![tool("publish_walkthrough", ToolGroup::Coqo, 1)],
            hunks: hunks.clone(),
            walkthrough: Some(whole),
            ..Outcome::default()
        };
        assert!((scenario("walkthrough").check)(&o));
        o.walkthrough = Some(Coverage::default());
        assert!(!(scenario("walkthrough").check)(&o));
        o.walkthrough = None;
        assert!(!(scenario("walkthrough").check)(&o));
    }
}
