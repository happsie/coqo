// SPDX-License-Identifier: Apache-2.0

//! Where services register their Coqo Protocol routes.
//!
//! Each service is a module of this crate with a
//! `register(router: Router, …) -> Router` function that adds its methods
//! and topics, built from the shared [`DaemonContext`]. Add one line per
//! service below. Method types live in `coqo-protocol` so clients share
//! them (see `crates/protocol/src/daemon.rs` for an example).
//!
//! **Every route declares who may call it** with an
//! [`Access`](coqo_protocol::Access) (`method_with`, `notification_with`,
//! `topic_with`); the router checks it before the handler runs. Session
//! tokens (`coqod mcp`) are denied unless the route opens to them, and the
//! tests fail on a route without a declaration or a change to the
//! session-token allowlist (ADR 0007, *Socket security*).

use std::sync::Arc;

use anyhow::Result;
use coqo_protocol::Router;

use crate::buffers::{self, BufferConfig, BufferService};
use crate::change_map;
use crate::daemon::DaemonContext;
use crate::editor::{self, EditorService};
use crate::git::{self, GitService};
use crate::mcp_tools::{self, McpToolService};
use crate::path_moves::{FollowsMoves, PathMoves};
use crate::provenance::{self, Provenance};
use crate::questions::{self, QuestionService};
use crate::search::{self, SearchService};
use crate::settings::{self, SettingsService};
use crate::skeleton_mode::{self, SkeletonModes};
use crate::skeletons::{self, SkeletonService};
use crate::symbols::{self, SymbolService};
use crate::syntax::{self, SyntaxService};
use crate::threads::{self, ThreadService};
use crate::walkthrough_mode::{self, WalkthroughModes};
use crate::walkthroughs::{self, WalkthroughService};
use crate::workspace::{self, WorkspaceService};
use crate::{
    agents, alerts, code_hosts, file_ops, inbox, intellisense, langservers, lsp, lsp_tools,
    methods, mods, orchestrator, path_moves, pr_create, pr_view, pr_walkthrough, pr_worktree, run,
    scratch, secrets, terminal, themes, updates,
};

