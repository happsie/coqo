// SPDX-License-Identifier: Apache-2.0

//! The MCP side: an `rmcp` server handler over a [`ToolRegistry`].

use std::sync::Arc;

use coqo_protocol::Client;
use coqo_protocol::methods::skeletons;
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceId};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ProgressNotificationParam,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Tool as McpTool, ToolAnnotations,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler};

use crate::SERVER_NAME;
use crate::registry::{ToolContext, ToolDefinition, ToolError, ToolRegistry};

/// What the agent is told about this server (it lands in its context, so it
/// stays short). Generic code tools are the harness's (ADR 0014).
pub(crate) const INSTRUCTIONS: &str = "Coqo is the desktop editor the user works in; this server \
     connects you to it, for the Coqo workspace this session belongs to. Keep using your own \
     tools to read, search and edit files and to run commands: Coqo sees your edits. Use these \
     tools for what only the editor knows or can do. When you work through a task of several \
     steps, call set_status at the start of each step and with state \"done\" at the end \
     (\"blocked\" when you need the user). When a choice is the user's (a product value, \
     anything they call their decision or are unsure about), do not decide it: call ask_question anchored to the lines it affects (it blocks until \
     answered, or use wait:false and await_answer later). But when a skill or the user says \
     how to ask (AskUserQuestion, or a question in the chat), ask that way; Coqo pins it to \
     code itself. Before you write a change that touches more than one file, adds files or \
     public symbols, changes a signature or adds logic with more than one decision point, \
     propose its skeleton with propose_skeleton and end your turn: the user's review comes back \
     as their next message (not for a fix inside one function, a rename or formatting; their tests are not a second file); in plan \
     mode, call this instead of writing a plan or calling ExitPlanMode. Call map_symbols \
     first; once the skeleton is approved, build it keeping each box's name, place and \
     signature, or propose a new revision first; then publish_walkthrough names its ids in \
     skeleton_refs (a step with its box: `b1/s2`), and you fix or explain each drift item its result lists. Also: \
     editor_context first when the user says \"this\", \"here\", \"the selection\" or \"the \
     open file\"; editor_reveal to show the user code you are talking about or just changed; \
     ask_question for any other question about specific code; annotate to pin a non-blocking \
     note to lines; publish_walkthrough when you finish a change, before \
     saying it is done; reply_to_review once per thread when the user sends you a code review \
     from Coqo; find_symbol before grepping for \
     where a class, function or field is defined, and find_references_approx for its uses (by \
     name, without types); map_symbols for what calls, and is called by, the code you plan to \
     change. Paths are absolute or relative to a \
     workspace root; \
     lines and columns are 1-based. Other tools here come from Coqo mods and say when to use \
     them. With list_projects and start_agent you orchestrate agents in other worktrees: never \
     answer their questions or reviews, the user does; their notes arrive as prompts, so do not \
     poll; push or merge their branches only when the user asks, never with force.";

impl EditorServer {
    /// `coqo://skeletons/approved`: the session's latest approved skeleton,
    /// as the agent's instructions (ADR 0064 §6).
    async fn approved_skeleton(&self) -> Result<String, ErrorData> {
        let internal =
            |e: coqo_protocol::ProtocolError| ErrorData::internal_error(e.to_string(), None);
        let found = self
            .daemon
            .request::<skeletons::Approved>(skeletons::ApprovedParams {
                workspace: self.workspace.clone(),
                session: self.session.to_string(),
            })
            .await
            .map_err(internal)?;
        let Some(s) = found.skeleton else {
            return Ok("This session has no approved skeleton.".to_owned());
        };
        let ws = self
            .daemon
            .request::<wsm::Get>(wsm::WorkspaceParams {
                id: self.workspace.clone(),
            })
            .await
            .ok();
        Ok(crate::tools::skeleton::outcome_text(&s, ws.as_ref()))
    }
}

/// Serves the registry's tools to one agent.
#[derive(Clone)]
pub(crate) struct EditorServer {
    registry: ToolRegistry,
    daemon: Client,
    workspace: WorkspaceId,
    session: Arc<str>,
}

impl EditorServer {
    pub(crate) fn new(
        registry: ToolRegistry,
        daemon: Client,
        workspace: WorkspaceId,
        session: &str,
    ) -> Self {
        Self {
            registry,
            daemon,
            workspace,
            session: session.into(),
        }
    }
}

