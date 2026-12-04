// SPDX-License-Identifier: Apache-2.0

//! `symbols/changeMap` (spike #798): the work tree's change as a map of
//! symbols. The hunks come from git as the coverage guard computes them
//! (`walkthroughs::coverage`, untracked files included), the symbols,
//! callers and callees from the symbol index ([`coqo_symbols::changemap`]).

use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_git::Side;
use coqo_protocol::methods::editor::{Position, Range};
use coqo_protocol::methods::symbols::{
    self as sm, ChangeMapEdge, ChangeMapNode, ChangeMapParams, ChangeMapResult, ChangeRole,
};
use coqo_protocol::methods::walkthroughs::WholeFile;
use coqo_protocol::methods::workspace::RootId;
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_symbols::FileKey;
use coqo_symbols::changemap::{EdgeConfidence, Hunk, MapLimits, Role};

use crate::git::GitService;
use crate::symbols::SymbolService;
use crate::syntax::wire_kind;
use crate::walkthroughs::coverage::{self, HunksError};

/// How long the callers search may take.
const BUDGET: Duration = Duration::from_secs(8);

/// The service behind `symbols/changeMap`.
#[derive(Debug)]
pub struct ChangeMaps {
    git: Arc<GitService>,
    symbols: Arc<SymbolService>,
}

impl ChangeMaps {
    pub fn new(git: Arc<GitService>, symbols: Arc<SymbolService>) -> Arc<Self> {
        Arc::new(Self { git, symbols })
    }

    /// `symbols/changeMap`.
    pub async fn change_map(&self, p: ChangeMapParams) -> Result<ChangeMapResult, ErrorObject> {
        let started = Instant::now();
        let base = p.base.clone().unwrap_or_else(|| "HEAD".to_owned());
        let side = Side::Rev(base.clone());
        let hunks = self
            .git
            .with_repo(&p.workspace, p.root, move |repo| {
                Ok(coverage::scope_hunks(repo, &side, &Side::Worktree, true))
            })
            .await?;
        let empty = |why: String| ChangeMapResult {
            base: base.clone(),
            nodes: Vec::new(),
            edges: Vec::new(),
            files: 0,
            unmapped_hunks: 0,
            more_changed: 0,
            ambiguous_calls: 0,
            truncated: false,
            indexing: false,
            unavailable: Some(why),
            elapsed_ms: 0,
        };
        let hunks = match hunks {
            Ok(h) => h,
            Err(HunksError::TooMany(n)) => {
                return Ok(empty(format!(
                    "{n} files changed; more than {} are not mapped",
                    coverage::MAX_FILES
                )));
            }
            Err(HunksError::Git(e)) => {
                return Ok(empty(format!(
                    "the diff could not be computed: {}",
                    e.message
                )));
            }
        };
        // Per file, its hunks in the new text's lines.
        let mut changed: Vec<(FileKey, Vec<Hunk>)> = Vec::new();
        for h in hunks {
            if matches!(h.whole_file, Some(WholeFile::Deleted | WholeFile::Binary)) {
                continue;
            }
            let lines = if h.new_lines == 0 {
                (h.new_start.saturating_sub(1), h.new_start)
            } else {
                (h.new_start, h.new_start + h.new_lines - 1)
            };
            let hunk = Hunk {
                lines,
                added: h.new_lines,
                removed: h.old_lines,
            };
            let key = FileKey::new(p.root.0, h.path.as_str());
            match changed.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(hunk),
                None => changed.push((key, vec![hunk])),
            }
        }
        let files = u32::try_from(changed.len()).unwrap_or(u32::MAX);
        let (map, indexing) = self
            .symbols
            .change_map(
                &p.workspace,
                changed,
                MapLimits {
                    deadline: Some(Instant::now() + BUDGET),
                    ..MapLimits::default()
                },
            )
            .await?;
        let pos = |q: coqo_symbols::Pos| Position::new(q.line, q.character);
        let nodes = map
            .nodes
            .into_iter()
            .map(|n| {
                let end = coqo_symbols::Pos::new(
                    n.start.line,
                    n.start.character + n.name.chars().count() as u32,
                );
                ChangeMapNode {
                    root: RootId(n.file.root),
                    path: n.file.path.to_string(),
                    container: n.container,
                    kind: wire_kind(n.kind),
                    language: n.language.to_owned(),
                    range: Range::new(pos(n.start), pos(end)),
                    start_line: n.lines.0,
                    end_line: n.lines.1,
                    role: match n.role {
                        Role::Changed => ChangeRole::Changed,
                        Role::Caller => ChangeRole::Caller,
                        Role::Callee => ChangeRole::Callee,
                    },
                    added: n.added,
                    removed: n.removed,
                    more_callers: n.more_callers,
                    test: n.test,
                    name: n.name,
                }
            })
            .collect();
        let edges = map
            .edges
            .into_iter()
            .map(|e| ChangeMapEdge {
                from: e.from as u32,
                to: e.to as u32,
                confidence: match e.confidence {
                    EdgeConfidence::Resolved => sm::EdgeConfidence::Resolved,
                    EdgeConfidence::Ranked => sm::EdgeConfidence::Ranked,
                },
                sites: e.sites,
            })
            .collect();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            elapsed_ms,
            files,
            files_searched = map.files_searched,
            "change map"
        );
        Ok(ChangeMapResult {
            base,
            nodes,
            edges,
            files,
            unmapped_hunks: map.unmapped_hunks,
            more_changed: map.more_changed,
            ambiguous_calls: map.ambiguous_calls,
            truncated: map.truncated,
            indexing,
            unavailable: None,
            elapsed_ms,
        })
    }
}

/// Register `symbols/changeMap` (daemon token only).
pub fn register(router: Router, svc: Arc<ChangeMaps>) -> Router {
    router.method_with::<sm::ChangeMap, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&svc);
        async move { s.change_map(p).await }
    })
}