/// Build the daemon's router. Called once at startup, inside the runtime;
/// an error stops the daemon before it accepts clients.
pub fn router(ctx: &DaemonContext) -> Result<Router> {
    let router = Router::new();
    let router = methods::register(router, ctx);
    let router = updates::register(router, ctx);
    let router = themes::register(router, themes::ThemeDownloads::for_daemon());
    let router = secrets::register(router, ctx.secrets.clone());
    code_hosts::keep_git_hosts(&ctx.code_hosts, ctx.git_hosts.clone(), ctx.shutdown.clone());
    let router = code_hosts::register(router, ctx.code_hosts.clone(), ctx.shutdown.clone());
    // Services, one line each. The workspaces and the settings come first:
    // mods read their own settings when they start (#944).
    let workspaces =
        Arc::new(WorkspaceService::open(ctx.data.clone())?.with_trash(ctx.trash.clone()));
    let router = workspace::register(router, Arc::clone(&workspaces));
    // The daemon stopping frees every workspace's watcher at once (#859).
    {
        let (workspaces, shutdown) = (Arc::downgrade(&workspaces), ctx.shutdown.clone());
        tokio::spawn(async move {
            shutdown.cancelled().await;
            if let Some(w) = workspaces.upgrade() {
                w.stop_watching();
            }
        });
    }
    let settings_service = SettingsService::open(
        &ctx.config_dir,
        Some(ctx.registries.clone()),
        Some(Arc::clone(&workspaces)),
        settings::POLL,
        ctx.shutdown.clone(),
    );
    let router = settings::register(router, Arc::clone(&settings_service));
    // Home (ADR 0057): there before the first client asks for the list.
    crate::home::keep(
        &workspaces,
        &settings_service,
        ctx.data.clone(),
        ctx.shutdown.clone(),
    );
    // Mods (ADR 0055): the lock and the installed mods' manifests (#924),
    // run by the mod host (#926). The daemon stops them as it exits. Their
    // views, events and commands go through the view router (#927); the
    // handler is in place before the first mod starts.
    // Their own settings (#944): in the settings file and the keychain.
    let mod_settings =
        mods::ModSettings::new(Some(Arc::clone(&settings_service)), ctx.secrets.clone());
    let views = mods::ViewRouter::new(&ctx.mod_host);
    // Their tools for agents and their status items (#934), for as long
    // as each process runs.
    let mcp_tool_service = McpToolService::new();
    let mod_tools = mods::ModTools::new(&mcp_tool_service, ctx.mod_host.tool_timeout);
    // Values for open workspaces only (#1021), asked of the service,
    // held weakly as the rest of the mods' wiring is (#859).
    let open_workspaces = Arc::downgrade(&workspaces);
    let status_items = mods::StatusItems::new(
        Arc::new(move |id: String| {
            let workspaces = open_workspaces.clone();
            Box::pin(async move {
                let Some(workspaces) = workspaces.upgrade() else {
                    return false;
                };
                workspaces
                    .get(coqo_protocol::methods::workspace::WorkspaceParams {
                        id: coqo_protocol::methods::workspace::WorkspaceId(id),
                    })
                    .await
                    .is_ok_and(|info| info.open)
            })
        }),
        ctx.mod_host.status_workspaces,
    );
    // A closed workspace's status values go with it (#1000).
    status_items.follow_closings(workspaces.closings(), ctx.shutdown.clone());
    // Mods' writes (#938): served once the services below exist.
    let mod_writes = Arc::new(mods::ModWrites::default());
    let source: Arc<dyn mods::ModSettingsSource> = Arc::new(Arc::clone(&mod_settings));
    // Mods' own keychain names, recorded in the lock (#1018).
    let own_secrets = mods::OwnSecrets::default();
    let mods = mods::Mods::open_full(
        ctx.data.root(),
        |changes| {
            let host = mods::Host::new(changes, ctx.mod_host.clone());
            host.set_settings(source);
            host.set_handler(Arc::new(
                mods::ModDispatch::new(
                    Arc::clone(&views),
                    // What mods may ask for (#928): answered by this router, once
                    // the daemon serves it.
                    Arc::new(
                        mods::ModApi::new(
                            ctx.mod_api.clone(),
                            ctx.auth.daemon_token(),
                            ctx.secrets.clone(),
                        )
                        .with_writes(Arc::clone(&mod_writes))
                        .with_own_secrets(own_secrets.clone()),
                    ),
                )
                .with_tools(Arc::clone(&mod_tools))
                .with_status(Arc::clone(&status_items)),
            ));
            let stopping = Arc::clone(&host);
            ctx.exit_work.on_exit(
                ctx.shutdown.clone(),
                async move { stopping.stop_all().await },
            );
            host
        },
        Arc::new(mods::GitHubIds::for_daemon()),
        mod_settings,
    );
    own_secrets.attach(&mods);
    mods.follow_settings(ctx.shutdown.clone());
    views.attach(&mods, ctx.shutdown.clone());
    mods.on_lifecycle(Arc::clone(&mod_writes) as Arc<dyn mods::ModLifecycle>);
    {
        // The installed mods' names, for their questions' cards.
        let (mods, writes) = (Arc::clone(&mods), Arc::clone(&mod_writes));
        tokio::spawn(async move {
            for m in mods.list().await.mods {
                writes.name_known(&m.id, &m.name);
            }
        });
    }
    let router = mods::register(router, Arc::clone(&mods));
    // Mods' proposed edits (#939): reviewed and resolved by the user.
    let router = mods::writes::register_proposals(router, Arc::clone(&mod_writes));
    let router = mods::views::register(router, Arc::clone(&views));
    let router = mods::status::register(router, status_items);
    // Browsing mods on GitHub (#936): with the signed-in account's token.
    let router = mods::search::register(
        router,
        ctx.data.root(),
        Arc::new(ctx.code_hosts.clone()),
        ctx.mod_host.github_api.clone(),
    );
    let router = mcp_tools::register(router, Arc::clone(&mcp_tool_service));
    // Tools for agents developing a mod in their workspace (#960).
    mods::devtools::register(
        &mcp_tool_service,
        Arc::clone(&mods),
        Arc::clone(&workspaces),
        views,
        ctx.mod_host.view_wait,
    );
    // The upstream check of git mods (#932): 60 s after start, then daily,
    // while `mods.check_for_updates` is on. It never updates a mod.
    mods.start_upstream_checks(
        mods::UpstreamConfig::new(
            {
                let settings = Arc::clone(&settings_service);
                move || mods::check_for_updates_on(&settings)
            },
            {
                let hosts = ctx.code_hosts.clone();
                move || mods::link_hosts(hosts.clone())
            },
        ),
        ctx.shutdown.clone(),
    );
    // Scratch files (#673): untitled note tabs, kept per workspace.
    let router = scratch::register(
        router,
        scratch::ScratchService::new(Arc::clone(&workspaces), ctx.data.clone()),
    );
    // Everything keyed by a path follows a rename (issue #288).
    let moves = PathMoves::new();
    let editor_service = EditorService::new(Arc::clone(&workspaces));
    moves.follow(Arc::clone(&editor_service) as Arc<dyn FollowsMoves>);
    let router = editor::register(router, editor_service);
    // Who changed which file (#286): fed by the sessions and the agents'
    // file writes, served once the buffers exist.
    let (signals, signal_rx) = provenance::channel();
    let sessions = agents::open(
        ctx,
        &signals,
        skeleton_mode::default_source(Arc::clone(&settings_service)),
        agents::effort_source(Arc::clone(&settings_service)),
        walkthrough_mode::default_source(Arc::clone(&settings_service)),
    )?;
    let router = agents::register(router, sessions.clone());
    let router = skeleton_mode::register(
        router,
        SkeletonModes::new(sessions.clone(), &settings_service, ctx.shutdown.clone()),
    );
    let router = walkthrough_mode::register(
        router,
        WalkthroughModes::new(sessions.clone(), &settings_service, ctx.shutdown.clone()),
    );
    let git_service = GitService::new(Arc::clone(&workspaces), ctx.registries.clone());
    let router = git::register(router, Arc::clone(&git_service));
    let buffers = BufferService::new(
        Arc::clone(&workspaces),
        ctx.data.clone(),
        BufferConfig::default(),
    );
    ctx.agent_fs.set(Arc::new(
        agents::BufferFs::new(Arc::clone(&buffers)).with_provenance(signals.clone()),
    ));
    let provenance = Provenance::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        Some(Arc::clone(&buffers)),
        sessions.clone(),
        &signals,
        signal_rx,
    )?;
    moves.follow(Arc::clone(&provenance) as Arc<dyn FollowsMoves>);
    let router = provenance::register(router, provenance);
    buffers::flush_on_shutdown(&buffers, ctx.shutdown.clone());
    let questions = QuestionService::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        Arc::clone(&buffers),
        Some(sessions.clone()),
    )?;
    moves.follow(Arc::clone(&questions) as Arc<dyn FollowsMoves>);
    let router = questions::register(router, Arc::clone(&questions));
    let skeletons = SkeletonService::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        Some(sessions.clone()),
        Some(Arc::clone(&questions)),
    )?;
    // Approving switches the session's mode before the agent hears of it
    // (#275); it writes nothing (ADR 0064).
    skeletons.on_resolved(skeletons::Approver::new(Some(sessions.clone())));
    // Linked to the code graph once it is built, below.
    let skeletons_for_maps = Arc::clone(&skeletons);
    let router = skeletons::register(router, Arc::clone(&skeletons));
    // The orchestrator's tools (ADR 0057, epic #986): daemon tools scoped
    // by the caller's workspace, so they add no session routes.
    // Bound, not a temporary, so other services can share it.
    let orchestrator_cx = orchestrator::Orchestrator::new(
        Arc::clone(&workspaces),
        sessions.clone(),
        Arc::clone(&git_service),
        Arc::clone(&skeletons),
        Arc::clone(&settings_service),
    );
    orchestrator::register(&mcp_tool_service, &orchestrator_cx);
    // Parents hear when their children are done or waiting (#992).
    orchestrator::wake::spawn(Arc::clone(&orchestrator_cx), ctx.shutdown.clone());
    let alert_service = alerts::open(
        ctx,
        sessions.clone(),
        Arc::clone(&questions),
        Arc::clone(&skeletons),
    )?;
    let router = alerts::register(router, Arc::clone(&alert_service));
    questions
        .mods_with(Arc::downgrade(&mod_writes) as std::sync::Weak<dyn questions::ModQuestions>);
    mod_writes.set(mods::writes::WriteServices {
        workspaces: Arc::clone(&workspaces),
        buffers: Arc::clone(&buffers),
        git: Arc::clone(&git_service),
        questions,
        alerts: Arc::clone(&alert_service),
        moves: Arc::clone(&moves),
    });
    // The PR Inbox (#104): polls the code-host accounts, raises alerts.
    let inbox_service = inbox::open(
        ctx,
        Arc::clone(&workspaces),
        Arc::clone(&settings_service),
        alert_service,
    )?;
    // Their local worktrees, on demand (#108).
    let pr_worktrees = pr_worktree::open(
        ctx,
        Arc::clone(&inbox_service),
        Arc::clone(&workspaces),
        Arc::clone(&settings_service),
        Arc::new(pr_worktree::LiveGuards {
            sessions: sessions.clone(),
            buffers: Arc::clone(&buffers),
        }),
    );
    let polled_inbox = Arc::clone(&inbox_service);
    let router = pr_worktree::register(
        inbox::register(router, inbox_service),
        Arc::clone(&pr_worktrees),
    );
    // The PR view (#106): one change request, read from its code host.
    let pr_service = pr_view::PrService::new(Arc::clone(&ctx.git_hosts));
    let router = pr_view::register(router, Arc::clone(&pr_service));
    // Opening a change request from a root's branch (#755).
    let router = pr_create::register(
        router,
        pr_create::PrCreateService::new(Arc::clone(&git_service), Arc::clone(&ctx.git_hosts)),
    );
    let thread_service = ThreadService::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        Arc::clone(&git_service),
        Some(sessions.clone()),
    )?;
    moves.follow(Arc::clone(&thread_service) as Arc<dyn FollowsMoves>);
    // Change requests' review threads live on their hosts (#257), kept in
    // step with the inbox's poller.
    thread_service.attach_hosts(Arc::clone(&ctx.git_hosts));
    threads::host::follow_inbox(
        Arc::clone(&thread_service),
        polled_inbox,
        ctx.shutdown.clone(),
    );
    let router = threads::register(router, Arc::clone(&thread_service));
    let walkthrough_service = WalkthroughService::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        Arc::clone(&buffers),
        Some(sessions.clone()),
        Some(Arc::clone(&git_service)),
    )?;
    moves.follow(Arc::clone(&walkthrough_service) as Arc<dyn FollowsMoves>);
    // The drift check (ADR 0064 §8): a walkthrough of a session with an
    // approved skeleton is compared with it, and `skeletons/drift` reads
    // the session's latest walkthrough.
    walkthrough_service.link_skeletons(Arc::clone(&skeletons));
    skeletons.link_walkthroughs(&walkthrough_service);
    // PR walkthroughs (#109): published in a PR's worktree, linked to it.
    walkthrough_service.link_prs(Arc::clone(&pr_worktrees) as Arc<dyn walkthroughs::PrIndex>);
    // Attached to the PR (#234): only for workspaces that opted in.
    walkthrough_service.link_attach(
        crate::pr_attach::PrAttachments::new(Arc::clone(&pr_service))
            as Arc<dyn walkthroughs::PrAttach>,
    );
    let router = pr_walkthrough::register(
        router,
        pr_walkthrough::PrWalkthroughs::new(
            pr_service,
            Arc::clone(&walkthrough_service),
            Arc::clone(&workspaces),
            pr_worktrees,
        ),
    );
    let router = walkthroughs::register(router, walkthrough_service);
    let router = search::register(
        router,
        SearchService::new(
            Arc::clone(&workspaces),
            Arc::clone(&buffers),
            ctx.registries.clone(),
        ),
    );
    // Language servers (#47): they mirror the open buffers and write
    // through them.
    let lsp_service = lsp::LspService::new(
        coqo_lsp_client::ManagerConfig {
            registry: coqo_lsp_client::Registry::builtin(),
            // rust-analyzer's target dirs live here (#453).
            data_dir: Some(ctx.data.root().to_path_buf()),
            // The user's own installs in known places (the IntelliJ server in
            // a VS Code extension, #460).
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(std::path::PathBuf::from),
            ..coqo_lsp_client::ManagerConfig::default()
        },
        Arc::clone(&buffers),
        Arc::clone(&workspaces),
        Some(Arc::clone(&settings_service)),
        Some(ctx.data.root().join("language-servers")),
        ctx.shutdown.clone(),
    );
    let lsp_manager = Arc::clone(lsp_service.manager());
    // Idle with nothing attached: no language server runs on (#1111).
    lsp_service.release_when_idle(ctx.idle.clone());
    // The daemon waits for its servers to be down before it exits: a
    // runtime dropped under them would kill only each group's leader.
    {
        let manager = Arc::clone(&lsp_manager);
        ctx.exit_work.on_exit(
            ctx.shutdown.clone(),
            async move { manager.shutdown().await },
        );
    }
    // Installing missing servers under the data folder (#452, ADR 0045):
    // the bolt's installer and Settings' Language servers page.
    let langservers_service = langservers::LangServers::for_daemon(
        ctx.data.root().join("language-servers"),
        Some(Arc::clone(&settings_service)),
    );
    langservers_service.attach(lsp_service.manager());
    langservers_service.attach_workspaces(Arc::clone(&workspaces));
    // What servers need before they start (#687): JDKs, Maven, a Gradle
    // wrapper checked against gradle.org. Runtimes no server used for a
    // month go.
    lsp_service.set_provider(langservers_service.clone());
    {
        let s = langservers_service.clone();
        tokio::spawn(async move { s.sweep_runtimes().await });
    }
    let router = langservers::register(router, langservers_service.clone());
    // The ⚡ bolt (#48): which languages' servers run.
    let intellisense_service = intellisense::IntellisenseService::new(
        Arc::clone(&lsp_service),
        Arc::clone(&workspaces),
        Some(Arc::clone(&settings_service)),
        Arc::new(langservers_service),
        intellisense::IntellisenseConfig::default(),
        ctx.shutdown.clone(),
    );
    let router = intellisense::register(router, Arc::clone(&intellisense_service));
    // The agents' navigation tools (#451) run in the daemon: `lsp/*` takes
    // the daemon token only.
    lsp_tools::register(
        &mcp_tool_service,
        Arc::clone(&lsp_service),
        Arc::clone(&workspaces),
        Arc::new(lsp_tools::BoltPolicy(intellisense_service)),
    );
    // The change map asks the ready servers too (#1264).
    let lsp_for_maps = Arc::clone(&lsp_service);
    let router = lsp::register(router, lsp_service);
    path_moves::follow_outside_renames(&workspaces, Arc::clone(&moves));
    let workspaces_for_symbols = Arc::clone(&workspaces);
    let workspaces_for_runs = Arc::clone(&workspaces);
    let router = file_ops::register(router, workspaces, Arc::clone(&buffers), moves);
    let router = syntax::register(router, SyntaxService::new(Arc::clone(&buffers)));
    // The workspace symbol index (#301): follows every file index.
    let symbol_service = SymbolService::new(
        Arc::clone(&workspaces_for_symbols),
        Arc::clone(&buffers),
        Some(ctx.data.clone()),
        ctx.shutdown.clone(),
    );
    // With a bolt on, its servers' `workspace/symbol` merge in (#47).
    symbol_service.add_provider(Arc::new(symbols::LspSymbols::new(
        lsp_manager,
        Arc::clone(&workspaces_for_symbols),
        Arc::clone(&buffers),
    )));
    // The change map (spike #798): the diff's symbols, callers and callees.
    let change_maps =
        change_map::ChangeMaps::new(git_service, Arc::clone(&symbol_service), Some(lsp_for_maps));
    // A skeleton is checked against the index and its graph computed with it
    // (ADR 0064).
    skeletons_for_maps.link_graph(Arc::clone(&change_maps));
    let router = change_map::register(router, change_maps);
    let router = symbols::register(router, symbol_service);
    let router = buffers::register(router, buffers);
    // One set of terminals: the `terminal/*` routes and ACP agents' commands
    // (issue #185) share it, so agents' commands show in `terminal/list`.
    let terminals = terminal::Terminals::for_daemon(ctx);
    // A session moves to its agent's own CLI in one of them (#1081).
    sessions.set_cli_terminals(Arc::new(terminal::CliTerminalService::new(
        terminals.clone(),
    )));
    let title: Arc<terminal::SessionTitle> =
        Arc::new(move |id| sessions.snapshot(id).ok()?.info.title);
    ctx.agent_terminals
        .set(Arc::new(terminal::AgentTerminalService::new(
            terminals.clone(),
            title,
        )));
    // Run configurations (ADR 0066): each run is one of these terminals.
    let runs = run::RunService::new(
        workspaces_for_runs.clone(),
        terminals.clone(),
        ctx.data.root(),
        &ctx.data.global_db(),
    );
    runs.follow_removals(workspaces_for_runs.closings(), ctx.shutdown.clone());
    // The agents' run tools (#1320): the same runs, in the caller's reach.
    run::tools::register(
        &mcp_tool_service,
        &run::tools::RunTools::new(Arc::clone(&runs), Arc::clone(&orchestrator_cx)),
    );
    let router = run::register(router, runs);
    let router = terminal::register(router, terminals);
    Ok(router)
}

#[cfg(test)]
pub(crate) mod tests;
