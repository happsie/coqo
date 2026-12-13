# 64. The skeleton as a map with steps, on Coqo's code graph, with no proposed code

- **Status:** Accepted (design; the build is the sub-issues of #1256); amended by [0065](0065-no-acceptance-criteria.md): no acceptance criteria (`set_acceptance_criteria`, `criteria_refs` removed). Amended 2026-12-13 by the maintainer: **the map replaces the older forms outright**. There is no switch-on step, no `skeleton.form` setting and no read-only support for older stored revisions (section 9).
- **Date:** 2026-12-12
- **Issue:** #1257 (epic #1256). Supersedes [ADR 0054](0054-code-skeletons.md) in part: the proposal as code, editing it as code, writing it on approval, the code review in the diff view, the "every element seen" gate and the code drift guard. 0054's plan-mode path, revisions, the stopped-turn and unheard-outcome rules (all from [ADR 0035](0035-skeleton-plan-mode.md) and [0036](0036-skeletons.md)) stay. Builds on [ADR 0052](0052-change-map.md) (the change map) and #1258 (the map from named symbols and the agent's graph tool), [ADR 0020](0020-walkthroughs.md) (walkthroughs and the coverage guard) and [ADR 0016](0016-anchored-questions.md) (questions and the user's threads).
- **Design:** boards `project/SkelMap-Map`, `SkelMap-Box`, `SkelMap-Long`, `SkelMap-Focus` and `SkelMap-Feedback` on the private canvas (page **Skeleton map**), recorded in words in [docs/design/skeleton.md](../design/skeleton.md).

## Context

The skeleton has changed form three times, and each form was dropped for a reason that still holds:

| Form | ADR | Why it was dropped |
|---|---|---|
| Shapes (stub files) and flows (steps between lines of code) | 0035, 0036 | Two forms in one review: "sometimes inline text, sometimes code changes". A `modify` stub was a whole file to search for three changed lines |
| Text steps only | 0051 | Too vague. A step standing for many lines of code was hard to judge without seeing where it goes, what it returns and who uses it |
| Code: real declarations, `TODO(skeleton):` pseudo-code, written on approval | 0054 | The maintainer finds it hard and annoying to review: a multi-file diff of stub code, read one file at a time, with nothing that shows the **shape** of the change |

What each form lacked is the same thing: the structure around the change. 0051's steps were vague because they floated free of the code that calls and is called; 0054's code was precise but showed one file at a time. The change map (ADR 0052) already draws that structure for a diff, deterministically, from the symbol index: what the change touches, what calls it, what it calls, with every link labelled certain or likely.

The maintainer decided on 2026-12-12, from the five boards, that the skeleton becomes a **map with steps** on that graph, and proposes **no code** (#1256).

## Decision

### 1. Coqo's graph is the base; the agent fills in only what is new

- **The agent names the existing symbols it will touch** (a *touched box*). Coqo finds each one in the index and computes, with the change map's engine from named symbols (#1258), what calls it and what it calls, certain or likely, with the same limits and "left out" counts as the change map of a diff.
- **The agent adds only what does not exist yet:** new boxes (with a signature and a kind), planned links, a one-line note on each touched box, and the decisions. Every addition is validated against the index (section 4) and drawn apart from what Coqo computed.
- **Four kinds of link:** *certain* and *likely* (computed by Coqo, grey, solid and dashed), *planned* (the agent's, blue), *removed* (a call the change removes, rose dotted).
- **Two sources for the computed part.** The symbol index is the base, instant and the same for every language. Where a language server is ready for a file's language, the graph also asks it for incoming and outgoing calls and merges the answer over the index (#1264, which amends ADR 0052; this ADR does not design the merge). So a computed link has a **confidence** (certain or likely) and a **source** (the index, the language server, or both). The map's header and the agent's graph tool say, per language, where the links came from, and when a server was not ready ("Kotlin: language server · Rust: index, server not ready"). The map never starts a server; languages stay the user's choice (the bolt).
- **What the graph can and can't see** was measured by hand on 2026-12-12 (9 open-source repositories, 22 commits, about 105 symbols): Rust certain callees 55/69 and callers 56/66 right, but no callers at all for `Type::method()` on a generic type, "not yet good enough to plan on" (#1260); PHP certain callees 84/85, every wrong certain link a bare builtin bound to a same-file method, and no callers through injected services, inheritance or top-level code (#1261); TypeScript certain 85/87 and JavaScript 124/126 right, but calls through typed receivers, JSX children and multi-line imports missing (#1262); and the caller search cut at 400 references without saying so (#1263). What is shown is mostly right; what is **missing** is the risk. The skeleton therefore never treats a missing computed link as proof (sections 4 and 8), and the resolver fixes of #1260 to #1263 and the server merge of #1264 belong to this epic.
- **The agent plans from the same graph** the user will see: #1258's graph tool gives it callers and callees of named symbols. This ADR uses that tool and does not design its internals.

### 2. Logic that is not a call is a step; there is no proposed code

- **A box opens into numbered steps in plain words.** A step that is a call names its link. Every other step is just a step.
- **Parts:** more than seven steps at one level must be grouped into named **parts** ("Check the request"), each with a one-line summary.
- **Branches nest:** "If the payment has line items:" holds steps 6.1 and 6.2. Step numbers run through the whole function (a part does not restart them).
- **Failure cases** ("when it goes wrong"), each naming the step where it happens, and the **data** the box reads and writes are listed.
- **Decisions sit at the step where they arise**, or on the box when they belong to no step.
- **The only code is each box's signature**, and for a new type, what it consists of, as a list of members (name and one line). No stub files, no pseudo-code blocks, no code pane, and nothing is written to the worktree at approval. This reverses ADR 0054.

### 3. The data model

Ids are what feedback, "what changed in r2", the drift report and walkthrough references hang on, so they are the agent's and **stable across revisions**:

- Every id is `[a-z0-9][a-z0-9-]{0,31}`. **Box, link and decision ids are unique across the skeleton; part, step and failure ids are unique within their box** (amended 2026-12-13, from the first real eval run: every box may number its steps `s1`, `s2`, …). Everything that names a part or step already carries its box (a feedback target, a delta entry, a decision's `box`/`step`, a failure's `step`, a drift item's `uncovered`, a question's place); a walkthrough's `skeleton_refs` names one as `b1/s2` (section 8). The original rule was one namespace for everything.
- **The same thing keeps its id in the next revision.** A step reworded keeps its id; a step replaced by a different one gets a new id. The skill, the tool description and the send-back prompt say so, and the send-back prompt lists the ids it refers to.
- Coqo never renumbers. The numbers the user reads (5, 6.1) are computed from the order of the steps, not stored.

#### The draft (what the agent sends; snake_case, `propose_skeleton`'s input schema)

```rust
SkeletonDraft {
    title: String,                    // ≤ 200 chars
    summary: String,                  // markdown, ≤ 16 KiB: the intent
    boxes: Vec<BoxDraft>,             // 1..=40: the change
    links: Vec<LinkDraft>,            // 0..=120: planned and removed links
    decisions: Vec<DecisionDraft>,    // 0..=20
    responses: Vec<ResponseDraft>,    // revision 2 on: one per feedback item sent back
}

BoxDraft {
    id: String,
    // exactly one of `touches` and `new`:
    touches: Option<SymbolRef>,       // an existing symbol
    change: Option<TouchChange>,      // with `touches`: modify (default) | remove
    new: Option<NewBox>,              // a symbol the change adds
    note: String,                     // one line: what changes in it, or what it is for
    signature: Option<String>,        // code, ≤ 2 KiB. Required for a new function, method
                                      // or field; for a touched box only when it changes
    members: Vec<Member>,             // a new type's fields or variants, ≤ 40
    steps: Vec<StepDraft>,            // either steps...
    parts: Vec<PartDraft>,            // ...or parts, not both
    failures: Vec<FailureDraft>,      // ≤ 20
    data: Option<DataDraft>,
}

SymbolRef { path: String, root: Option<String>, name: String, line: Option<u32> }
    // `name` with its containers, dotted ("RefundService.refund"); `line` (1-based, the
    // declaration's first line) picks one among overloads or same-named definitions
NewBox { path: String, root: Option<String>, container: Option<String>, name: String,
         kind: NewKind }               // function | method | type | field | constant | module
TouchChange = modify | remove
Member { name: String, text: String } // "Rejected", "the policy's reason"

PartDraft { id: String, title: String, summary: String, steps: Vec<StepDraft> }
StepDraft { id: String, text: String,          // one line, ≤ 300 chars
            call: Option<CallRef>,             // this step is that call
            steps: Vec<StepDraft> }            // its branches; at most 3 levels deep
CallRef = String                               // a link id of the draft
        | { symbol: SymbolRef }                // or a computed callee of a touched box

FailureDraft { id: String, when: String, then: String, step: String /* a step id */ }
DataDraft { reads: Vec<String>, writes: Vec<String> }   // names, as words; not checked

LinkDraft { id: String, kind: LinkKind,          // planned | removed
            from: End, to: End }
End = { box: String } | { symbol: SymbolRef }    // a box of the change, or an existing symbol

DecisionDraft { id: String, question: String,
                options: Vec<String>,             // none, or 2..=6, one line each
                r#box: String, step: Option<String> }

ResponseDraft { feedback: String,                 // a feedback item's id
                outcome: ResponseOutcome,         // done | done_differently | declined
                note: String }                    // one line: what was done, or why not
```

#### The revision (stored and served; camelCase)

```rust
Skeleton {
    id, revision, workspace, title, summary,
    boxes: Vec<MapBox>,
    links: Vec<PlannedLink>,          // the agent's: planned and removed
    proposedGraph: ComputedGraph,     // Coqo's, as computed when the revision was stored and
                                      //   validated against; never changes
    graph: Option<ComputedGraph>,     // a refresh the user took (section 3, "The graph over
                                      //   time"); absent: the review shows proposedGraph
    decisions: Vec<Decision>,         // as 0036, with `box` and `step` in place of elementRefs/at
    feedback: Vec<FeedbackItem>,      // the user's, on this revision (section 5)
    responses: Vec<Response>,         // the agent's answers to the last revision's feedback
    delta: Option<RevisionDelta>,     // what changed against the revision before
    state, outcome, createdBy, sessionMode, createdAt,   // as ADR 0036
}

MapBox {
    id,
    origin: BoxOrigin,                // existing { symbol: GraphSymbol } | new { root, path,
                                      //   container, name, kind, newFile: bool }
    change: BoxChange,                // add | modify | remove
    note, signature: Option<String>, members, body: Body, failures, data,
    unchecked: Option<String>,        // why the index could not check it (a language it
                                      //   doesn't map), else none
}
Body = steps(Vec<Step>) | parts(Vec<Part>)
Part { id, title, summary, steps: Vec<Step> }
Step { id, text, call: Option<StepCall>, steps: Vec<Step> }
StepCall = link(String) | computed(NodeKey)   // a planned link, or a computed edge of its box

GraphSymbol { root, path, name, container: Vec<String>, kind, language,
              startLine, endLine, signature: Option<String> }   // the signature as it is today

ComputedGraph {
    nodes: Vec<GraphNode>,            // callers and callees of the touched boxes, and every
                                      //   existing symbol a planned or removed link ends at
    edges: Vec<GraphEdge>,
    ambiguousCalls: u32, moreCallers per node, truncated: bool, elapsedMs: u64,
    referencesCut: bool,              // the caller search stopped at its cap (#1263)
    sources: Vec<LanguageSource>,     // per language, where the links came from (#1264)
    computedAt: i64,
}
LanguageSource { language: String, server: ready | loading | off | not_installed | none,
                 used: index | index_and_server }
GraphNode { key: String,              // "<root>:<path>:<container.name>:<startLine>"
            symbol: GraphSymbol, role: caller | callee | target, test: bool, moreCallers: u32 }
GraphEdge { from: NodeOrBox, to: NodeOrBox, confidence: certain | likely, sites: u32,
            source: index | server | both,    // #1264's merge
            disputed: bool }                  // the index says certain, the server didn't list it

PlannedLink { id, kind: planned | removed, from: NodeOrBox, to: NodeOrBox,
              onGraph: Option<Confidence> }   // a removed link: how the graph knows it today
```

#### The graph over time

The proposal was validated against the graph as it was when it was proposed, and that graph is kept (`proposedGraph`), so the review is stable and the record says what the agent planned against. The graph can differ later: a language server became ready, the code moved, or the user edited a file. Decided:

- **When the review opens** (and again on `fs/changes` for the boxes' files, debounced), Coqo computes the graph again in the background and compares it with the one shown: nodes added or gone, edges added or gone, a confidence or source that changed, a touched symbol moved or gone.
- **If it differs,** the header says so in one line, "The code graph changed since this was proposed · Refresh" (`text_muted`; `rose` if a touched symbol or a planned link's end is gone), with what changed in the tooltip ("Kotlin's language server is ready now: 3 more callers, 1 likely link confirmed"). Nothing changes under the user's eyes.
- **Refresh** (`skeletons/refreshGraph { id, revision }`) stores the new graph as `graph` on the revision and redraws. The agent's part is checked again against it, with section 4's rules: a planned link whose end is gone, or a touched box whose symbol is gone, is marked on the map (`rose`, "no longer in the code") and listed in the footer's reason as a note, not a gate. The user sends it back or approves as they see fit. `proposedGraph` stays.
- **Approving** records the graph the user saw (`graph` if refreshed, else `proposedGraph`) in the approved record.
- **A new revision** computes its own `proposedGraph`.
- **The drift check** does not use either: it computes the real map of the build with the best source available at that time (section 8).

#### Feedback (section 5)

```rust
FeedbackItem {
    id: String,                       // Coqo's: "f1", "f2", … unique in the skeleton
    target: Target,                   // { box, field?: note | signature } | { box, step }
                                      //   | { box, part } | { link } | { decision }
    action: FeedbackAction,           // comment { text } | edit { text } | remove
    state: pending | sent | applied,  // applied: carried into an approval
    revision: u32,                    // the revision it was written on
    createdAt: i64,
}
```

An **edit** replaces the words of its target: a step's text, a part's title and summary (`title\nsummary`), a box's note (`field: note`, the default) or its signature (`field: signature`). A decision is answered, not edited; it takes comments only. On a planned link, an edit changes where it ends (`text` is the new end, a box id or `path:Name`), checked as the agent's links are. A remove on a step removes its branches too; a remove on a box removes its links and decisions with it. Computed links (Coqo's) take no feedback: they are facts about today's code.

#### What changed between revisions

```rust
RevisionDelta {
    against: u32,                                 // the revision before
    added: Vec<Target>, removed: Vec<Target>, changed: Vec<Target>,
}
Response { feedback: String, outcome: done | done_differently | declined, note: String }
```

Coqo computes `delta` by id: a target is *changed* when its words, call, signature, members, place (box, part, parent step) or a decision's question or options changed.

#### The approved record and what the agent receives

```rust
SkeletonOutcome {
    verdict, note, at, mode, supersededBy,        // as ADR 0036
    feedback: Vec<FeedbackItem>,                  // sent back or approved with: the items
    approved: Option<ApprovedSkeleton>,           // approving only
}

ApprovedSkeleton {
    revision: u32,
    boxes: Vec<MapBox>,          // with the user's edits applied and removals dropped
    links: Vec<PlannedLink>,     // the same
    decisions: Vec<Decision>,    // every one answered
    notes: Vec<FeedbackItem>,    // comments approved with (section 6)
    edited: Vec<Target>,         // what the user rewrote, so the agent knows whose words
    graph: ComputedGraph,        // as reviewed
}
```

`written` and `edits` leave the outcome. Stored outcomes keep them; they are read and not written again.

#### The drift report (section 8)

```rust
DriftReport {
    skeleton: SkeletonId, revision: u32,          // the approved revision
    scope: WalkthroughScope, computedAt: i64,
    items: Vec<DriftItem>,
    uncovered: Vec<Target>,                       // approved steps no walkthrough step covers
    unavailable: Option<String>,                  // why it could not be computed
}
DriftItem {
    id: String,                  // stable: a hash of kind and refs, so an explanation sticks
    kind: box_missing | box_extra | box_not_removed | signature_changed
        | link_missing | link_unplanned | link_not_removed | change_outside,
    certainty: differs | cant_confirm,
    target: Option<Target>,                       // the approved box or link
    symbol: Option<GraphSymbol>,                  // the real symbol, when there is one
    path: Option<String>, lines: Option<(u32, u32)>,
    expected: Option<String>, actual: Option<String>,    // signatures, link ends
    explanation: Option<String>,                  // the agent's (section 8)
}
```

### 4. Validation: what `propose_skeleton` refuses

`skeletons/create` takes the draft as raw JSON and reports **every problem at once**, with its JSON path and a message the agent can act on, as ADR 0020 and 0036 do (`INVALID_SKELETON`, 2302, with `SkeletonProblems`). Nothing is stored. The passes are the same three: shape, references, workspace and index. The new rules and their texts (`…` is filled in):

| Rule | Refusal text |
|---|---|
| A draft in the old form (`elements`, `content`, `edits`, `stub`, `kind: shape/flow`) | No refusal of its own (the maintainer, 2026-12-13): the normal ones, an unknown field `elements` and a missing `boxes`. The schema resource is the map's. |
| A box with both or neither of `touches` and `new` | "Give either `touches` (an existing symbol) or `new` (one the change adds), not both." |
| A touched symbol the index doesn't know | "`RefundService.refnd` is not a symbol in api/RefundService.kt. Did you mean `refund` (line 42)? Use the graph tool to find the symbol." (the nearest names by edit distance in that file, at most three) |
| A touched name with several definitions and no `line` | "`refund` has 2 definitions in RefundService.kt (lines 42, 88): add `line` to say which." |
| A touched file the index cannot map (its language) | not refused: the box is stored with `unchecked` ("Kotlin script is not mapped: this box is not checked and has no computed links"), and the tool result says so |
| The index still building | Coqo waits up to 10 s; then "The symbol index is still being built; call propose_skeleton again in a few seconds." |
| A new box named like an existing symbol in the same container (file, class or module) | "`RefundPolicy.check` already exists at RefundPolicy.kt:12. To change it, put it in `touches`; to add another, give it another name." |
| The same symbol twice, or two new boxes with the same container and name | "`refund` is already box `b1`: put everything about it in one box." |
| A new function, method or field without `signature`; a `signature` on a touched box that equals today's | "A new method needs its `signature`." / "This signature is the one it has now: leave `signature` out unless it changes." |
| `members` on a box that is not a new type | "Only a new type lists `members`." |
| A planned link that ends at nothing (a box id that isn't one, a symbol the index doesn't know) | "Link `l3` goes to `PspGatway.refund`, which is neither a box nor a known symbol. Did you mean `PspGateway.refund` (psp/PspGateway.kt)?" |
| A removed link from a symbol the change doesn't touch | "Link `l7` removes a call from `RefundJob.run`, which is not a box of the change: add it as a touched box, or drop the link." |
| A step with `call` naming no link, or a link whose `from` is not this box | "Step `s5` calls `l9`, which does not exist." / "Step `s5` is in box `b2` but link `l4` starts at `b1`." |
| A step whose `call` names a symbol its box does not call today (on the computed graph) | "Step `s3` calls `Audit.log`, which `refund` does not call today: add a planned link for it and name that." |
| A planned link from a box with steps that no step names | "Link `l4` (refundPartial → LedgerClient.post) is not named by any step of `b2`: add `call: \"l4\"` to the step that makes the call, or drop the link." |
| More than 7 steps at one level (a box without parts, a part, or a step's branches), or more than 7 parts | "Box `b2` has 12 steps at its top level: group them into `parts` of at most 7, each with a title and a one-line summary." |
| Branches deeper than 3 levels | "Step `s6` nests 4 levels deep: at most 3. Make the inner logic a part, or a box of its own." |
| Both `steps` and `parts` on one box | "Give `steps` or `parts`, not both." |
| A step text over one line or 300 characters | "Step `s4` is longer than one line: split it, or nest the detail as branches." |
| A failure naming a step not in its box; a decision's `box`/`step` not existing, or its step not in its box | "Failure `f2` is at step `s14`, which is not in box `b2`." |
| Options: one, more than 6, or repeated | as ADR 0036 |
| Revision 2 on: a feedback item sent back with no response, or a response to an item that wasn't sent | "The user's feedback `f3` (comment on step `s9`: \"…\") has no response: add one to `responses` with done, done_differently or declined and a one-line note." |
| Ids: malformed; a box, link or decision id repeated among them; a part, step or failure id repeated in its box | "Id `b2` is used twice (box `b2` and link `b2`): box, link and decision ids are unique across the skeleton." / "Id `s1` is used twice in box `b2` (a step and a step): part, step and failure ids are unique within their box." (amended 2026-12-13: the same step id in two boxes is fine) |
| Paths outside the workspace, a new box in a file the change removes | as ADR 0036 |
| `signature` both on the box and inside `new`, and different | "differs from the box's `signature`: give the signature once, as the box's `signature`." (inside `new` alone, or the same in both, is accepted as the box's: 2026-12-13) |

Two leniencies (2026-12-13), each from the first real eval run, where the agent's intent was clear and the form, not the instructions, gave way: a draft wrapped in a sole top-level `skeleton` object (`{ "skeleton": { "title": … } }`, the java and php proposals) is read as the inner object; and `signature` inside `new` (the rust and kotlin proposals) is the box's signature.

**Warnings** do not refuse and go in the tool result after "Proposed", so the agent can propose again if it wants:
- a new box whose name is defined elsewhere in the workspace ("`RefundPolicy` is also defined in legacy/RefundPolicy.kt");
- a touched box with no steps, no signature change and a note only (that is fine for a small change, but often means steps were left out);
- a planned link that duplicates a computed one ("`refund` already calls `PspGateway.refund`: a step can name the computed call instead").

A step's `call` may also name a computed callee of its own (touched) box as `{ "symbol": … }` in place of a link id: "keeps calling X" needs no planned link.

### 5. Feedback, revisions and how each note is answered

- **Three actions on a step, a part, a box or a planned link:** comment, edit the words, remove. A removed item stays in place, struck through, "you removed"; an edited one shows the user's words, "you edited"; a comment sits under its target, "not sent yet". Each can be discarded before it is sent.
- **Feedback waits** in the daemon (`skeletons/feedback`), never on the agent, and survives a restart. Nothing reaches the agent until Send back (or Approve, section 6).
- **Send back** sends every pending item in one prompt, with the user's overall note and the decisions answered so far. The prompt names each item's id, its target's id and current words, and asks for a revision that keeps ids, applies each item and answers it in `responses`.
- **The next revision** carries `delta` (computed) and `responses` (the agent's). The review marks every added, changed and removed target, and shows each feedback item of the last revision with its outcome (done, done differently, declined) and the agent's note. Removed targets of the last revision stay visible, struck through, until the user moves on.
- **Answers carry over** when the decision is unchanged (question, options, box, step) and the step it sits at is unchanged (0036's `carry_review`, by the new ids). Otherwise it is open again.
- **Comments on decisions** are allowed (a comment target `{ decision }`), for "none of these, because…": they go with the send-back.

### 6. Approve

- **Approve needs every decision answered, and nothing else.** No box has to be seen, opened or read (the maintainer, 2026-12-12: "Approve does not require any box seen. Only decision"). **This removes the "every element seen" gate** of ADR 0035 Decision 9, 0036 and 0054, by the maintainer's decision of 2026-12-12. Seen marks and read marks are gone altogether (the maintainer, the same day: "You can let that 1 of 4 parts seen go. We don't need it."). So:
  - `review.seen`, `skeletons/markSeen` and `skeletons/unmarkSeen` are removed; a stored `seen` is ignored when read;
  - `ReviewGaps` keeps only `unanswered`, and `SKELETON_NOT_REVIEWED` (2304) means only "a decision is open";
  - the footer's reason names only open decisions.
- **Approving with notes** *(not on a board yet)*. Pending feedback does not block Approve. Approving with pending items applies the edits and removals to the approved record and carries the comments as `notes`, which the agent must follow or answer. Approve's label counts them ("Approve · 2 notes"), and its tooltip says that they go with the approval.
- **What approving records:** the `ApprovedSkeleton` (section 3) on the outcome. It is the contract for the drift check.
- **What approving does:** the gate, then the mode switch (ADR 0035 Decision 3, unchanged), then the outcome. **Nothing is written.** The `Approver` hook's file writes, `baseHash`, `SKELETON_CONFLICT` and `written` go. **Error code 2305 is retired again**, and must never be reused.
- **What the agent receives** is the approved record as its instructions, in the next prompt (ADR 0036's outcome path): each box with its signature and members, its steps in order with numbers, which call each step makes, failures and data, the planned and removed links, every decision with its answer (and the user's words), the notes, and which items the user wrote ("the user rewrote step 5: …"). It ends: "Nothing was written. Write the code now. Keep each box's name, place and signature. If the code needs another box, signature or call, propose a new revision first." The same text is the MCP resource `coqo://skeletons/approved` for the session's latest approved revision, so it survives the agent's context compaction.

### 7. Questions in place *(not on a board yet)*

A user who doesn't follow a step can **ask about it without sending the skeleton back**. It is ADR 0016's user thread (`questions/ask`, `author: user`) with a skeleton target in place of a code anchor: `{ skeleton, revision, target }`. The session is prompted with the question, the step's words and id; the review notes that it is still under review and to write nothing (ADR 0036's "still under review"). The agent answers in its turn; the thread shows under the step and streams the reply, as a user thread does in code. The thread is not feedback: it does not go with the send-back, it never blocks Approve, and Resolve closes it. If the answer changes the plan, the user comments or edits, and sends back.

A decision with no fitting option takes a **free-text answer** *(not on a board yet)*: "Or answer in your own words" under the options, as the current decision card does (`answer.text`).

### 8. The drift check and step coverage

**When:** at `publish_walkthrough` (and at `request_review`, PLAN §7.4, once that tool exists), for a session whose skeleton has an approved revision. It also runs on `skeletons/drift { id }`, which the review tab of an approved revision and the session panel call.

**How:** deterministic. Coqo computes the real change map of the walkthrough's scope (`symbols/changeMap`, ADR 0052) and compares it with the approved record:

| Item | When |
|---|---|
| `box_missing` | A new box has no definition with that container and name in its file; a touched box was not changed |
| `box_extra` | A changed symbol of the real map is no box (a new public symbol, or an existing one changed). Private helpers in a box's file count too: the agent explains them in one line |
| `box_not_removed` | A box approved as `remove` still exists |
| `signature_changed` | The real signature of a box differs from the approved one (or from today's, for a touched box with none), whitespace normalised |
| `link_missing` | A planned link has no edge from its `from` to its `to` in the real map |
| `link_unplanned` | The real map has an edge from a box to a symbol that was neither a computed callee nor planned |
| `link_not_removed` | A removed link's edge is still there |
| `change_outside` | A changed hunk in no box: in a file of no box, or outside every box's definition (imports and top-level lines of a box's file are not counted) |

**The best source available.** The real map is computed at check time with the index and, for each language whose server is ready then, the server's call hierarchy (#1264); it waits for no server beyond #1264's budget. The report records `sources` per language, as the map does.

**Likely links:** the index matches some calls by name only (ADR 0052), and it misses calls through typed receivers in several languages (#1260 to #1262). An item that rests on a link the index only guessed (likely, and no server confirmed it), or on the absence of an edge where the source has a call site of that name, or where the server was not ready and the language's index is known to miss such calls, is `cant_confirm`, not `differs`: "can't confirm `refundPartial` → `LedgerClient.post`: the index matches it by name only and no language server was ready". An edge the server confirmed counts as certain. A search cut at its cap (#1263) makes its `link_missing` items `cant_confirm`. A box in an `unchecked` language gets `cant_confirm` for its links, and only its definition is checked.

**Signatures** come from a definition's declaration text with its body taken out (tree-sitter, `coqo-syntax`), per mapped language; a language without it compares names only and says so.

**Step coverage.** A step that is not a call can't be proven from the graph. So **each approved step must be referenced by a walkthrough step** whose anchors lie inside the definition that the box became. The walkthrough draft gains `skeleton_refs: [id]` per step (box, part or step ids; a box or part id covers all its steps). Approved steps no walkthrough step covers are listed in `uncovered`, as the coverage guard lists hunks. A step whose box is `box_missing` is uncovered.

**Flagged, not blocked.** The agent sees the report first: `publish_walkthrough`'s result leads with `DRIFT: n items` and lists each with its id, after the coverage guard's lines. For each the agent either fixes the code, or explains it: the walkthrough draft's `drift_notes: [{ item, text }]` (one line). Publishing again recomputes the report and keeps explanations by item id. The user sees every item, the explained ones with the agent's line, in the walkthrough player's drift banner and the session panel's count. Nothing is refused.

**The map review and the drift check ship together** (#1256): a map without the check would be trust again.

**Evals** (`crates/evals`): per language the index maps, a scenario measures the first-try validity of proposals (refusals per proposal and their rules), and one measures drift after the build (items per kind, `differs` against `cant_confirm`). They are reported, not gated, until the numbers settle.

### 9. Stored skeletons in the older forms

The map replaces the older forms outright (the maintainer, 2026-12-13: there are no users to keep them working for). There is no `form` field and no read-only review of older revisions:

- **A row stored by an older Coqo** (code, ADR 0054; text, ADR 0051) still loads without an error: its fields the map does not have are ignored, so it is a revision with no boxes. It cannot be approved (the daemon refuses: "has no boxes (it is from an older Coqo): send it back for a new revision"); sending it back works, and the agent is asked to propose it again as a map.
- A session's next proposal is the next revision of the same skeleton, in the map form.

### 10. Providers, plan mode and terminal mode

- **Claude Code over ACP:** unchanged from ADR 0035. `propose_skeleton` is read-only and is the plan approval in `plan`; approving switches the mode and the outcome is the next prompt.
- **Terminal mode** (ADR 0059): unchanged. The session stays in the user's mode; the skill and the tool make it stop, and file changes while a revision is open are flagged.
- **Codex** (ADR 0060): it gets no skill and no guide yet, so the tool's description, its schema (with a description on every field) and the refusal texts must carry every rule by themselves. `skeleton.mode = always` uses Codex's `read-only` mode as plan mode, as today.
- **The Coqo plugin's skill** (`coqo-skeleton`) and `/coqo:skeleton` are rewritten for the map: explore with the graph tool, name touched symbols, add new boxes with signatures, steps and parts, calls named, decisions at steps, ids kept across revisions, responses to every item. The plugin's version goes up.

### 11. What the old review offered, and where it is now

Declutter rule 1 says no action, state or information goes without the maintainer. The maintainer removed the proposed code and the seen gate on purpose. Everything else:

| The 0054 review had | In the map review |
|---|---|
| The proposed code, per file, in the diff view | **Removed by the maintainer** (no code); signatures and a new type's members remain |
| Editing the proposal as code (Edit, Save, Cancel, Revert to proposal, "edited by you") | **Removed with the code.** Edit the words of a step, part, box note or signature, and **discard** an item in place of Revert |
| Comments on lines (review threads, PENDING, Edit, Discard) | Comments on a step, part, box, link or decision, "not sent yet", editable and discardable |
| r2 vs r1 comparison | Marks on what r2 added, changed and removed, and each note's outcome (section 5). Hovering a changed step shows its r1 words |
| r2 vs working tree comparison | **Needs the maintainer's call.** With no proposed text there is nothing to diff against the tree; the computed side of the map is the working tree as it is. Proposed: dropped |
| Seen ticks, "n of m seen", Next unseen, "every element seen" in Approve | **Removed by the maintainer** (2026-12-12) |
| Large-skeleton banner and **Suggest a split** | Kept: above 12 boxes in the change or 80 steps, "A large skeleton: 14 boxes · 96 steps", Suggest a split opens Send back with the note |
| Intent (summary) and the side panel's fold | Kept: Intent, Decisions, and the link legend, in the same foldable panel |
| Decisions list with "n of m answered", decision card (options, own words, Clear answer, Open in chat, Done) | Kept: the list in the side panel, the card under its step |
| The proposing session's open questions ("2 questions" in the header, cards in the side panel) | Kept, in the header and the side panel |
| "Claude Code in plan mode · read-only" chip | Kept in the header |
| Refusal banner, older-form banner | The refusal banner is kept; older revisions have no review of their own (section 9) |
| Closed revision's state line in the footer | Kept |
| Send back with a note field; Approve's tooltip | Kept; Approve's tooltip says what approving records and that nothing is written |
| The file list's change letters and +/− counts | The header's counts (in the change, new, callers, called) and each file group's "new file" |
| Chat card counts ("5 files · 7 elements · …") | "4 boxes · 16 steps · 2 decisions" |
| `skeleton.mode` chip | Unchanged |
| The approve `mode` choice | Unchanged |

## Consequences

- **The shape comes first.** The user sees the change, its callers and its calls at a glance, and opens only the boxes they want to read. Approval rests on the decisions, which are the user's to make.
- **What is drawn grey is a fact or labelled likely; what is blue is the agent's and was checked against the index.** The agent cannot invent a symbol that the review draws as real.
- **No code before approval.** Approval writes nothing, cannot conflict, and leaves no stub in the worktree. The agent writes all of the code, from the approved record. This is ADR 0051's cost again (the agent writes the logic from words), paid for by the structure, the signatures and the drift check, which 0051 did not have.
- **The drift check makes it a contract**, with step coverage as the walkthrough's job. Its precision is the graph's: more `cant_confirm` where the index can't see the calls (Rust's generic types, PHP's injected services, TS/JS typed receivers and JSX, #1260 to #1262) until the resolver fixes land, and fewer where a language server is ready (#1264).
- **Proposals cost more structure, not more tokens than code did.** The ids and responses make revisions explicit. Coqo optimises understanding and confidence, not tokens.
- **Removed:** the code draft and its checks, `skeletons/edit`'s `stub`, the `Approver`'s writes, 2305, `written`, `edits`, `review.seen` and its methods, the seen tracker, the `TODO(skeleton):` tint, the code editor in the review, the code review in the diff view (`SkeletonDiffSource`) and `SkeletonForm`.
- **Protocol:** `skeletons/create` takes the new draft; `skeletons/feedback { id, revision, op: add | update | discard, item }`; `skeletons/approve` takes `withNotes`; `skeletons/sendBack` takes the note only (the items are stored); `skeletons/refreshGraph`; `skeletons/drift`; `questions/ask` with a skeleton target. The schema and the MCP resource are regenerated.

## Open questions

- **Many boxes (10 to 20) in the middle column** crowd the links. Needs a board. Options: (a) fold a file group to one node with its count, links bundled to it, open on click; (b) draw links only for the hovered or selected box above a threshold, with the rest as short stubs at the column edge; (c) a list mode for the middle column; (d) the split suggestion lower. Proposed: (a) and (b) together, (d) unchanged.
- **Rust as a planning base.** The measurement called Rust "not yet good enough to plan on" (#1260). Should a Rust skeleton say so in the map's header until #1260 lands, or wait for a ready rust-analyzer (#1264)? Proposed: the header's per-language source line says "Rust: index, callers of generic types not found", and nothing is refused.

### Chosen here, not yet decided by the maintainer

Each is this ADR's default until the maintainer says otherwise:

1. **"About seven"** is a hard 7: eight steps at one level are refused; at most 7 parts; branches at most 3 levels deep.
2. **Ids chosen by the agent:** box, link and decision ids in one namespace across the skeleton; part, step and failure ids per box (amended 2026-12-13; the first rule was one namespace for everything).
3. **The index still building:** wait up to 10 s, then refuse with "call again".
4. **A language the index doesn't map:** the box is accepted as `unchecked` (no computed links, drift `cant_confirm`), not refused.
5. **A new box named like an existing symbol:** refused in the same container, a warning elsewhere in the workspace.
6. **A removed link the graph doesn't know** (the index left the call out): accepted and drawn with "not on the graph", not refused.
7. **Editing a planned link** means changing where it ends.
8. **The user may edit a signature** (a box's `field: signature`).
9. **Approving with notes** is allowed: edits and removals are applied to the approved record, comments go as notes.
10. **Questions in place** are ADR 0016's user threads with a skeleton target.
11. **Large skeleton:** above 12 boxes or 80 steps.
12. **r2 vs working tree** is dropped (nothing to diff).
13. **Code revisions (0054)** load as revisions without boxes, cannot be approved and can be sent back (replaced 2026-12-13 by the maintainer's decision; section 9).
14. **The approved record** is also the MCP resource `coqo://skeletons/approved`.
15. **The agent explains drift** with `drift_notes` in the walkthrough draft.
16. **Step coverage** needs a walkthrough step anchored inside the box's real definition; a box or part id covers all its steps.
17. **Private helpers** the build adds are `box_extra`, explained in a line, not exempt.
18. **Every sent feedback item needs a response** in the next revision, or the revision is refused.
19. **Data reads and writes** are words, not checked against the index.
20. **The graph is kept as proposed** and refreshed only when the user chooses Refresh; a difference is announced in the header, never applied under the user's eyes.
21. **Computed links** use `text_subtle` (the boards' grey is not a token).
22. **Limits:** 40 boxes, 120 links, 60 steps a box, 20 decisions.

### As built (#1266, #1267)

Choices the build made where this ADR is silent, each the simplest that holds, to be confirmed:

19. **Approving with pending feedback needs `withNotes`.** Without it the daemon refuses, so no item the user did not see counted goes along.
20. **A removed step** takes its branches and its failures with it; a decision at it becomes a decision on its box. **A removed box** takes its links and decisions; a step that called a removed link calls nothing.
21. **A link edit's new end** is a box id or `path:Name` of an existing symbol, checked against the index when it is written and again at approval.
22. **Feedback ids** are `f1`, `f2`, … across the skeleton's revisions; a discarded item never left the review, so its id is free again.
23. **A planned link must start at a box** (as a removed one must): a call from a symbol outside the change is not the change's.
24. **A step's `{ symbol }` call in an unchecked box** is refused: Coqo cannot see that box's calls, so it needs a planned link.
25. **Link ends and graph nodes** are keyed `<root>:<path>:<Container.name>:<startLine>` (`GraphEnd::Node`); a box is `GraphEnd::Box(id)`.

### As built (#1272): the drift check

Daemon side only; the drift banner and the session panel's count are #1274. Choices made where this ADR is silent, to be confirmed:

26. **Where it runs.** `publish_walkthrough` (`walkthroughs/create`) of a session with an approved revision computes the report and stores it on the walkthrough (`drift`); `skeletons/drift { id, revision? }` (daemon token) computes it again, against the session's latest walkthrough published since the approval, else the work tree of the first box's root against `HEAD` (then `walkthrough` is absent and `uncovered` is empty: coverage is not checked without a walkthrough). `request_review` does not exist yet.
27. **The real map** is the scope's diff (the coverage guard's hunks) plus the map of named symbols (`symbols/namedMap`, with #1264's server merge) around each box's definition as it is now, not `symbols/changeMap`: the same engine, but it also sees the calls of boxes that did not change and is not cut by the change map's limit on changed symbols. Definitions are read from the work tree (open buffers first) even for a `commits` or `pr` scope.
28. **`box_extra` and `change_outside`.** A changed line inside a definition that is neither a box, inside a box, nor holds a box is `box_extra` for its innermost definition, once per symbol; a changed line outside every definition, in a file with no box (or in a language the index doesn't map), is `change_outside`, once per file. Lines only removed count where they sit only when both neighbouring lines are in the same definition. **Tests are left out of both** (a test file or a Rust `tests` module): the walkthrough covers them.
29. **`link_unplanned`** looks at calls of functions, methods and constructors only; a use of a type, field or constant is not a call. A call of another box with no planned link counts.
30. **`cant_confirm`** when the item rests on a call the index matched by name only and no server confirmed (or one disputed), on a missing call whose callee's name is in the box's code while no ready server answered for that language (with "and the search was cut" when the map was truncated), on a graph that failed, or on a box in a language the index doesn't map (only names are looked for: a name not in the file is `differs`). A planned link from or to a `box_missing` box is not reported again, and a removed box's links are not checked.
31. **Item ids** are `d` and 8 hex digits of an FNV-1a hash of the kind and its subject (the box or link id; `box>callee` for `link_unplanned`; root, path and qualified name for `box_extra`; root and path for `change_outside`), never line numbers.
32. **Explanations.** `drift_notes` (`[{ item, text }]`, one line, ≤ 300 characters, one per item) are stored on the walkthrough and kept by item id when it is published again: a note the new draft does not repeat stays. A note for an item that is gone is kept too, in case it comes back.
33. **`skeleton_refs`** naming no box, part or step of the approved record, and `skeleton_refs` or `drift_notes` in a session without an approved skeleton, refuse the walkthrough (it is the agent's typo, not drift). A step covers its branches too. Since 2026-12-13 a ref is `b1` (a box), `b1/p1` (a part) or `b1/s2` (a step); a bare part or step id is refused with the spelling to use ("`s2` is a part or step id: name it with its box, as `b1/s2`").
34. **Coverage anchors** must overlap the definition the box became; a removed box's steps are covered by the reference alone, and an unmapped box's by an anchor anywhere in its file.
35. **The wire** adds to section 3's `DriftItem`: `text` (the item in one sentence), `reason` (why it can't be confirmed), `root`; `lines` is a 0-based `LineRange`. `DriftReport` adds `walkthrough` and `sources` (per language, as the map's).

### As built (#1274): drift in the UI

38. **Where the map gets its report.** The review of an approved revision asks `skeletons/drift { id, revision }` when it opens and whenever the proposing session publishes a walkthrough (`walkthroughs/changes`). A report with no `walkthrough` (nothing published since the approval) is not drawn: the side panel says the check runs when the agent publishes its walkthrough, and **Check now** shows it against the work tree.
39. **A walkthrough's summary carries the report's counts** (`WalkthroughSummary.drift: DriftCounts { skeleton, revision, differs, cantConfirm, explained, uncovered, unavailable }`), so the session panel's stage line needs no extra request.
40. **The walkthrough player's "drift banner"** is a header chip with a floating list, like its coverage chip (#1225), rather than a banner: one row in the header, the items one click away.
41. **Placed and placeless.** An item whose `target` names a box or link of the revision shown is marked there (`link_unplanned` on its box: its callee may be on no column); `box_extra` and `change_outside` are listed in the side panel.

### As built (#1268): the graph over time

42. **The signal is the comparison.** `skeletons/refreshGraph { id, revision, apply? }` computes the revision's graph again (the touched boxes' symbols looked up as they are now, the map of named symbols around them, every existing link end) and returns `GraphChanges` against the graph shown: callers and callees added or gone, calls added or gone between what was there, likely links confirmed or weakened, languages whose server answers now, and `gone` (touched boxes and links whose existing end is no longer in the code). No stored hash or watcher in the daemon: the review asks without `apply` when it shows a revision under review and again on every `fs/changes` of its workspace, one request at a time. A node that is the same symbol keeps its key, so the agent's links still end at it.
43. **`apply` stores the graph as `graph`**, with `gone`; `proposedGraph` never changes. Only a revision under review is refreshed; approving records the graph the user saw.
44. Known limit: the comparison reads the symbol index as it is when asked; a file change it sees before the index does shows on the next change or the next open. What is gone is read from the files themselves and is always current.

### As built (#1277): questions in place

45. **`questions/ask` takes `skeleton: { skeleton, revision, target }`** instead of anchors, and the thread keeps it (`Question.skeleton`; the `questions.skeleton` column, global migration 31). Only a box or a step of a revision under review takes a new thread; code and a skeleton at once are refused. A follow-up may come after the review ended.
46. **The prompt** names the step and its box in their current words ("I'm asking about step 2.1 "…" in box RefundService.refundPartial of the skeleton "Partial refunds" (r2) (pinned on the skeleton map in my editor as thread #7)"), says the skeleton is still under review and nothing is written, and asks for an answer without code or a new revision. Nothing is attached. `ThreadPrompt` parses it back for the chat.
47. **Everywhere a question shows its place**, a thread on a skeleton reads "skeleton r2 · step b1/s5" (`questions::place_of`); the code-only views (gutters, in-code cards, F8) skip it, as they skip a question with no anchor.

### As built (#1275): what the agents are told

36. **Claude** reads the `coqo-skeleton` skill (plugin 0.11.0): `map_symbols` first; boxes, steps, links and decisions as before; after approval, keep each box's name, place and signature or propose a revision first; and a new section, *After the build*: `skeleton_refs` in the walkthrough, `DRIFT:` items fixed or explained in `drift_notes`, nothing blocked. The `coqo-walkthrough` skill names `skeleton_refs` and `drift_notes`; the operating guide (v13) adds "fix or explain each DRIFT item" to `publish_walkthrough`.
37. **Codex** has no skill and no guide (ADR 0060 §7), so the `propose_skeleton` description carries every rule of the form (map_symbols first, no new box that shadows an existing symbol, every planned link named by a step, id rules, responses, build to the approved names and signatures, `skeleton_refs` and drift), and the `coqo-editor` server's instructions carry the four that matter before the tool is loaded: map_symbols first, build as approved or propose a revision, `skeleton_refs`, fix or explain drift. `publish_walkthrough`'s description already names both fields (#1272). Nothing is installed into Codex, and its binary and files are untouched.

### As built (2026-12-13): ids per box and two leniencies, from the first real eval run

48. **What the run showed.** Haiku over the eight mapped languages (docs/evals.md, "Skeleton map") was accepted on the first try 3 times in 8. Its intent was clear every time; it tripped on three things: the same step ids in every box (`id` x18), a draft wrapped in a `skeleton` key (java, php) and `signature` inside `new` (rust, kotlin; `schema` x12 with the wrapper). The form was loosened rather than the instructions lengthened.
49. **Ids.** Box, link and decision ids are one namespace across the skeleton (a step's `call` names a link id, a decision is answered by its id, a `skeleton_refs` entry starts with a box id). Part, step and failure ids are one namespace per box: a failure is referenced only by its own box, and a part and a step share the namespace so that `b1/x` names one thing. The delta keys a part or step by `box/id`, so one moved to another box is removed there and added here. The approved text, the send-back prompt and the tool results name a step as `b1/s2`; the review's element ids and folds are keyed by box and id.
50. **Refs.** `skeleton_refs` spells a part or step with its box, `b1/s2`; a bare box id still covers all its steps.
51. **Leniencies.** The wrapper is unwrapped only when `skeleton` is the draft's sole key and an object. `new.signature` becomes the box's; both given and different is refused. The schema lists `signature` on `new` for that reason. The plugin is 0.12.0.
