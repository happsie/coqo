# 56. Navigation asks a running server first, even while it loads

- **Status:** Accepted
- **Date:** 2026-12-05
- **Issue:** #947 (Epic #617). Amends §3 of [ADR 0049](0049-language-servers-defaults-and-layering.md) ("the server first when Ready"). PLAN §7.1.1.

## Context

ADR 0049 §3 routes go to definition, declaration, type definition, implementation and references by the bolt row's state. Only a *Ready* server's answer is used. While a server is *starting* or *indexing* (loading the project), the symbol index answers at once, and the server's answer, which was still asked for so that a sleeping server wakes, is dropped.

In real use, that window is most of the time a user spends in a big project:

- **rust-analyzer** is Ready only once it reports `quiescent`, after `cargo metadata`, the build scripts and the proc macros. On Coqo's own repository that takes minutes on a cold target folder. Meanwhile it answers definitions in milliseconds: the maintainer's log from 2026-12-04 shows four Ctrl+clicks on `Vec::new` answered at once with the right place in the standard library, and none of them moved the editor. Then Rust was turned off.
- **JDT LS** and **kotlin-lsp** stay *indexing* for the whole import of a large Maven or Gradle project. They answer about the files they have already read.

Run through the UI with real servers (`jvm_click_in_the_ui` with `COQO_CLICK_EARLY=1`), clicks during that window ended as "No definition found yet", as a picker of 18 guesses, or as a jump to the wrong type of the same name ("a best guess"), while the server held the exact answer.

## Decision

- **A running server is asked first in every state but off, missing, installing and crashed.** A Ready server is waited for as before.
- **A starting or loading server is waited for at most 3 s** (`LOADING_WAIT`). When it answers with something useful in that time, its answer is used and labelled as the server's. When it finds nothing, fails or is slower, the symbol index answers, and the notice says the server is still loading, as before.
- Off, missing, installing or crashed: the index answers at once, as before.
- Everything else in ADR 0049 §3 stands: a Ready server's failure falls back to the index and keeps the error, and every answer says who gave it.

## Consequences

- A click lands on the exact place as soon as the server can answer, not once it says it is Ready.
- While a server is loading, a click it can't answer waits up to 3 s before the index's guess shows. The "Finding…" chip shows from 100 ms, as for any slow request.
- A loading server's answer can be incomplete: references found before the import ends may miss files. A non-empty answer is still used, because the index's references are approximate too.
- The outline and the palette's `@` symbols still wait for Ready (unchanged).