fn to_mcp(def: ToolDefinition) -> McpTool {
    let mut tool = McpTool::new(def.name, def.description, Arc::new(def.input_schema));
    if let Some(title) = def.title {
        tool = tool.with_title(title);
    }
    if def.read_only || def.closed_world {
        let mut annotations = ToolAnnotations::new();
        if def.read_only {
            annotations = annotations.read_only(true);
        }
        if def.closed_world {
            annotations = annotations.open_world(false);
        }
        tool = tool.with_annotations(annotations);
    }
    tool
}

impl ServerHandler for EditorServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .registry
            .definitions()
            .into_iter()
            .map(to_mcp)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.as_ref();
        let Some(tool) = self.registry.get(name) else {
            return Err(ErrorData::invalid_params(
                format!("unknown tool: {name}"),
                None,
            ));
        };
        let mut cx = ToolContext::new(
            self.daemon.clone(),
            self.workspace.clone(),
            self.session.as_ref(),
        );
        if let Some(token) = context.meta.get_progress_token() {
            let peer = context.peer.clone();
            cx = cx.with_progress(Arc::new(move |progress, total, message| {
                let mut param = ProgressNotificationParam::new(token.clone(), progress);
                if let Some(total) = total {
                    param = param.with_total(total);
                }
                if let Some(message) = message {
                    param = param.with_message(message);
                }
                let peer = peer.clone();
                Box::pin(async move {
                    if let Err(e) = peer.notify_progress(param).await {
                        tracing::debug!(error = %e, "cannot send progress");
                    }
                })
            }));
        }
        let args = request.arguments.unwrap_or_default();
        let definition = tool.definition();
        let call = async {
            if !definition.checks_own_arguments {
                crate::schema::validate_arguments(&definition.input_schema, &args)
                    .map_err(ToolError::InvalidArguments)?;
            }
            tool.call(&cx, args).await
        };
        let result = tokio::select! {
            result = call => result,
            () = context.ct.cancelled() => {
                return Err(ErrorData::internal_error("cancelled", None));
            }
        };
        let result = match result {
            Ok(output) => {
                let mut result = CallToolResult::success(vec![ContentBlock::text(output.text)]);
                result.structured_content = output.structured;
                result
            }
            Err(e) => {
                tracing::debug!(tool = name, error = %e, "tool call failed");
                CallToolResult::error(vec![ContentBlock::text(e.to_string())])
            }
        };
        Ok(result.into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(
            crate::resources::all()
                .iter()
                .map(|r| {
                    Resource::new(r.uri, r.name)
                        .with_title(r.title)
                        .with_description(r.description)
                        .with_mime_type(r.mime_type)
                        .with_size(r.text.len() as u64)
                })
                .chain(std::iter::once(
                    Resource::new(skeletons::APPROVED_URI, "skeleton-approved.md")
                        .with_title("The approved skeleton")
                        .with_description(
                            "This session's latest approved skeleton as your instructions: \
                             its boxes, numbered steps, calls, links, decisions with their \
                             answers and the user's notes. Read it again after your context \
                             was compacted.",
                        )
                        .with_mime_type("text/markdown"),
                ))
                .collect(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        if request.uri == skeletons::APPROVED_URI {
            let text = self.approved_skeleton().await?;
            let contents = ResourceContents::TextResourceContents {
                uri: skeletons::APPROVED_URI.to_owned(),
                mime_type: Some("text/markdown".to_owned()),
                text,
                meta: None,
            };
            return Ok(ReadResourceResult::new(vec![contents]).into());
        }
        let Some(r) = crate::resources::all()
            .iter()
            .find(|r| r.uri == request.uri)
        else {
            return Err(ErrorData::resource_not_found(
                format!("no resource {}", request.uri),
                None,
            ));
        };
        let contents = ResourceContents::TextResourceContents {
            uri: r.uri.to_owned(),
            mime_type: Some(r.mime_type.to_owned()),
            text: r.text.to_owned(),
            meta: None,
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        // Tell the agent whenever the registry changes from here on.
        let mut changes = self.registry.subscribe();
        changes.mark_unchanged();
        let peer = context.peer;
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                if peer.notify_tool_list_changed().await.is_err() {
                    break;
                }
            }
        });
    }
}
