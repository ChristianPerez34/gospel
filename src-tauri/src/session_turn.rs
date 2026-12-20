use crate::agents::{AgentDefinition, AgentOrchestration};
use crate::harness_profile::{
    resolve_custom_agent_profile, ActiveWorkspaceContext, CustomAgentProfileRequest, HarnessProfile,
};
use crate::llm::{
    self, LlmError, ReasoningPayload, ReasoningPhase, StreamCompletionResult, StreamEvent,
};
use crate::models::ModelRegistry;
use crate::session_store::{SessionNote, VerificationNoteAction};
use crate::skills::{self, RunSkillScriptTool, Skill};
use crate::subagent::{SubagentKind, SubagentStep};
use crate::trace;
use crate::trace::observable_tool_arguments;
use crate::verification::{VerificationResult, VerificationStatus};
use rig::completion::message::Message;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};

#[cfg(test)]
use crate::conversation::transcript::build_display_transcript;
#[cfg(test)]
use crate::conversation::transcript::{
    failure_turn_persistence, merge_display_transcripts, successful_turn_persistence,
};
use crate::conversation::transcript::{FailedTurn, EMPTY_RESPONSE_FALLBACK};

#[derive(Debug, Clone, Deserialize)]
pub struct InvokedSkillRequest {
    pub name: String,
    #[serde(default)]
    pub args: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DelegatedAgentRequest {
    pub name: String,
    pub task: String,
}

pub struct StreamingTurnRequest {
    pub run_id: String,
    pub provider: String,
    pub prompt: String,
    pub model: String,
    pub variant: Option<String>,
    pub session_id: Option<String>,
    pub invoked_skill: Option<InvokedSkillRequest>,
    pub agent_id: Option<String>,
    pub delegated_agent: Option<DelegatedAgentRequest>,
    pub delegate_provider: String,
    pub delegate_model: String,
    pub delegate_api_key: String,
}

pub type SessionTurnFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub struct StreamingTurnDependencies<'a> {
    /// The concrete Session Store backing the Conversation. `None` only in
    /// degraded/local-only operation, where nothing is persisted.
    pub store: Option<&'a crate::session_store::SessionStore>,
    pub workspace: &'a dyn SessionTurnWorkspace,
    pub credentials: &'a dyn SessionTurnCredentials,
    pub sessions: &'a dyn SessionTurnSessions,
    pub skills: &'a dyn SessionTurnSkills,
    pub agents: &'a dyn SessionTurnAgents,
    pub llm: &'a dyn SessionTurnLlm,
    pub events: &'a dyn SessionTurnEvents,
    pub verification: &'a dyn SessionTurnVerification,
    pub memory: &'a dyn SessionTurnMemory,
}

pub trait SessionTurnWorkspace: Send + Sync {
    fn active_workspace_selection(&self) -> Option<ActiveWorkspaceSelection>;

    fn validate_workspace_path(&self, workspace_path: &Path) -> Result<(), String>;
}

pub trait SessionTurnCredentials: Send + Sync {
    fn api_key(&self, provider: &str) -> Result<String, LlmError>;
}

pub trait SessionTurnSessions: Send + Sync {
    fn validate_workspace_binding(
        &self,
        session_id: &str,
        active_workspace_id: Option<&str>,
    ) -> Result<(), String>;

    fn unresolved_notes(&self, session_id: &str) -> Vec<SessionNote>;

    fn update_model_selection(
        &self,
        session_id: &str,
        provider: &str,
        model: &str,
        variant: Option<&str>,
    ) -> Result<(), String>;
}

pub trait SessionTurnSkills: Send + Sync {
    fn load_skills(&self, workspace_path: Option<&Path>) -> Vec<Skill>;
}

pub trait SessionTurnAgents: Send + Sync {
    fn load_agents(&self, workspace_path: Option<&Path>) -> Vec<AgentDefinition>;
}

pub struct SessionTurnStreamRequest<'a> {
    pub provider: &'a str,
    pub prompt: &'a str,
    pub model: &'a str,
    pub variant: Option<&'a str>,
    pub api_key: &'a str,
    pub delegate_provider: &'a str,
    pub delegate_model: &'a str,
    pub delegate_api_key: &'a str,
    pub workspace: Option<ActiveWorkspaceContext>,
    pub chat_history: Vec<Message>,
    pub matched_skills_section: Option<String>,
    pub invoked_skill_section: Option<String>,
    pub memory_section: Option<String>,
    pub skill_script_tool: Option<RunSkillScriptTool>,
    pub custom_profile: Option<HarnessProfile>,
    /// Conversation id forwarded to providers that accept a session header
    /// (OpenCode Go) for routing and prompt-cache optimization.
    pub session_id: Option<&'a str>,
    /// Streaming run id for this turn. Approval wrappers tag broker requests
    /// with it so the frontend can route approval events to the session's
    /// own live turn instead of whichever session is focused.
    pub run_id: Option<&'a str>,
}

pub trait SessionTurnLlm: Send + Sync {
    fn stream_completion<'a>(
        &'a self,
        request: SessionTurnStreamRequest<'a>,
        on_event: Box<dyn FnMut(SessionTurnEvent) + Send + 'a>,
    ) -> SessionTurnFuture<'a, Result<StreamCompletionResult, LlmError>>;
}

pub trait SessionTurnEvents: Send + Sync {
    fn emit_stream_event(
        &self,
        session_id: &str,
        role: &str,
        run_id: &str,
        event: &SessionTurnEvent,
    );
    fn trace_done(
        &self,
        session_id: &str,
        role: &str,
        response_length: usize,
        prompt_tokens: usize,
        response_tokens: usize,
        tool_calls: usize,
    );
    fn trace_error(&self, session_id: &str, role: &str, error: &LlmError);
    fn emit_done(
        &self,
        run_id: &str,
        response: &str,
        prompt_tokens: usize,
        response_tokens: usize,
        tool_calls: usize,
    );
    fn emit_error(&self, run_id: &str, error: &LlmError);
}

pub trait SessionTurnVerification: Send + Sync {
    fn schedule_verification(&self, job: VerificationJobRequest);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRecallRequest {
    pub prompt: String,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryIngestJobRequest {
    pub display_transcript: String,
    pub session_id: String,
    pub workspace_id: Option<String>,
}

pub trait SessionTurnMemory: Send + Sync {
    fn recall(&self, request: MemoryRecallRequest) -> Result<Option<String>, String>;
    fn schedule_ingest(&self, job: MemoryIngestJobRequest);
}

pub struct NoOpMemory;

impl SessionTurnMemory for NoOpMemory {
    fn recall(&self, _request: MemoryRecallRequest) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn schedule_ingest(&self, _job: MemoryIngestJobRequest) {}
}

// ============================================================================
// Consolidated Deep Turn Orchestrator Seams (ADR-0004, ADR-0005, CONTEXT.md)
// ============================================================================

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSummary {
    pub full_response: String,
    pub prompt_tokens: usize,
    pub response_tokens: usize,
    pub tool_calls: usize,
}

#[allow(dead_code)]
pub trait TurnPersistenceAdapter: Send + Sync {
    fn activate_draft_if_needed(&self, session_id: &str) -> Result<(), String>;
    fn save_turn_success(
        &self,
        session_id: &str,
        user_prompt: &str,
        assistant_reply: &str,
        model_history: Option<&str>,
    ) -> Result<(), String>;
    fn save_turn_failure(
        &self,
        session_id: &str,
        user_prompt: &str,
        error_message: &str,
    ) -> Result<(), String>;
    fn save_turn_stopped(
        &self,
        session_id: &str,
        user_prompt: &str,
        stopped_reason: &str,
    ) -> Result<(), String>;
}

impl<T: TurnPersistenceAdapter + ?Sized> TurnPersistenceAdapter for std::sync::Arc<T> {
    fn activate_draft_if_needed(&self, session_id: &str) -> Result<(), String> {
        (**self).activate_draft_if_needed(session_id)
    }

    fn save_turn_success(
        &self,
        session_id: &str,
        user_prompt: &str,
        assistant_reply: &str,
        model_history: Option<&str>,
    ) -> Result<(), String> {
        (**self).save_turn_success(session_id, user_prompt, assistant_reply, model_history)
    }

    fn save_turn_failure(
        &self,
        session_id: &str,
        user_prompt: &str,
        error_message: &str,
    ) -> Result<(), String> {
        (**self).save_turn_failure(session_id, user_prompt, error_message)
    }

    fn save_turn_stopped(
        &self,
        session_id: &str,
        user_prompt: &str,
        stopped_reason: &str,
    ) -> Result<(), String> {
        (**self).save_turn_stopped(session_id, user_prompt, stopped_reason)
    }
}

#[allow(dead_code)]
pub trait TurnEventEmitter: Send + Sync {
    fn emit_event(&self, session_id: &str, run_id: &str, event: &SessionTurnEvent);
}

impl<T: TurnEventEmitter + ?Sized> TurnEventEmitter for std::sync::Arc<T> {
    fn emit_event(&self, session_id: &str, run_id: &str, event: &SessionTurnEvent) {
        (**self).emit_event(session_id, run_id, event)
    }
}

#[allow(dead_code)]
pub trait TurnLlmAdapter: Send + Sync {
    fn stream_turn<'a>(
        &'a self,
        prompt: &'a str,
        on_event: Box<dyn FnMut(SessionTurnEvent) + Send + 'a>,
    ) -> SessionTurnFuture<'a, Result<StreamCompletionResult, LlmError>>;
}

#[allow(dead_code)]
pub struct TurnOrchestrator<P, E, L> {
    pub persistence: P,
    pub emitter: E,
    pub llm: L,
}

#[allow(dead_code)]
impl<P: TurnPersistenceAdapter, E: TurnEventEmitter, L: TurnLlmAdapter> TurnOrchestrator<P, E, L> {
    pub fn new(persistence: P, emitter: E, llm: L) -> Self {
        Self {
            persistence,
            emitter,
            llm,
        }
    }

    pub async fn execute_turn(
        &self,
        session_id: &str,
        run_id: &str,
        prompt: &str,
    ) -> Result<TurnSummary, LlmError> {
        let _ = self.persistence.activate_draft_if_needed(session_id);

        let emitter_ref = &self.emitter;
        let result = self
            .llm
            .stream_turn(
                prompt,
                Box::new(move |evt| {
                    emitter_ref.emit_event(session_id, run_id, &evt);
                }),
            )
            .await;

        match result {
            Ok(completion) => {
                let history_json = completion
                    .history
                    .as_ref()
                    .map(|h| serde_json::to_string(h).unwrap_or_default());
                self.persistence
                    .save_turn_success(
                        session_id,
                        prompt,
                        &completion.full_response,
                        history_json.as_deref(),
                    )
                    .map_err(LlmError::ProviderError)?;

                Ok(TurnSummary {
                    full_response: completion.full_response,
                    prompt_tokens: completion.prompt_tokens,
                    response_tokens: completion.response_tokens,
                    tool_calls: completion.tool_calls,
                })
            }
            Err(LlmError::ControlledStop(reason)) => {
                self.persistence
                    .save_turn_stopped(session_id, prompt, &reason)
                    .ok();
                Err(LlmError::ControlledStop(reason))
            }
            Err(err) => {
                let err_msg = err.to_string();
                self.persistence
                    .save_turn_failure(session_id, prompt, &err_msg)
                    .ok();
                Err(err)
            }
        }
    }
}

pub async fn run_streaming_turn(
    deps: StreamingTurnDependencies<'_>,
    request: StreamingTurnRequest,
) -> Result<String, llm::LlmErrorDto> {
    let events = deps.events;
    let error_run_id = request.run_id.clone();
    match run_streaming_turn_inner(deps, request).await {
        Ok(run_id) => Ok(run_id),
        Err(error) => {
            // Every terminal failure takes this one exit, whether validation
            // failed before the stream or the provider failed mid-stream.
            events.emit_error(&error_run_id, &error);
            Err(error.to_dto())
        }
    }
}

async fn run_streaming_turn_inner(
    deps: StreamingTurnDependencies<'_>,
    request: StreamingTurnRequest,
) -> Result<String, LlmError> {
    let active_workspace = deps.workspace.active_workspace_selection();
    let workspace_resolution =
        resolve_streaming_active_workspace(deps.workspace, active_workspace).await;
    let workspace_path = workspace_resolution.workspace_path.clone();
    let workspace_context = workspace_resolution.tool_context.clone();

    tracing::debug!(
        "streaming turn workspace path: {}",
        workspace_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<none>".to_string())
    );

    let api_key = deps.credentials.api_key(&request.provider)?;

    if let Some(sid) = &request.session_id {
        if let Err(e) = deps
            .sessions
            .validate_workspace_binding(sid, workspace_resolution.workspace_id.as_deref())
        {
            return Err(LlmError::ProviderError(e.to_string()));
        }
    }
    let resolved_model_variant = ModelRegistry::resolve_model_variant(
        &request.provider,
        &request.model,
        request.variant.as_deref(),
    );
    if let Some(sid) = request.session_id.as_deref() {
        deps.sessions
            .update_model_selection(
                sid,
                &request.provider,
                &request.model,
                resolved_model_variant.variant.as_deref(),
            )
            .map_err(LlmError::ProviderError)?;
    }

    let chat_history = request
        .session_id
        .as_deref()
        .and_then(|sid| {
            deps.store.map(|store| {
                crate::conversation::Conversation::for_session(store, sid).continuation()
            })
        })
        .unwrap_or_default();

    let all_skills = deps.skills.load_skills(workspace_path.as_deref());
    let session_agent = match request.agent_id.as_deref() {
        Some(name) => {
            if workspace_path.is_none() {
                return Err(LlmError::ProviderError(
                    "custom agents require an active workspace".to_string(),
                ));
            }
            let agents = deps.agents.load_agents(workspace_path.as_deref());
            Some(
                agents
                    .into_iter()
                    .find(|agent| agent.name == name)
                    .ok_or_else(|| {
                        LlmError::ProviderError(format!(
                            "agent '{name}' was not found in .agents/agents"
                        ))
                    })?,
            )
        }
        None => None,
    };
    let custom_profile = match session_agent
        .as_ref()
        .filter(|agent| agent.orchestration.is_none())
    {
        Some(agent) => {
            let workspace_path = workspace_path.as_ref().expect("checked above");
            let attached_skills_section = {
                let attached: Vec<&Skill> = all_skills
                    .iter()
                    .filter(|skill| agent.skills.iter().any(|name| name == &skill.name))
                    .collect();
                if attached.is_empty() {
                    None
                } else {
                    let mut section = String::from("## Attached Skills\n\n");
                    for skill in attached {
                        section.push_str(&format!("### {}\n\n{}\n\n", skill.name, skill.body));
                    }
                    Some(section)
                }
            };
            Some(resolve_custom_agent_profile(CustomAgentProfileRequest {
                agent: agent.clone(),
                workspace_path: workspace_path.clone(),
                run_id: request.run_id.clone(),
                attached_skills_section,
            }))
        }
        None => None,
    };
    // An orchestrated session agent is a pipeline, not a conversational
    // profile: every prompt becomes an implicit @agent delegation.
    let effective_delegation = request.delegated_agent.clone().or_else(|| {
        session_agent
            .as_ref()
            .filter(|agent| agent.orchestration.is_some())
            .map(|agent| DelegatedAgentRequest {
                name: agent.name.clone(),
                task: request.prompt.clone(),
            })
    });
    let effective_prompt = match effective_delegation.as_ref() {
        Some(delegation) => {
            let agents = deps.agents.load_agents(workspace_path.as_deref());
            match agents
                .into_iter()
                .find(|agent| agent.name == delegation.name)
            {
                Some(agent) => {
                    let (agent_provider, agent_model) = match agent.model.as_ref() {
                        Some(model) => (
                            model.provider(&request.provider).to_string(),
                            model.model_name().to_string(),
                        ),
                        None => (request.provider.clone(), request.model.clone()),
                    };
                    let agent_api_key = if agent_provider == request.provider {
                        api_key.clone()
                    } else {
                        deps.credentials.api_key(&agent_provider)?
                    };
                    let Some(workspace_path) = workspace_path.as_ref() else {
                        return Err(LlmError::ProviderError(
                            "delegated agents require an active workspace".to_string(),
                        ));
                    };
                    let workspace = ActiveWorkspaceContext {
                        workspace_path: workspace_path.clone(),
                        source_edit_allowed: false,
                    };
                    let delegation_run_id =
                        format!("{}-delegated-{}", request.run_id, delegation.name);
                    let delegation_tool_id = format!("delegate-{}", request.run_id);
                    let trace_sid = request.session_id.as_deref().unwrap_or("").to_string();
                    deps.events.emit_stream_event(
                        &trace_sid,
                        "main",
                        &request.run_id,
                        &SessionTurnEvent::ToolCall {
                            id: delegation_tool_id.clone(),
                            name: "delegate_agent".to_string(),
                            arguments: json!({
                                "agent": delegation.name,
                                "task": delegation.task,
                            }),
                        },
                    );
                    let report = match agent.orchestration {
                        Some(orchestration) => {
                            let (worker_provider, worker_model) = match agent.worker_model.as_ref()
                            {
                                Some(model) => (
                                    model.provider(&agent_provider).to_string(),
                                    model.model_name().to_string(),
                                ),
                                None => (agent_provider.clone(), agent_model.clone()),
                            };
                            let worker_api_key = if worker_provider == request.provider {
                                api_key.clone()
                            } else if worker_provider == agent_provider {
                                agent_api_key.clone()
                            } else {
                                deps.credentials.api_key(&worker_provider)?
                            };
                            let on_event = |event: SessionTurnEvent| {
                                deps.events.emit_stream_event(
                                    &trace_sid,
                                    "main",
                                    &request.run_id,
                                    &event,
                                );
                            };
                            match orchestration {
                                AgentOrchestration::Sweep => crate::bounty::sweep::run_sweep(
                                    &crate::bounty::sweep::SweepRequest {
                                        agent: &agent,
                                        task: &delegation.task,
                                        lead_provider: &agent_provider,
                                        lead_model: &agent_model,
                                        lead_api_key: &agent_api_key,
                                        worker_provider: &worker_provider,
                                        worker_model: &worker_model,
                                        worker_api_key: &worker_api_key,
                                        workspace: &workspace,
                                        run_id: &delegation_run_id,
                                        session_id: request.session_id.as_deref(),
                                    },
                                    &on_event,
                                )
                                .await
                                .unwrap_or_else(|error| format!("Sweep failed: {error}")),
                                AgentOrchestration::CodeReview => {
                                    crate::review::orchestrator::run_code_review(
                                        &crate::review::orchestrator::CodeReviewRequest {
                                            agent: &agent,
                                            task: &delegation.task,
                                            lead_provider: &agent_provider,
                                            lead_model: &agent_model,
                                            lead_api_key: &agent_api_key,
                                            worker_provider: &worker_provider,
                                            worker_model: &worker_model,
                                            worker_api_key: &worker_api_key,
                                            workspace: &workspace,
                                            run_id: &delegation_run_id,
                                            session_id: request.session_id.as_deref(),
                                        },
                                        &on_event,
                                    )
                                    .await
                                    .unwrap_or_else(|error| format!("Code review failed: {error}"))
                                }
                            }
                        }
                        None => llm::run_delegated_agent(
                            &agent_provider,
                            &agent_model,
                            &agent_api_key,
                            &workspace,
                            &agent,
                            &delegation.task,
                            &delegation_run_id,
                            request.session_id.as_deref(),
                        )
                        .await
                        .unwrap_or_else(|error| format!("Delegation failed: {error}")),
                    };
                    deps.events.emit_stream_event(
                        &trace_sid,
                        "main",
                        &request.run_id,
                        &SessionTurnEvent::ToolResult {
                            id: delegation_tool_id,
                            name: "delegate_agent".to_string(),
                            result: report.clone(),
                        },
                    );
                    format!(
                        "## Delegated report from @{}\n\n{}\n\n---\n\n{}",
                        delegation.name, report, request.prompt
                    )
                }
                None => format!(
                    "## Delegated report from @{}\n\nDelegation failed: agent not found.\n\n---\n\n{}",
                    delegation.name, request.prompt
                ),
            }
        }
        None => request.prompt.clone(),
    };
    let unresolved_notes = if let Some(sid) = request.session_id.as_deref() {
        deps.sessions.unresolved_notes(sid)
    } else {
        Vec::new()
    };
    let prompt_preparation = prepare_prompt(
        &effective_prompt,
        &all_skills,
        request.invoked_skill.as_ref(),
        &unresolved_notes,
    );
    if let Some(name) = prompt_preparation.unknown_invoked_skill.as_deref() {
        tracing::warn!("Unknown skill '{}'; proceeding as normal turn", name);
    }
    let skill_script_tool = skill_script_tool(&all_skills, workspace_path.clone());
    let memory_section = match deps.memory.recall(MemoryRecallRequest {
        prompt: request.prompt.clone(),
        session_id: request.session_id.clone(),
        workspace_id: workspace_resolution.workspace_id.clone(),
    }) {
        Ok(section) => section.filter(|value| !value.trim().is_empty()),
        Err(error) => {
            tracing::warn!(
                "Memory recall failed for session {}: {}",
                request.session_id.as_deref().unwrap_or("<none>"),
                error
            );
            None
        }
    };

    let trace_sid = request.session_id.clone().unwrap_or_default();
    let trace_role = request
        .agent_id
        .clone()
        .unwrap_or_else(|| "main".to_string());
    let trace_role_for_closure = trace_role.clone();
    let events = deps.events;
    let workspace_for_verify = workspace_context.clone();
    let run_id = request.run_id;
    let run_id_for_closure = run_id.clone();
    let result = deps
        .llm
        .stream_completion(
            SessionTurnStreamRequest {
                provider: &request.provider,
                prompt: &prompt_preparation.effective_prompt,
                model: &request.model,
                variant: request.variant.as_deref(),
                api_key: &api_key,
                delegate_provider: &request.delegate_provider,
                delegate_model: &request.delegate_model,
                delegate_api_key: &request.delegate_api_key,
                workspace: workspace_context,
                chat_history,
                matched_skills_section: prompt_preparation.matched_skills_section.clone(),
                invoked_skill_section: prompt_preparation.invoked_skill_section.clone(),
                memory_section,
                skill_script_tool,
                custom_profile,
                session_id: request.session_id.as_deref(),
                run_id: Some(run_id.as_str()),
            },
            Box::new(move |event| {
                events.emit_stream_event(
                    &trace_sid,
                    &trace_role_for_closure,
                    &run_id_for_closure,
                    &event,
                );
            }),
        )
        .await;

    match result {
        Ok(stream_result) => {
            deps.events.trace_done(
                request.session_id.as_deref().unwrap_or(""),
                &trace_role,
                stream_result.full_response.len(),
                stream_result.prompt_tokens,
                stream_result.response_tokens,
                stream_result.tool_calls,
            );
            let fallback = stream_result
                .full_response
                .trim()
                .is_empty()
                .then_some(EMPTY_RESPONSE_FALLBACK);
            if let (Some(sid), Some(store)) = (&request.session_id, deps.store) {
                match crate::conversation::Conversation::for_session(store, sid)
                    .record_turn_success(Some(&request.prompt), &stream_result)
                {
                    Ok(Some(display_transcript)) => {
                        deps.memory.schedule_ingest(MemoryIngestJobRequest {
                            display_transcript,
                            session_id: sid.clone(),
                            workspace_id: workspace_resolution.workspace_id.clone(),
                        });
                    }
                    Ok(None) => {}
                    Err(e) => {
                        tracing::warn!("Failed to persist session {}: {}", sid, e);
                    }
                }
            }

            let response_for_verify = stream_result.full_response.clone();
            deps.events.emit_done(
                &run_id,
                fallback.unwrap_or(&response_for_verify),
                stream_result.prompt_tokens,
                stream_result.response_tokens,
                stream_result.tool_calls,
            );

            if let Some(job) = verification_job_request(
                &request.provider,
                &request.model,
                &api_key,
                workspace_for_verify.as_ref(),
                &response_for_verify,
                &prompt_preparation.effective_prompt,
                request.session_id.as_deref(),
                &run_id,
                stream_result.source_edit_succeeded,
            ) {
                deps.verification.schedule_verification(job);
            }

            Ok(run_id.clone())
        }
        Err(e) => {
            deps.events
                .trace_error(request.session_id.as_deref().unwrap_or(""), &trace_role, &e);
            if let Some(sid) = &request.session_id {
                let failed_turn = FailedTurn {
                    display_prompt: &request.prompt,
                    model_prompt: &prompt_preparation.effective_prompt,
                    error: &e,
                };
                if let Some(store) = deps.store {
                    if let Err(error) = crate::conversation::Conversation::for_session(store, sid)
                        .record_failure(failed_turn)
                    {
                        tracing::warn!("Failed to persist failed session {} turn: {}", sid, error);
                    }
                }
            }
            Err(e)
        }
    }
}

async fn resolve_streaming_active_workspace(
    workspace: &dyn SessionTurnWorkspace,
    selection: Option<ActiveWorkspaceSelection>,
) -> ResolvedActiveWorkspaceContext {
    let probe = match selection {
        Some(selection) => match workspace.validate_workspace_path(&selection.path) {
            Ok(()) => ActiveWorkspaceProbe::Valid { selection },
            Err(reason) => {
                tracing::warn!(
                    "workspace tools unavailable for {}: {}",
                    selection.path.display(),
                    reason
                );
                ActiveWorkspaceProbe::Invalid { selection, reason }
            }
        },
        None => ActiveWorkspaceProbe::NoWorkspace,
    };

    resolve_active_workspace_context(probe)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptPreparation {
    pub effective_prompt: String,
    pub matched_skills_section: Option<String>,
    pub invoked_skill_section: Option<String>,
    pub unknown_invoked_skill: Option<String>,
}

pub fn prepare_prompt(
    prompt: &str,
    all_skills: &[Skill],
    invoked_skill: Option<&InvokedSkillRequest>,
    unresolved_notes: &[SessionNote],
) -> PromptPreparation {
    let (matched_skills_section, invoked_skill_section, effective_prompt, unknown_invoked_skill) =
        if let Some(invoked) = invoked_skill {
            match all_skills.iter().find(|skill| skill.name == invoked.name) {
                Some(skill) => {
                    let preamble = skills::format_invoked_skill_preamble(skill);
                    let user_msg = invoked
                        .args
                        .as_deref()
                        .map(|args| args.trim().to_string())
                        .filter(|args| !args.is_empty())
                        .unwrap_or_else(|| prompt.to_string());
                    (None, Some(preamble), user_msg, None)
                }
                None => (None, None, prompt.to_string(), Some(invoked.name.clone())),
            }
        } else {
            let matched = skills::match_skills(prompt, all_skills);
            (
                skills::format_skills_preamble_section(&matched),
                None,
                prompt.to_string(),
                None,
            )
        };

    PromptPreparation {
        effective_prompt: append_unresolved_notes(effective_prompt, unresolved_notes),
        matched_skills_section,
        invoked_skill_section,
        unknown_invoked_skill,
    }
}

pub fn skill_script_tool(
    all_skills: &[Skill],
    workspace_path: Option<PathBuf>,
) -> Option<RunSkillScriptTool> {
    let scriptable: Vec<_> = all_skills
        .iter()
        .filter(|skill| !skill.scripts.is_empty())
        .cloned()
        .collect();

    if scriptable.is_empty() {
        None
    } else {
        Some(RunSkillScriptTool {
            available_skills: scriptable,
            workspace_path,
            command_approval: None,
        })
    }
}

fn append_unresolved_notes(prompt: String, unresolved_notes: &[SessionNote]) -> String {
    if unresolved_notes.is_empty() {
        return prompt;
    }

    let concerns_text: Vec<String> = unresolved_notes
        .iter()
        .map(|note| format!("- [{}] {}", note.note_type, note.content))
        .collect();

    format!(
        "{}\n\n## Previous Verification Concerns\nThe following issues were flagged by the verification agent in a previous response. Please address these if applicable:\n{}",
        prompt,
        concerns_text.join("\n")
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SessionTurnEvent {
    RetryReset {
        text: String,
        reasoning_ids: Vec<String>,
    },
    TextToken(String),
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolResult {
        id: String,
        name: String,
        result: String,
    },
    Reasoning {
        id: String,
        text: String,
        phase: ReasoningPhase,
    },
    LoopWarning {
        count: usize,
        tool_name: String,
    },
    LoopStopped {
        count: usize,
        tool_name: String,
        message: String,
    },
    ModelVariantWarning {
        kind: String,
        provider: String,
        model: String,
        variant: String,
        message: String,
    },
    Subagent {
        parent_id: String,
        agent: SubagentKind,
        step: SubagentStep,
    },
}

impl From<StreamEvent> for SessionTurnEvent {
    fn from(event: StreamEvent) -> Self {
        match event {
            StreamEvent::RetryReset {
                text,
                reasoning_ids,
            } => Self::RetryReset {
                text,
                reasoning_ids,
            },
            StreamEvent::Text(token) => SessionTurnEvent::TextToken(token),
            StreamEvent::ToolCall {
                id,
                name,
                arguments,
            } => SessionTurnEvent::ToolCall {
                id,
                name,
                arguments,
            },
            StreamEvent::ToolResult { id, name, result } => {
                SessionTurnEvent::ToolResult { id, name, result }
            }
            StreamEvent::Reasoning(ReasoningPayload { id, text, phase }) => {
                SessionTurnEvent::Reasoning { id, text, phase }
            }
            StreamEvent::LoopWarning { count, tool_name } => {
                SessionTurnEvent::LoopWarning { count, tool_name }
            }
            StreamEvent::LoopStopped {
                count,
                tool_name,
                message,
            } => SessionTurnEvent::LoopStopped {
                count,
                tool_name,
                message,
            },
            StreamEvent::ModelVariantWarning {
                kind,
                provider,
                model,
                variant,
                message,
            } => SessionTurnEvent::ModelVariantWarning {
                kind,
                provider,
                model,
                variant,
                message,
            },
            StreamEvent::Subagent {
                parent_id,
                agent,
                step,
            } => SessionTurnEvent::Subagent {
                parent_id,
                agent,
                step,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiEventPayload {
    pub name: &'static str,
    pub payload: serde_json::Value,
}

pub fn ui_event_payload(event: &SessionTurnEvent, run_id: &str) -> UiEventPayload {
    match event {
        SessionTurnEvent::RetryReset {
            text,
            reasoning_ids,
        } => UiEventPayload {
            name: "llm-retry-reset",
            payload: json!({ "runId": run_id, "text": text, "reasoningIds": reasoning_ids }),
        },
        SessionTurnEvent::TextToken(token) => UiEventPayload {
            name: "llm-token",
            payload: json!({ "runId": run_id, "token": token }),
        },
        SessionTurnEvent::ToolCall {
            id,
            name,
            arguments,
        } => UiEventPayload {
            name: "llm-tool-call",
            payload: json!({
                "runId": run_id,
                "id": id,
                "name": name,
                "arguments": observable_tool_arguments(name, arguments)
            }),
        },
        SessionTurnEvent::ToolResult { id, name, result } => UiEventPayload {
            name: "llm-tool-result",
            payload: json!({ "runId": run_id, "id": id, "name": name, "result": result }),
        },
        SessionTurnEvent::Reasoning { id, text, phase } => UiEventPayload {
            name: "llm-reasoning",
            payload: json!({
                "runId": run_id,
                "id": id,
                "text": text,
                "phase": phase,
            }),
        },
        SessionTurnEvent::LoopWarning { count, tool_name } => UiEventPayload {
            name: "llm-loop-warning",
            payload: json!({ "runId": run_id, "count": count, "toolName": tool_name }),
        },
        SessionTurnEvent::LoopStopped {
            count,
            tool_name,
            message,
        } => UiEventPayload {
            name: "llm-loop-stopped",
            payload: json!({ "runId": run_id, "count": count, "toolName": tool_name, "message": message }),
        },
        SessionTurnEvent::ModelVariantWarning {
            kind,
            provider,
            model,
            variant,
            message,
        } => UiEventPayload {
            name: "llm-model-variant-warning",
            payload: json!({
                "runId": run_id,
                "kind": kind,
                "provider": provider,
                "model": model,
                "variant": variant,
                "message": message
            }),
        },
        SessionTurnEvent::Subagent {
            parent_id,
            agent,
            step,
        } => subagent_ui_event_payload(run_id, Some(parent_id), *agent, step),
    }
}

/// Live sub-agent step for the frontend. `parent_id` names the parent tool
/// call; verification has none because it runs after the turn.
pub fn subagent_ui_event_payload(
    run_id: &str,
    parent_id: Option<&str>,
    agent: SubagentKind,
    step: &SubagentStep,
) -> UiEventPayload {
    let step = match step {
        SubagentStep::ToolCall {
            id,
            name,
            arguments,
        } => SubagentStep::ToolCall {
            id: id.clone(),
            name: name.clone(),
            arguments: observable_tool_arguments(name, arguments),
        },
        step => step.clone(),
    };
    UiEventPayload {
        name: "llm-subagent-event",
        payload: json!({
            "runId": run_id,
            "parentId": parent_id,
            "agent": agent,
            "step": step,
        }),
    }
}

pub fn trace_event_for_session_turn_event(
    event: &SessionTurnEvent,
    session_id: &str,
    role: &str,
    timestamp: u64,
) -> Option<trace::TraceEvent> {
    match event {
        SessionTurnEvent::TextToken(_) | SessionTurnEvent::RetryReset { .. } => None,
        SessionTurnEvent::Reasoning { .. } | SessionTurnEvent::Subagent { .. } => None,
        SessionTurnEvent::ToolCall {
            name, arguments, ..
        } => Some(trace::TraceEvent::ToolCall {
            session_id: session_id.to_string(),
            role: role.to_string(),
            tool_name: name.clone(),
            arguments_redacted: trace::redacted_json_string(&observable_tool_arguments(
                name, arguments,
            )),
            timestamp,
        }),
        SessionTurnEvent::ToolResult { name, result, .. } => {
            let redacted_result = if let Ok(val) = serde_json::from_str::<serde_json::Value>(result)
            {
                trace::redacted_json_string(&val)
            } else {
                trace::redacted_text(result)
            };
            Some(trace::TraceEvent::ToolResult {
                session_id: session_id.to_string(),
                role: role.to_string(),
                tool_name: name.clone(),
                result_summary: redacted_result.chars().take(200).collect(),
                timestamp,
            })
        }
        SessionTurnEvent::LoopWarning { count, tool_name } => Some(trace::TraceEvent::Warning {
            session_id: session_id.to_string(),
            role: role.to_string(),
            message: format!("Loop warning: {} repeated {} times", tool_name, count),
            timestamp,
        }),
        SessionTurnEvent::LoopStopped { count, message, .. } => Some(trace::TraceEvent::Stopped {
            session_id: session_id.to_string(),
            role: role.to_string(),
            reason: message.clone(),
            count: *count,
            timestamp,
        }),
        SessionTurnEvent::ModelVariantWarning { message, .. } => Some(trace::TraceEvent::Warning {
            session_id: session_id.to_string(),
            role: role.to_string(),
            message: message.clone(),
            timestamp,
        }),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerificationJobRequest {
    pub provider: String,
    pub model: String,
    pub api_key: String,
    pub workspace: ActiveWorkspaceContext,
    pub response_to_verify: String,
    pub user_prompt: String,
    pub session_id: Option<String>,
    pub run_id: String,
}

pub fn response_requires_verification(response: &str) -> bool {
    response.contains("```")
        || response.contains("write_file")
        || response.contains("write_harness_file")
        || response.len() > 2000
}

fn turn_requires_verification(response: &str, source_edit_succeeded: bool) -> bool {
    source_edit_succeeded || response_requires_verification(response)
}

#[allow(clippy::too_many_arguments)]
pub fn verification_job_request(
    provider: &str,
    model: &str,
    api_key: &str,
    workspace: Option<&ActiveWorkspaceContext>,
    response_to_verify: &str,
    user_prompt: &str,
    session_id: Option<&str>,
    run_id: &str,
    source_edit_succeeded: bool,
) -> Option<VerificationJobRequest> {
    if !turn_requires_verification(response_to_verify, source_edit_succeeded) {
        return None;
    }

    // External agent backends cannot run Rig verification loops; delegate to a
    // fallback Rig provider when one is configured (ADR-0020), otherwise skip
    // verification rather than faking it.
    let (provider, model, api_key) = if crate::providers::is_acp_provider(provider) {
        crate::providers::fallback_rig_credentials()?
    } else {
        (provider.to_string(), model.to_string(), api_key.to_string())
    };

    Some(VerificationJobRequest {
        provider,
        model,
        api_key,
        workspace: workspace.cloned()?,
        response_to_verify: response_to_verify.to_string(),
        user_prompt: user_prompt.to_string(),
        session_id: session_id.map(str::to_string),
        run_id: run_id.to_string(),
    })
}

pub fn verification_note_actions(
    result: &VerificationResult,
    unresolved_notes: &[SessionNote],
) -> Vec<VerificationNoteAction> {
    let (kind, desired): (&str, &[String]) = match result.status {
        VerificationStatus::Concerns => ("verification_concern", &result.concerns),
        VerificationStatus::Fail => ("verification_fail", std::slice::from_ref(&result.summary)),
        VerificationStatus::Pass => ("", &[]),
        VerificationStatus::Unavailable => return Vec::new(),
    };
    // Consume each desired entry once, preserving existing IDs and provider order.
    let mut missing: std::collections::HashSet<_> = desired.iter().collect();
    let mut actions = Vec::new();
    for note in unresolved_notes {
        if note.note_type == kind && missing.remove(&note.content) {
            continue;
        }
        if matches!(
            note.note_type.as_str(),
            "verification_concern" | "verification_fail"
        ) || (result.status == VerificationStatus::Pass
            && note.note_type.starts_with("verification_"))
        {
            actions.push(VerificationNoteAction::Resolve {
                note_id: note.id.clone(),
            });
        }
    }
    for content in desired {
        if missing.remove(content) {
            actions.push(VerificationNoteAction::Create {
                note_type: kind.into(),
                content: content.clone(),
            });
        }
    }
    actions
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWorkspaceSelection {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveWorkspaceProbe {
    NoWorkspace,
    Invalid {
        selection: ActiveWorkspaceSelection,
        reason: String,
    },
    Valid {
        selection: ActiveWorkspaceSelection,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedActiveWorkspaceContext {
    pub workspace_id: Option<String>,
    pub workspace_path: Option<PathBuf>,
    pub tool_context: Option<ActiveWorkspaceContext>,
}

pub fn resolve_active_workspace_context(
    probe: ActiveWorkspaceProbe,
) -> ResolvedActiveWorkspaceContext {
    match probe {
        ActiveWorkspaceProbe::NoWorkspace => ResolvedActiveWorkspaceContext {
            workspace_id: None,
            workspace_path: None,
            tool_context: None,
        },
        ActiveWorkspaceProbe::Invalid { selection, .. } => ResolvedActiveWorkspaceContext {
            workspace_id: Some(selection.id),
            workspace_path: Some(selection.path),
            tool_context: None,
        },
        ActiveWorkspaceProbe::Valid { selection } => ResolvedActiveWorkspaceContext {
            workspace_id: Some(selection.id),
            workspace_path: Some(selection.path.clone()),
            tool_context: Some(ActiveWorkspaceContext {
                workspace_path: selection.path,
                source_edit_allowed: true,
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig::completion::message::{AssistantContent, CallId, ToolName};
    use std::{future, sync::Mutex};

    type ModelUpdate = (String, String, String, Option<String>);
    type DoneTrace = (String, String, usize, usize, usize, usize);
    type SavedTurn = (String, String, String, Option<String>);

    fn skill(name: &str, description: &str, body: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: description.to_string(),
            source: skills::SkillSource::Workspace,
            body: body.to_string(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            allowed_tools: vec![],
            timeout_seconds: None,
            license: None,
            scripts: vec![],
        }
    }

    fn note(id: &str, note_type: &str, content: &str) -> SessionNote {
        SessionNote {
            id: id.to_string(),
            session_id: "session-1".to_string(),
            note_type: note_type.to_string(),
            content: content.to_string(),
            source_message_id: None,
            resolved: false,
            created_at: String::new(),
        }
    }

    fn user_message(text: &str) -> Message {
        Message::user(text)
    }

    fn assistant_message(text: &str) -> Message {
        Message::assistant(text)
    }

    /// Build an assistant message with interleaved text + tool-call content parts
    /// in the given order. Each `(name, id)` tuple becomes a tool call.
    fn assistant_message_with_blocks(parts: &[AssistantPart]) -> Message {
        let mut content: Vec<AssistantContent> = Vec::new();
        for part in parts {
            match part {
                AssistantPart::Text(t) => {
                    content.push(AssistantContent::text(*t));
                }
                AssistantPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    content.push(AssistantContent::tool_call(
                        *id,
                        ToolName::new(*name).unwrap(),
                        arguments.clone(),
                    ));
                }
            }
        }
        assert!(!content.is_empty(), "at least one content part");
        Message::from(content)
    }

    /// Build a user message carrying a tool result for the given tool-call id.
    fn tool_result_message(id: &str, text: &str) -> Message {
        Message::tool_result(
            CallId::from_wire(id),
            ToolName::new("read_file").unwrap(),
            text,
        )
    }

    enum AssistantPart<'a> {
        Text(&'a str),
        ToolCall {
            id: &'a str,
            name: &'a str,
            arguments: serde_json::Value,
        },
    }

    #[derive(Debug)]
    struct CapturedStreamRequest {
        provider: String,
        prompt: String,
        model: String,
        variant: Option<String>,
        api_key: String,
        delegate_provider: String,
        delegate_model: String,
        delegate_api_key: String,
        workspace: Option<ActiveWorkspaceContext>,
        chat_history: Vec<Message>,
        matched_skills_section: Option<String>,
        invoked_skill_section: Option<String>,
        memory_section: Option<String>,
        skill_script_available: bool,
    }

    struct FakeSessionTurnAdapters {
        active_workspace: Option<ActiveWorkspaceSelection>,
        validate_result: Mutex<Result<(), String>>,
        api_key: String,
        api_key_failures: Vec<String>,
        workspace_binding_error: Option<String>,
        model_update_error: Option<String>,
        validated_bindings: Mutex<Vec<(String, Option<String>)>>,
        unresolved_notes: Vec<SessionNote>,
        skills: Vec<Skill>,
        agents: Vec<AgentDefinition>,
        stream_result: Mutex<Option<Result<StreamCompletionResult, LlmError>>>,
        stream_requests: Mutex<Vec<CapturedStreamRequest>>,
        model_updates: Mutex<Vec<ModelUpdate>>,
        stream_events: Mutex<Vec<(String, String, SessionTurnEvent)>>,
        done_traces: Mutex<Vec<DoneTrace>>,
        error_traces: Mutex<Vec<(String, String, String)>>,
        done_responses: Mutex<Vec<(String, String)>>,
        emitted_errors: Mutex<Vec<(String, String)>>,
        verifications: Mutex<Vec<VerificationJobRequest>>,
        store: Option<crate::session_store::SessionStore>,
        recalled_section: Option<String>,
        recall_error: Option<String>,
        recall_requests: Mutex<Vec<MemoryRecallRequest>>,
        ingests: Mutex<Vec<MemoryIngestJobRequest>>,
    }

    impl FakeSessionTurnAdapters {
        fn with_stream_result(result: Result<StreamCompletionResult, LlmError>) -> Self {
            Self {
                active_workspace: Some(ActiveWorkspaceSelection {
                    id: "workspace-1".to_string(),
                    path: PathBuf::from("/tmp/workspace"),
                }),
                validate_result: Mutex::new(Ok(())),
                api_key: "api-key".to_string(),
                api_key_failures: Vec::new(),
                workspace_binding_error: None,
                model_update_error: None,
                validated_bindings: Mutex::new(Vec::new()),
                unresolved_notes: Vec::new(),
                skills: Vec::new(),
                agents: Vec::new(),
                stream_result: Mutex::new(Some(result)),
                stream_requests: Mutex::new(Vec::new()),
                model_updates: Mutex::new(Vec::new()),
                stream_events: Mutex::new(Vec::new()),
                done_traces: Mutex::new(Vec::new()),
                error_traces: Mutex::new(Vec::new()),
                done_responses: Mutex::new(Vec::new()),
                emitted_errors: Mutex::new(Vec::new()),
                verifications: Mutex::new(Vec::new()),
                store: None,
                recalled_section: None,
                recall_error: None,
                recall_requests: Mutex::new(Vec::new()),
                ingests: Mutex::new(Vec::new()),
            }
        }

        /// Seed a real in-memory Session Store with one Session row plus any
        /// prior persisted turn state, and hand it to the turn under test.
        fn seed_store(
            &mut self,
            session_id: &str,
            display_transcript: &str,
            model_history: Option<&str>,
        ) {
            let store = crate::session_store::SessionStore::in_memory_for_test().unwrap();
            store.insert_session_with_id_for_test(session_id);
            if display_transcript != "[]" || model_history.is_some() {
                store
                    .persist_turn(session_id, display_transcript, model_history)
                    .unwrap();
            }
            self.store = Some(store);
        }

        /// What actually landed in SQLite for the Session — the re-mounted
        /// replacement for the old fake persistence recordings.
        fn stored_detail(&self, session_id: &str) -> crate::session_store::SessionDetail {
            self.store
                .as_ref()
                .unwrap()
                .get_session(session_id)
                .unwrap()
                .unwrap()
        }

        fn deps(&self) -> StreamingTurnDependencies<'_> {
            StreamingTurnDependencies {
                store: self.store.as_ref(),
                workspace: self,
                credentials: self,
                sessions: self,
                skills: self,
                agents: self,
                llm: self,
                events: self,
                verification: self,
                memory: self,
            }
        }
    }

    impl SessionTurnWorkspace for FakeSessionTurnAdapters {
        fn active_workspace_selection(&self) -> Option<ActiveWorkspaceSelection> {
            self.active_workspace.clone()
        }

        fn validate_workspace_path(&self, _workspace_path: &Path) -> Result<(), String> {
            self.validate_result.lock().unwrap().clone()
        }
    }

    impl SessionTurnCredentials for FakeSessionTurnAdapters {
        fn api_key(&self, provider: &str) -> Result<String, LlmError> {
            if self
                .api_key_failures
                .iter()
                .any(|failing| failing == provider)
            {
                return Err(LlmError::ApiKeyMissing);
            }
            Ok(self.api_key.clone())
        }
    }

    impl SessionTurnSessions for FakeSessionTurnAdapters {
        fn validate_workspace_binding(
            &self,
            session_id: &str,
            active_workspace_id: Option<&str>,
        ) -> Result<(), String> {
            self.validated_bindings.lock().unwrap().push((
                session_id.to_string(),
                active_workspace_id.map(str::to_string),
            ));
            if let Some(error) = &self.workspace_binding_error {
                return Err(error.clone());
            }
            Ok(())
        }

        fn unresolved_notes(&self, _session_id: &str) -> Vec<SessionNote> {
            self.unresolved_notes.clone()
        }

        fn update_model_selection(
            &self,
            session_id: &str,
            provider: &str,
            model: &str,
            variant: Option<&str>,
        ) -> Result<(), String> {
            self.model_updates.lock().unwrap().push((
                session_id.to_string(),
                provider.to_string(),
                model.to_string(),
                variant.map(str::to_string),
            ));
            if let Some(error) = &self.model_update_error {
                return Err(error.clone());
            }
            Ok(())
        }
    }

    impl SessionTurnSkills for FakeSessionTurnAdapters {
        fn load_skills(&self, _workspace_path: Option<&Path>) -> Vec<Skill> {
            self.skills.clone()
        }
    }

    impl SessionTurnAgents for FakeSessionTurnAdapters {
        fn load_agents(&self, _workspace_path: Option<&Path>) -> Vec<AgentDefinition> {
            self.agents.clone()
        }
    }

    impl SessionTurnLlm for FakeSessionTurnAdapters {
        fn stream_completion<'a>(
            &'a self,
            request: SessionTurnStreamRequest<'a>,
            mut on_event: Box<dyn FnMut(SessionTurnEvent) + Send + 'a>,
        ) -> SessionTurnFuture<'a, Result<StreamCompletionResult, LlmError>> {
            self.stream_requests
                .lock()
                .unwrap()
                .push(CapturedStreamRequest {
                    provider: request.provider.to_string(),
                    prompt: request.prompt.to_string(),
                    model: request.model.to_string(),
                    variant: request.variant.map(str::to_string),
                    api_key: request.api_key.to_string(),
                    delegate_provider: request.delegate_provider.to_string(),
                    delegate_model: request.delegate_model.to_string(),
                    delegate_api_key: request.delegate_api_key.to_string(),
                    workspace: request.workspace.clone(),
                    chat_history: request.chat_history.clone(),
                    matched_skills_section: request.matched_skills_section.clone(),
                    invoked_skill_section: request.invoked_skill_section.clone(),
                    memory_section: request.memory_section.clone(),
                    skill_script_available: request.skill_script_tool.is_some(),
                });
            on_event(SessionTurnEvent::TextToken("hello".to_string()));

            let result = self
                .stream_result
                .lock()
                .unwrap()
                .take()
                .expect("stream result should be configured");
            Box::pin(future::ready(result))
        }
    }

    impl SessionTurnEvents for FakeSessionTurnAdapters {
        fn emit_stream_event(
            &self,
            session_id: &str,
            role: &str,
            _run_id: &str,
            event: &SessionTurnEvent,
        ) {
            self.stream_events.lock().unwrap().push((
                session_id.to_string(),
                role.to_string(),
                event.clone(),
            ));
        }

        fn trace_done(
            &self,
            session_id: &str,
            role: &str,
            response_length: usize,
            prompt_tokens: usize,
            response_tokens: usize,
            tool_calls: usize,
        ) {
            self.done_traces.lock().unwrap().push((
                session_id.to_string(),
                role.to_string(),
                response_length,
                prompt_tokens,
                response_tokens,
                tool_calls,
            ));
        }

        fn trace_error(&self, session_id: &str, role: &str, error: &LlmError) {
            self.error_traces.lock().unwrap().push((
                session_id.to_string(),
                role.to_string(),
                error.to_dto().code,
            ));
        }

        fn emit_done(
            &self,
            run_id: &str,
            response: &str,
            _prompt_tokens: usize,
            _response_tokens: usize,
            _tool_calls: usize,
        ) {
            self.done_responses
                .lock()
                .unwrap()
                .push((run_id.to_string(), response.to_string()));
        }

        fn emit_error(&self, run_id: &str, error: &LlmError) {
            self.emitted_errors
                .lock()
                .unwrap()
                .push((run_id.to_string(), error.to_dto().code));
        }
    }

    impl SessionTurnVerification for FakeSessionTurnAdapters {
        fn schedule_verification(&self, job: VerificationJobRequest) {
            self.verifications.lock().unwrap().push(job);
        }
    }

    impl SessionTurnMemory for FakeSessionTurnAdapters {
        fn recall(&self, request: MemoryRecallRequest) -> Result<Option<String>, String> {
            self.recall_requests.lock().unwrap().push(request);
            if let Some(error) = &self.recall_error {
                return Err(error.clone());
            }
            Ok(self.recalled_section.clone())
        }

        fn schedule_ingest(&self, job: MemoryIngestJobRequest) {
            self.ingests.lock().unwrap().push(job);
        }
    }

    #[test]
    fn invoked_skill_suppresses_automatic_matching_and_uses_args() {
        let skills = vec![
            skill(
                "tdd",
                "test driven development workflow",
                "Use red-green-refactor.",
            ),
            skill("diagnose", "debug broken behavior", "Reproduce first."),
        ];

        let prepared = prepare_prompt(
            "debug this with tests",
            &skills,
            Some(&InvokedSkillRequest {
                name: "tdd".to_string(),
                args: Some("write regression tests".to_string()),
            }),
            &[],
        );

        assert_eq!(prepared.effective_prompt, "write regression tests");
        assert!(prepared.matched_skills_section.is_none());
        assert!(prepared
            .invoked_skill_section
            .as_deref()
            .unwrap()
            .contains("Use red-green-refactor."));
    }

    #[test]
    fn automatic_skill_match_runs_when_no_skill_is_invoked() {
        let skills = vec![skill(
            "diagnose",
            "debug broken behavior and failing tests",
            "Reproduce first.",
        )];

        let prepared = prepare_prompt("debug the failing stream", &skills, None, &[]);

        assert!(prepared.invoked_skill_section.is_none());
        assert!(prepared
            .matched_skills_section
            .as_deref()
            .unwrap()
            .contains("diagnose"));
    }

    #[test]
    fn unknown_invoked_skill_preserves_current_no_match_fallback() {
        let skills = vec![skill(
            "diagnose",
            "debug broken behavior and failing tests",
            "Reproduce first.",
        )];

        let prepared = prepare_prompt(
            "debug this",
            &skills,
            Some(&InvokedSkillRequest {
                name: "missing".to_string(),
                args: Some("ignored args".to_string()),
            }),
            &[],
        );

        assert_eq!(prepared.effective_prompt, "debug this");
        assert_eq!(prepared.unknown_invoked_skill.as_deref(), Some("missing"));
        assert!(prepared.matched_skills_section.is_none());
        assert!(prepared.invoked_skill_section.is_none());
    }

    #[test]
    fn unresolved_notes_append_to_effective_prompt() {
        let prepared = prepare_prompt(
            "fix it",
            &[],
            None,
            &[note(
                "note-1",
                "verification_concern",
                "Check the edge case",
            )],
        );

        assert!(prepared.effective_prompt.contains("fix it"));
        assert!(prepared
            .effective_prompt
            .contains("## Previous Verification Concerns"));
        assert!(prepared
            .effective_prompt
            .contains("- [verification_concern] Check the edge case"));
    }

    #[test]
    fn successful_turn_with_model_history_persists_transcript_and_history() {
        let history = vec![user_message("hello"), assistant_message("hi")];

        let decision = successful_turn_persistence(Some(&history), None).unwrap();

        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(
            display,
            json!([
                { "role": "user", "content": "hello" },
                {
                    "role": "assistant",
                    "content": "hi",
                    "blocks": [
                        { "kind": "text", "id": "text-0", "text": "hi" }
                    ]
                }
            ])
        );
        let restored: Vec<Message> =
            serde_json::from_str(decision.model_history.as_ref().unwrap()).unwrap();
        assert_eq!(restored, history);
    }

    #[test]
    fn successful_turn_without_model_history_still_does_not_persist() {
        assert!(successful_turn_persistence(None, None).is_none());
    }

    #[test]
    fn successful_turn_persists_fallback_for_textless_assistant() {
        let response = EMPTY_RESPONSE_FALLBACK;
        let history = vec![user_message("do the task"), assistant_message("")];

        let decision = successful_turn_persistence(Some(&history), Some(response)).unwrap();
        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();

        assert_eq!(display[1]["content"], response);
        assert_eq!(display[1]["blocks"][0]["text"], response);
        let restored: Vec<Message> =
            serde_json::from_str(decision.model_history.as_ref().unwrap()).unwrap();
        assert_eq!(restored, history);
    }

    #[test]
    fn merge_preserves_historical_turns_when_context_is_pruned() {
        let existing = json!([
            { "role": "user", "content": "Assess what is needed" },
            {
                "role": "assistant",
                "content": "Short answer: app is wired up",
                "blocks": [{ "kind": "text", "id": "text-0", "text": "Short answer: app is wired up" }]
            }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();

        // Turn 2 rebuild: earlier context pruned, leaving an orphaned tool
        // result before the turn prompt.
        let new_json = serde_json::to_string(&json!([
            {
                "role": "assistant",
                "content": "",
                "blocks": [{ "kind": "tool", "id": "call-orphan", "name": "", "result": "x" }]
            },
            { "role": "user", "content": "proceed" },
            {
                "role": "assistant",
                "content": "Done. I fixed everything.",
                "blocks": [{ "kind": "text", "id": "text-0", "text": "Done. I fixed everything." }]
            }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        assert_eq!(display.len(), 4);
        assert_eq!(display[0]["role"], "user");
        assert_eq!(display[0]["content"], "Assess what is needed");
        assert_eq!(display[1]["role"], "assistant");
        assert_eq!(display[1]["content"], "Short answer: app is wired up");
        assert_eq!(display[2]["role"], "user");
        assert_eq!(display[2]["content"], "proceed");
        assert_eq!(display[3]["role"], "assistant");
        assert_eq!(display[3]["content"], "Done. I fixed everything.");
    }

    #[test]
    fn merge_keeps_earlier_turn_when_prompts_repeat_verbatim() {
        // Two identical prompts ("proceed" twice): the rebuild's last user
        // entry is the new turn, so the earlier identical turn must survive.
        let existing = json!([
            { "role": "user", "content": "proceed" },
            { "role": "assistant", "content": "first answer", "blocks": [] }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "proceed" },
            { "role": "assistant", "content": "second answer", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        assert_eq!(display.len(), 4);
        assert_eq!(display[1]["content"], "first answer");
        assert_eq!(display[3]["content"], "second answer");
    }

    #[test]
    fn merge_replaces_only_the_rebuilt_suffix_of_existing() {
        let existing = json!([
            { "role": "user", "content": "one" },
            { "role": "assistant", "content": "answer one", "blocks": [] },
            { "role": "user", "content": "two" },
            { "role": "assistant", "content": "answer two", "blocks": [] }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        // Model history still covers turn 2 plus the new turn: overlap is the
        // last persisted turn only.
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "two" },
            { "role": "assistant", "content": "answer two", "blocks": [] },
            { "role": "user", "content": "three" },
            { "role": "assistant", "content": "answer three", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        assert_eq!(display.len(), 6);
        assert_eq!(display[0]["content"], "one");
        assert_eq!(display[4]["content"], "three");
    }

    #[test]
    fn merge_preserves_failed_turn_rows_before_the_new_prompt() {
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            { "role": "assistant", "content": "Error: down", "blocks": [], "error": true }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        // Legacy turn 2 failed before its prompt reached Model History; turn 3 now succeeds.
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        let contents: Vec<&str> = display
            .iter()
            .map(|entry| entry["content"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            contents,
            vec!["first", "answer", "second", "Error: down", "third", "ok"]
        );
    }

    #[test]
    fn merge_does_not_duplicate_failed_prompt_rebuilt_from_model_history() {
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            failure_row("Error: down")
        ]);
        let new = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]);

        let merged: Vec<serde_json::Value> = serde_json::from_str(&merge_display_transcripts(
            &existing.to_string(),
            &new.to_string(),
        ))
        .unwrap();

        assert_eq!(
            merged,
            existing
                .as_array()
                .unwrap()
                .iter()
                .cloned()
                .chain([
                    json!({"role": "user", "content": "third"}),
                    json!({"role": "assistant", "content": "ok", "blocks": []}),
                ])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn merge_repairs_existing_transcript_starting_with_orphans() {
        let existing = json!([
            {
                "role": "assistant",
                "content": "",
                "blocks": [{ "kind": "tool", "id": "orphan", "name": "", "result": "x" }]
            },
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "next" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        assert_eq!(display[0]["role"], "user");
        assert_eq!(display[0]["content"], "first");
        assert_eq!(display.len(), 4);
    }

    #[test]
    fn merge_preserves_failed_turn_between_persisted_turns() {
        // Turn 2 failed; turns 1 and 3 reached Model History and are both
        // re-covered by the rebuild. The failed turn must be spliced back
        // after the turn it followed, not dropped with the rebuilt suffix.
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "one", "blocks": [] },
            { "role": "user", "content": "second" },
            { "role": "assistant", "content": "Error: down", "blocks": [], "error": true },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "three", "blocks": [] }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "one", "blocks": [] },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "three", "blocks": [] },
            { "role": "user", "content": "fourth" },
            { "role": "assistant", "content": "four", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        let contents: Vec<&str> = display
            .iter()
            .map(|entry| entry["content"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            contents,
            vec![
                "first",
                "one",
                "second",
                "Error: down",
                "third",
                "three",
                "fourth",
                "four"
            ]
        );
    }

    #[test]
    fn merge_preserves_controlled_stop_rows() {
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            { "role": "assistant", "content": "Stopped", "blocks": [], "controlled_stop": true }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        let new_json = serde_json::to_string(&json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        let contents: Vec<&str> = display
            .iter()
            .map(|entry| entry["content"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(
            contents,
            vec!["first", "answer", "second", "Stopped", "third", "ok"]
        );
    }

    #[test]
    fn merge_filters_orphans_when_rebuild_has_no_user() {
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] }
        ]);
        let existing_str = serde_json::to_string(&existing).unwrap();
        let new_json = serde_json::to_string(&json!([
            {
                "role": "assistant",
                "content": "",
                "blocks": [{ "kind": "tool", "id": "orphan", "name": "", "result": "x" }]
            },
            { "role": "assistant", "content": "note", "blocks": [] }
        ]))
        .unwrap();

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&merge_display_transcripts(&existing_str, &new_json)).unwrap();

        let contents: Vec<&str> = display
            .iter()
            .map(|entry| entry["content"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(contents, vec!["first", "answer", "note"]);
    }

    #[test]
    fn build_display_transcript_starts_at_first_user_message() {
        // Pruned history can begin with assistant tool calls whose prompt was
        // dropped; the initiating user message is still item 0.
        let history = vec![
            assistant_message_with_blocks(&[AssistantPart::ToolCall {
                id: "call-0",
                name: "read_file",
                arguments: json!({ "path": "src/lib.rs" }),
            }]),
            tool_result_message("call-0", "contents"),
            user_message("proceed"),
            assistant_message("done"),
        ];

        let display = build_display_transcript(&history);

        assert_eq!(display[0]["role"], "user");
        assert_eq!(display[0]["content"], "proceed");
    }

    fn failed_turn<'a>(prompt: &'a str, error: &'a LlmError) -> FailedTurn<'a> {
        FailedTurn {
            display_prompt: prompt,
            model_prompt: prompt,
            error,
        }
    }

    fn failure_row(content: &str) -> serde_json::Value {
        json!({
            "role": "assistant",
            "content": content,
            "blocks": [],
            "error": true,
            "controlled_stop": false,
            "prompt_in_model_history": true
        })
    }

    #[test]
    fn failure_keeps_unparsable_model_history_and_marks_prompt_display_only() {
        let error = LlmError::ProviderError("down".to_string());
        let decision =
            failure_turn_persistence("[]", Some("not json"), &failed_turn("try again", &error));

        assert_eq!(decision.model_history.as_deref(), Some("not json"));
        assert_eq!(decision.history, None);
        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(display[1]["prompt_in_model_history"], false);
    }

    #[test]
    fn failure_records_model_prompt_in_history_and_display_prompt_in_transcript() {
        let error = LlmError::ProviderError("down".to_string());
        let decision = failure_turn_persistence(
            "[]",
            None,
            &FailedTurn {
                display_prompt: "fix it",
                model_prompt: "fix it\n\n## Previous Verification Concerns",
                error: &error,
            },
        );

        assert_eq!(
            decision.history,
            Some(vec![user_message(
                "fix it\n\n## Previous Verification Concerns"
            )])
        );
        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(display[0], json!({"role": "user", "content": "fix it"}));
    }

    #[test]
    fn failure_does_not_duplicate_a_retried_prompt_in_the_transcript() {
        let error = LlmError::ControlledStop("Agent stopped".to_string());
        let decision = failure_turn_persistence(
            r#"[{"role":"user","content":"retry me"}]"#,
            Some("[]"),
            &failed_turn("retry me", &error),
        );

        let display: Vec<serde_json::Value> =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(display.len(), 2);
        assert_eq!(display[1]["controlled_stop"], true);
    }

    #[test]
    fn merge_keeps_repeated_failures_without_duplicating_their_prompts() {
        let existing = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            failure_row("Error: down"),
            { "role": "user", "content": "second" },
            failure_row("Agent stopped")
        ]);
        let new = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "second" },
            { "role": "user", "content": "second" },
            { "role": "user", "content": "third" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]);

        let merged: Vec<serde_json::Value> = serde_json::from_str(&merge_display_transcripts(
            &existing.to_string(),
            &new.to_string(),
        ))
        .unwrap();

        let mut expected = existing.as_array().unwrap().clone();
        expected.push(json!({"role": "user", "content": "third"}));
        expected.push(json!({"role": "assistant", "content": "ok", "blocks": []}));
        assert_eq!(merged, expected);
    }

    #[test]
    fn merge_matches_failures_by_position_not_prompt_text() {
        // A legacy display-only failure and a later failure in Model History
        // share prompt text; only the latter consumes a rebuilt turn.
        let existing = json!([
            { "role": "user", "content": "retry" },
            { "role": "assistant", "content": "Error: legacy", "blocks": [], "error": true },
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "retry" },
            failure_row("Error: down")
        ]);
        let new = json!([
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "answer", "blocks": [] },
            { "role": "user", "content": "retry" },
            { "role": "user", "content": "next" },
            { "role": "assistant", "content": "ok", "blocks": [] }
        ]);

        let merged: Vec<serde_json::Value> = serde_json::from_str(&merge_display_transcripts(
            &existing.to_string(),
            &new.to_string(),
        ))
        .unwrap();

        let mut expected = existing.as_array().unwrap().clone();
        expected.push(json!({"role": "user", "content": "next"}));
        expected.push(json!({"role": "assistant", "content": "ok", "blocks": []}));
        assert_eq!(merged, expected);
    }

    #[test]
    fn merge_handles_trailing_pending_retry_prompt_without_duplication() {
        let existing = json!([
            { "role": "user", "content": "first prompt" },
            { "role": "assistant", "content": "first reply", "blocks": [] },
            { "role": "user", "content": "retried prompt" }
        ]);
        let new = json!([
            { "role": "user", "content": "first prompt" },
            { "role": "assistant", "content": "first reply", "blocks": [] },
            { "role": "user", "content": "retried prompt" },
            { "role": "assistant", "content": "retried reply", "blocks": [] }
        ]);

        let merged: Vec<serde_json::Value> = serde_json::from_str(&merge_display_transcripts(
            &existing.to_string(),
            &new.to_string(),
        ))
        .unwrap();

        assert_eq!(
            merged,
            vec![
                json!({ "role": "user", "content": "first prompt" }),
                json!({ "role": "assistant", "content": "first reply", "blocks": [] }),
                json!({ "role": "user", "content": "retried prompt" }),
                json!({ "role": "assistant", "content": "retried reply", "blocks": [] }),
            ]
        );
    }

    #[test]
    fn merge_retains_display_only_fallback_when_rebuilt_turn_has_no_assistant_text() {
        let existing = json!([
            { "role": "user", "content": "first prompt" },
            { "role": "assistant", "content": EMPTY_RESPONSE_FALLBACK, "blocks": [{ "kind": "text", "id": "text-0", "text": EMPTY_RESPONSE_FALLBACK }] }
        ]);
        // When rebuilt from model history where assistant had empty text,
        // rebuilt turn only has empty content (or tool calls without text).
        let new = json!([
            { "role": "user", "content": "first prompt" },
            { "role": "assistant", "content": "", "blocks": [] },
            { "role": "user", "content": "second prompt" },
            { "role": "assistant", "content": "second reply", "blocks": [] }
        ]);

        let merged: Vec<serde_json::Value> = serde_json::from_str(&merge_display_transcripts(
            &existing.to_string(),
            &new.to_string(),
        ))
        .unwrap();

        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0]["content"], "first prompt");
        assert_eq!(merged[1]["content"], EMPTY_RESPONSE_FALLBACK);
        assert_eq!(merged[2]["content"], "second prompt");
        assert_eq!(merged[3]["content"], "second reply");
    }

    #[test]
    fn provider_failure_appends_error_and_failed_prompt_to_history() {
        let mut history = vec![user_message("before"), assistant_message("answer")];
        let existing_history = serde_json::to_string(&history).unwrap();
        let failed_prompt = "continue after the failure";
        let error = LlmError::ProviderError("network down".to_string());
        let decision = failure_turn_persistence(
            r#"[{"role":"user","content":"hi"}]"#,
            Some(&existing_history),
            &failed_turn(failed_prompt, &error),
        );

        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(display[0], json!({"role":"user","content":"hi"}));
        assert_eq!(
            display[1],
            json!({"role":"user","content":"continue after the failure"})
        );
        assert_eq!(display[2]["role"], "assistant");
        assert_eq!(display[2]["error"], true);
        assert_eq!(display[2]["controlled_stop"], false);
        assert_eq!(display[2]["prompt_in_model_history"], true);
        history.push(user_message(failed_prompt));
        let persisted_history: Vec<Message> =
            serde_json::from_str(decision.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(persisted_history, history);
    }

    #[test]
    fn controlled_stop_persists_the_interrupted_prompt() {
        let failed_prompt = "continue the interrupted task";
        let error = LlmError::ControlledStop("Agent stopped".to_string());
        let decision = failure_turn_persistence("[]", None, &failed_turn(failed_prompt, &error));

        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        assert_eq!(display[0], json!({"role":"user","content":failed_prompt}));
        assert_eq!(display[1]["content"], "Agent stopped");
        assert_eq!(display[1]["error"], false);
        assert_eq!(display[1]["controlled_stop"], true);
        let persisted_history: Vec<Message> =
            serde_json::from_str(decision.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(persisted_history, vec![user_message(failed_prompt)]);
    }

    #[test]
    fn provider_failure_persists_sanitized_message_without_raw_token() {
        let raw = format!(
            "request failed: sk-{} leaked\ndangerous second line",
            "a".repeat(30)
        );
        let error = LlmError::ProviderError(raw);
        let expected = format!("Error: {}", error.to_dto().message);
        let existing_history = serde_json::to_string(&vec![
            user_message("earlier prompt"),
            assistant_message("earlier answer"),
        ])
        .unwrap();
        let decision = failure_turn_persistence(
            r#"[{"role":"user","content":"hi"}]"#,
            Some(&existing_history),
            &failed_turn("hi", &error),
        );

        let display: serde_json::Value =
            serde_json::from_str(&decision.display_transcript).unwrap();
        let persisted = display[1]["content"].as_str().unwrap();
        assert_eq!(persisted, expected);
        assert_eq!(display[1]["error"], true);
        assert!(!persisted.contains("sk-"));
        assert!(!persisted.contains("dangerous second line"));
        assert!(persisted.contains("[REDACTED]"));
        let persisted_history: Vec<Message> =
            serde_json::from_str(decision.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(
            persisted_history,
            vec![
                user_message("earlier prompt"),
                assistant_message("earlier answer"),
                user_message("hi"),
            ]
        );
    }

    #[test]
    fn build_display_transcript_emits_ordered_blocks_with_attached_tool_results() {
        let history = vec![
            user_message("please read foo"),
            assistant_message_with_blocks(&[
                AssistantPart::Text("Let me check."),
                AssistantPart::ToolCall {
                    id: "call-1",
                    name: "read_file",
                    arguments: json!({ "path": "src/lib.rs" }),
                },
                AssistantPart::Text("Now I'll edit it."),
                AssistantPart::ToolCall {
                    id: "call-2",
                    name: "source_edit",
                    arguments: json!({ "path": "src/lib.rs", "old_text": "x", "new_text": "y" }),
                },
            ]),
            tool_result_message("call-1", "file contents here"),
            tool_result_message("call-2", "edited"),
        ];

        let display = build_display_transcript(&history);

        assert_eq!(display.len(), 2);
        assert_eq!(display[0]["role"], "user");
        assert_eq!(display[0]["content"], "please read foo");

        let assistant = &display[1];
        assert_eq!(assistant["role"], "assistant");
        // content keeps joined text for back-compat.
        assert_eq!(assistant["content"], "Let me check.Now I'll edit it.");

        let blocks = assistant["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 4);

        // text / tool / text / tool in native order
        assert_eq!(blocks[0]["kind"], "text");
        assert_eq!(blocks[0]["text"], "Let me check.");
        assert_eq!(blocks[1]["kind"], "tool");
        assert_eq!(blocks[1]["id"], "call-1");
        assert_eq!(blocks[1]["name"], "read_file");
        assert_eq!(blocks[1]["result"], "file contents here");
        assert_eq!(blocks[1]["status"], "completed");
        assert_eq!(blocks[2]["kind"], "text");
        assert_eq!(blocks[2]["text"], "Now I'll edit it.");
        assert_eq!(blocks[3]["kind"], "tool");
        assert_eq!(blocks[3]["id"], "call-2");
        assert_eq!(blocks[3]["name"], "source_edit");
        // source_edit arguments must be redacted.
        assert_eq!(blocks[3]["arguments"]["old_text"], "[REDACTED]");
        assert_eq!(blocks[3]["arguments"]["new_text"], "[REDACTED]");
        assert_eq!(blocks[3]["result"], "edited");
    }

    #[test]
    fn build_display_transcript_emits_unmatched_tool_result_as_own_block() {
        let history = vec![
            user_message("hi"),
            assistant_message_with_blocks(&[AssistantPart::Text("hello")]),
            // tool result with no matching assistant tool call in the prior turn
            tool_result_message("orphan-1", "orphan output"),
        ];

        let display = build_display_transcript(&history);
        // user, assistant(text), assistant(tool orphan)
        assert_eq!(display.len(), 3);
        assert_eq!(display[2]["role"], "assistant");
        let blocks = display[2]["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["kind"], "tool");
        assert_eq!(blocks[0]["id"], "orphan-1");
        assert_eq!(blocks[0]["result"], "orphan output");
    }

    #[test]
    fn ui_event_contract_matches_existing_tauri_names_and_payloads() {
        let run_id = "run-1";
        let token = ui_event_payload(&SessionTurnEvent::TextToken("hello".to_string()), run_id);
        assert_eq!(token.name, "llm-token");
        assert_eq!(token.payload, json!({ "runId": "run-1", "token": "hello" }));

        let tool_event = SessionTurnEvent::ToolCall {
            id: "call-1".to_string(),
            name: "read_file".to_string(),
            arguments: json!({ "path": "src/lib.rs" }),
        };
        let payload = ui_event_payload(&tool_event, run_id);

        assert_eq!(payload.name, "llm-tool-call");
        assert_eq!(
            payload.payload,
            json!({ "runId": "run-1", "id": "call-1", "name": "read_file", "arguments": { "path": "src/lib.rs" } })
        );

        let edit_payload = ui_event_payload(
            &SessionTurnEvent::ToolCall {
                id: "call-2".to_string(),
                name: "source_edit".to_string(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "old_text": "secret old snippet",
                    "new_text": "secret new snippet"
                }),
            },
            run_id,
        );
        assert_eq!(edit_payload.name, "llm-tool-call");
        assert_eq!(
            edit_payload.payload,
            json!({
                "runId": "run-1",
                "id": "call-2",
                "name": "source_edit",
                "arguments": {
                    "path": "src/lib.rs",
                    "old_text": "[REDACTED]",
                    "new_text": "[REDACTED]"
                }
            })
        );

        let result = ui_event_payload(
            &SessionTurnEvent::ToolResult {
                id: "call-1".to_string(),
                name: "read_file".to_string(),
                result: "contents".to_string(),
            },
            run_id,
        );
        assert_eq!(result.name, "llm-tool-result");
        assert_eq!(
            result.payload,
            json!({ "runId": "run-1", "id": "call-1", "name": "read_file", "result": "contents" })
        );

        let warning = ui_event_payload(
            &SessionTurnEvent::LoopWarning {
                count: 3,
                tool_name: "read_file".to_string(),
            },
            run_id,
        );
        assert_eq!(warning.name, "llm-loop-warning");
        assert_eq!(
            warning.payload,
            json!({ "runId": "run-1", "count": 3, "toolName": "read_file" })
        );

        let stopped = ui_event_payload(
            &SessionTurnEvent::LoopStopped {
                count: 5,
                tool_name: "read_file".to_string(),
                message: "Agent stopped".to_string(),
            },
            run_id,
        );
        assert_eq!(stopped.name, "llm-loop-stopped");
        assert_eq!(
            stopped.payload,
            json!({ "runId": "run-1", "count": 5, "toolName": "read_file", "message": "Agent stopped" })
        );
    }

    #[test]
    fn subagent_event_payload_names_its_parent_and_redacts_edit_arguments() {
        let event = SessionTurnEvent::from(StreamEvent::Subagent {
            parent_id: "call-7".into(),
            agent: SubagentKind::Exploration,
            step: SubagentStep::ToolCall {
                id: "inner-1".into(),
                name: "source_edit".into(),
                arguments: json!({"path": "a.rs", "old_text": "secret", "new_text": "x"}),
            },
        });
        let payload = ui_event_payload(&event, "run-1");
        assert_eq!(payload.name, "llm-subagent-event");
        assert_eq!(
            payload.payload,
            json!({
                "runId": "run-1",
                "parentId": "call-7",
                "agent": "exploration",
                "step": {
                    "type": "toolCall",
                    "id": "inner-1",
                    "name": "source_edit",
                    "arguments": {"path": "a.rs", "old_text": "[REDACTED]", "new_text": "[REDACTED]"}
                }
            })
        );
        assert!(trace_event_for_session_turn_event(&event, "s", "main", 0).is_none());
    }

    #[test]
    fn reasoning_event_emits_ephemeral_payload_and_no_trace() {
        let run_id = "run-1";
        let delta = ui_event_payload(
            &SessionTurnEvent::Reasoning {
                id: "rs-1".to_string(),
                text: "thinking ".to_string(),
                phase: crate::llm::ReasoningPhase::Delta,
            },
            run_id,
        );
        assert_eq!(delta.name, "llm-reasoning");
        assert_eq!(
            delta.payload,
            json!({ "runId": "run-1", "id": "rs-1", "text": "thinking ", "phase": "delta" })
        );

        let complete = ui_event_payload(
            &SessionTurnEvent::Reasoning {
                id: "rs-1".to_string(),
                text: "thinking done".to_string(),
                phase: crate::llm::ReasoningPhase::Complete,
            },
            run_id,
        );
        assert_eq!(complete.name, "llm-reasoning");
        assert_eq!(
            complete.payload,
            json!({ "runId": "run-1", "id": "rs-1", "text": "thinking done", "phase": "complete" })
        );

        // Reasoning must never produce a trace event — the trace is intended
        // for tool calls, results, and warnings, not ephemeral model
        // reasoning content.
        let trace = trace_event_for_session_turn_event(
            &SessionTurnEvent::Reasoning {
                id: "rs-1".to_string(),
                text: "should not trace".to_string(),
                phase: crate::llm::ReasoningPhase::Complete,
            },
            "session-1",
            "main",
            123,
        );
        assert!(trace.is_none());
    }

    #[test]
    fn trace_events_are_derived_without_a_tauri_app_handle() {
        let trace = trace_event_for_session_turn_event(
            &SessionTurnEvent::ToolCall {
                id: "call-1".to_string(),
                name: "read_file".to_string(),
                arguments: json!({ "path": "src/lib.rs", "api_key": "sk-test" }),
            },
            "session-1",
            "main",
            123,
        )
        .unwrap();

        let value = serde_json::to_value(trace).unwrap();
        assert_eq!(value["type"], "tool_call");
        assert_eq!(value["session_id"], "session-1");
        assert_eq!(value["tool_name"], "read_file");
        let arguments: serde_json::Value =
            serde_json::from_str(value["arguments_redacted"].as_str().unwrap()).unwrap();
        assert_eq!(arguments["path"], "src/lib.rs");
        assert_eq!(arguments["api_key"], "[REDACTED]");
        assert!(!value["arguments_redacted"]
            .as_str()
            .unwrap()
            .contains("sk-test"));

        let edit_trace = trace_event_for_session_turn_event(
            &SessionTurnEvent::ToolCall {
                id: "call-2".to_string(),
                name: "source_edit".to_string(),
                arguments: json!({
                    "path": "src/lib.rs",
                    "old_text": "raw old",
                    "new_text": "raw new"
                }),
            },
            "session-1",
            "main",
            123,
        )
        .unwrap();
        let value = serde_json::to_value(edit_trace).unwrap();
        let arguments: serde_json::Value =
            serde_json::from_str(value["arguments_redacted"].as_str().unwrap()).unwrap();
        assert_eq!(arguments["path"], "src/lib.rs");
        assert_eq!(arguments["old_text"], "[REDACTED]");
        assert_eq!(arguments["new_text"], "[REDACTED]");
        assert!(!value["arguments_redacted"]
            .as_str()
            .unwrap()
            .contains("raw old"));
        assert!(!value["arguments_redacted"]
            .as_str()
            .unwrap()
            .contains("raw new"));

        let trace = trace_event_for_session_turn_event(
            &SessionTurnEvent::ToolResult {
                id: "call-1".to_string(),
                name: "read_file".to_string(),
                result: "x".repeat(250),
            },
            "session-1",
            "main",
            123,
        )
        .unwrap();

        let value = serde_json::to_value(trace).unwrap();
        assert_eq!(value["type"], "tool_result");
        assert_eq!(value["session_id"], "session-1");
        assert_eq!(value["tool_name"], "read_file");
        assert_eq!(value["result_summary"].as_str().unwrap().len(), 200);

        let trace = trace_event_for_session_turn_event(
            &SessionTurnEvent::ToolResult {
                id: "call-2".to_string(),
                name: "read_file".to_string(),
                result: r#"read failed: {"token":"sk-result"}"#.to_string(),
            },
            "session-1",
            "main",
            123,
        )
        .unwrap();

        let value = serde_json::to_value(trace).unwrap();
        assert_eq!(
            value["result_summary"],
            r#"read failed: {"token":"[REDACTED]"}"#
        );
        assert!(!value["result_summary"]
            .as_str()
            .unwrap()
            .contains("sk-result"));
    }

    #[test]
    fn verification_job_requires_high_risk_response_and_workspace() {
        let workspace = ActiveWorkspaceContext {
            workspace_path: PathBuf::from("/tmp/workspace"),
            source_edit_allowed: true,
        };

        assert!(verification_job_request(
            "openai",
            "gpt-4",
            "key",
            Some(&workspace),
            "plain response",
            "prompt",
            Some("session-1"),
            "run-1",
            false,
        )
        .is_none());

        let job = verification_job_request(
            "openai",
            "gpt-4",
            "key",
            Some(&workspace),
            "```rust\nfn main() {}\n```",
            "prompt",
            Some("session-1"),
            "run-1",
            false,
        )
        .unwrap();

        assert_eq!(job.workspace, workspace);
        assert_eq!(job.session_id.as_deref(), Some("session-1"));

        let source_edit_job = verification_job_request(
            "openai",
            "gpt-4",
            "key",
            Some(&workspace),
            "done",
            "prompt",
            Some("session-1"),
            "run-1",
            true,
        )
        .unwrap();
        assert_eq!(source_edit_job.response_to_verify, "done");
    }

    #[test]
    fn verification_notes_follow_schedule_order_not_completion_order() {
        let store = crate::session_store::SessionStore::in_memory_for_test().unwrap();
        let pass = VerificationResult {
            status: VerificationStatus::Pass,
            ..Default::default()
        };
        let concern = VerificationResult {
            status: VerificationStatus::Concerns,
            concerns: vec!["New concern".into(), "New concern".into()],
            ..Default::default()
        };
        for newest_first in [true, false] {
            let sid = store
                .create_session("test", "openai", "model", None)
                .unwrap()
                .id;
            store.create_note(&sid, "user", "Keep this", None).unwrap();
            let old = store.begin_verification(&sid);
            let new = store.begin_verification(&sid);
            let mut jobs = [(old, &pass), (new, &concern)];
            if newest_first {
                jobs.reverse();
            }
            for (ticket, result) in jobs {
                store
                    .finish_verification(ticket, |notes| verification_note_actions(result, notes))
                    .unwrap();
            }
            let notes = store.list_unresolved_notes(&sid).unwrap();
            assert_eq!(notes.len(), 2);
            let prompt = append_unresolved_notes("next".into(), &notes);
            assert!(prompt.contains("New concern"), "{prompt}");
            assert!(prompt.contains("Keep this"), "{prompt}");
            // Unavailable preserves the last committed context; it cannot revive a stale pass.
            let late = store.begin_verification(&sid);
            let latest = store.begin_verification(&sid);
            for (ticket, result) in [(latest, &VerificationResult::default()), (late, &pass)] {
                store
                    .finish_verification(ticket, |notes| verification_note_actions(result, notes))
                    .unwrap();
            }
            let after = store.list_unresolved_notes(&sid).unwrap();
            assert_eq!(append_unresolved_notes("next".into(), &after), prompt);
        }
    }

    #[test]
    fn verification_note_actions_preserve_existing_outcomes() {
        let concerns = VerificationResult {
            status: VerificationStatus::Concerns,
            concerns: vec!["check one".to_string(), "check two".to_string()],
            summary: "concerns".to_string(),
        };
        assert_eq!(
            verification_note_actions(&concerns, &[]),
            vec![
                VerificationNoteAction::Create {
                    note_type: "verification_concern".to_string(),
                    content: "check one".to_string(),
                },
                VerificationNoteAction::Create {
                    note_type: "verification_concern".to_string(),
                    content: "check two".to_string(),
                },
            ]
        );

        let pass = VerificationResult {
            status: VerificationStatus::Pass,
            concerns: vec![],
            summary: "ok".to_string(),
        };
        assert_eq!(
            verification_note_actions(
                &pass,
                &[
                    note("a", "verification_concern", "old"),
                    note("b", "human_note", "keep"),
                ],
            ),
            vec![VerificationNoteAction::Resolve {
                note_id: "a".to_string()
            }]
        );

        let fail = VerificationResult {
            status: VerificationStatus::Fail,
            concerns: vec![],
            summary: "unsafe".to_string(),
        };
        let stale = note("old", "verification_fail", "previous failure");
        for result in [&fail, &concerns] {
            let changes = verification_note_actions(result, std::slice::from_ref(&stale));
            assert_eq!(
                changes[0],
                VerificationNoteAction::Resolve {
                    note_id: "old".into()
                }
            );
            assert_eq!(changes[1..], verification_note_actions(result, &[]));
        }
        assert_eq!(
            verification_note_actions(&fail, &[]),
            vec![VerificationNoteAction::Create {
                note_type: "verification_fail".to_string(),
                content: "unsafe".to_string()
            }]
        );

        let unavailable = VerificationResult {
            status: VerificationStatus::Unavailable,
            concerns: vec![],
            summary: "timeout".to_string(),
        };
        assert!(verification_note_actions(&unavailable, &[]).is_empty());
    }

    #[test]
    fn active_workspace_resolution_covers_none_invalid_and_valid() {
        let none = resolve_active_workspace_context(ActiveWorkspaceProbe::NoWorkspace);
        assert!(none.workspace_id.is_none());
        assert!(none.tool_context.is_none());

        let selection = ActiveWorkspaceSelection {
            id: "ws1".to_string(),
            path: PathBuf::from("/tmp/workspace"),
        };
        let invalid = resolve_active_workspace_context(ActiveWorkspaceProbe::Invalid {
            selection: selection.clone(),
            reason: "missing".to_string(),
        });
        assert_eq!(invalid.workspace_id.as_deref(), Some("ws1"));
        assert!(invalid.tool_context.is_none());

        let valid = resolve_active_workspace_context(ActiveWorkspaceProbe::Valid { selection });
        assert_eq!(valid.workspace_id.as_deref(), Some("ws1"));
        let tool_context = valid.tool_context.unwrap();
        assert_eq!(tool_context.workspace_path, PathBuf::from("/tmp/workspace"));
        assert!(tool_context.source_edit_allowed);
    }

    #[tokio::test]
    async fn streaming_turn_success_uses_adapters_for_persistence_events_and_verification() {
        let history = vec![
            user_message("write code"),
            assistant_message("```rust\nfn main() {}\n```"),
        ];
        let mut adapters =
            FakeSessionTurnAdapters::with_stream_result(Ok(StreamCompletionResult {
                full_response: "```rust\nfn main() {}\n```".to_string(),
                history: Some(history.clone()),
                source_edit_succeeded: false,
                prompt_tokens: 18,
                response_tokens: 6,
                tool_calls: 1,
                acp_session_id: None,
                acp_turn_blocks: None,
            }));
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            StreamingTurnRequest {
                run_id: "run-success".to_string(),
                provider: "openai".to_string(),
                prompt: "write code".to_string(),
                model: "gpt-test".to_string(),
                variant: Some("reasoning-high".to_string()),
                session_id: Some("session-1".to_string()),
                invoked_skill: None,
                agent_id: None,
                delegated_agent: None,
                delegate_provider: "openai".to_string(),
                delegate_model: "gpt-4o-mini".to_string(),
                delegate_api_key: "api-key".to_string(),
            },
        )
        .await;
        let completed_run_id = match result {
            Ok(run_id) => run_id,
            Err(err) => panic!("turn failed: {} {}", err.code, err.message),
        };
        assert_eq!(completed_run_id, "run-success");

        assert_eq!(
            *adapters.validated_bindings.lock().unwrap(),
            vec![("session-1".to_string(), Some("workspace-1".to_string()))]
        );
        assert_eq!(
            adapters.stream_requests.lock().unwrap()[0]
                .variant
                .as_deref(),
            Some("reasoning-high")
        );

        let stream_requests = adapters.stream_requests.lock().unwrap();
        assert_eq!(stream_requests.len(), 1);
        let stream_request = &stream_requests[0];
        assert_eq!(stream_request.provider, "openai");
        assert_eq!(stream_request.prompt, "write code");
        assert_eq!(stream_request.model, "gpt-test");
        assert_eq!(stream_request.api_key, "api-key");
        assert_eq!(stream_request.delegate_provider, "openai");
        assert_eq!(stream_request.delegate_model, "gpt-4o-mini");
        assert_eq!(stream_request.delegate_api_key, "api-key");
        assert_eq!(stream_request.chat_history, Vec::<Message>::new());
        assert!(stream_request.matched_skills_section.is_none());
        assert!(stream_request.invoked_skill_section.is_none());
        assert!(!stream_request.skill_script_available);
        assert_eq!(
            stream_request.workspace,
            Some(ActiveWorkspaceContext {
                workspace_path: PathBuf::from("/tmp/workspace"),
                source_edit_allowed: true,
            })
        );
        drop(stream_requests);

        assert_eq!(
            *adapters.stream_events.lock().unwrap(),
            vec![(
                "session-1".to_string(),
                "main".to_string(),
                SessionTurnEvent::TextToken("hello".to_string()),
            )]
        );
        assert_eq!(
            *adapters.done_traces.lock().unwrap(),
            vec![(
                "session-1".to_string(),
                "main".to_string(),
                "```rust\nfn main() {}\n```".len(),
                18,
                6,
                1,
            )]
        );
        assert_eq!(adapters.done_responses.lock().unwrap().len(), 1);
        assert_eq!(
            adapters.done_responses.lock().unwrap()[0].0,
            "run-success".to_string()
        );
        assert_eq!(
            adapters.done_responses.lock().unwrap()[0].1,
            "```rust\nfn main() {}\n```".to_string()
        );

        let persisted = adapters.stored_detail("session-1");
        let display: serde_json::Value =
            serde_json::from_str(&persisted.display_transcript).unwrap();
        assert_eq!(
            display,
            json!([
                { "role": "user", "content": "write code" },
                {
                    "role": "assistant",
                    "content": "```rust\nfn main() {}\n```",
                    "blocks": [
                        { "kind": "text", "id": "text-0", "text": "```rust\nfn main() {}\n```" }
                    ]
                },
            ])
        );
        let model_history: Vec<Message> =
            serde_json::from_str(persisted.model_history.as_ref().unwrap()).unwrap();
        assert_eq!(model_history, history);
        assert_eq!(
            persisted.status, "active",
            "persist_turn activates the draft in the same write"
        );

        let verifications = adapters.verifications.lock().unwrap();
        assert_eq!(verifications.len(), 1);
        assert_eq!(verifications[0].provider, "openai");
        assert_eq!(verifications[0].model, "gpt-test");
        assert_eq!(verifications[0].api_key, "api-key");
        assert_eq!(verifications[0].session_id.as_deref(), Some("session-1"));
        assert_eq!(
            verifications[0].workspace.workspace_path,
            PathBuf::from("/tmp/workspace")
        );
    }

    #[tokio::test]
    async fn streaming_turn_persists_resolved_default_when_variant_falls_back() {
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(StreamCompletionResult {
            full_response: "done".to_string(),
            history: None,
            source_edit_succeeded: false,
            prompt_tokens: 1,
            response_tokens: 1,
            tool_calls: 0,
            acp_session_id: None,
            acp_turn_blocks: None,
        }));

        let result = run_streaming_turn(
            adapters.deps(),
            StreamingTurnRequest {
                run_id: "run-variant-fallback".to_string(),
                provider: "openai".to_string(),
                prompt: "hello".to_string(),
                model: "gpt-5.2".to_string(),
                variant: Some("missing-variant".to_string()),
                session_id: Some("session-1".to_string()),
                invoked_skill: None,
                agent_id: None,
                delegated_agent: None,
                delegate_provider: "openai".to_string(),
                delegate_model: "gpt-4o-mini".to_string(),
                delegate_api_key: "api-key".to_string(),
            },
        )
        .await;

        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(
            adapters.stream_requests.lock().unwrap()[0]
                .variant
                .as_deref(),
            Some("missing-variant")
        );
        assert_eq!(
            *adapters.model_updates.lock().unwrap(),
            vec![(
                "session-1".to_string(),
                "openai".to_string(),
                "gpt-5.2".to_string(),
                None,
            )]
        );
    }

    #[tokio::test]
    async fn successful_source_edit_turn_schedules_verification_for_short_response() {
        let history = vec![user_message("edit it"), assistant_message("Done.")];
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(StreamCompletionResult {
            full_response: "Done.".to_string(),
            history: Some(history),
            source_edit_succeeded: true,
            prompt_tokens: 4,
            response_tokens: 1,
            tool_calls: 0,
            acp_session_id: None,
            acp_turn_blocks: None,
        }));

        let result = run_streaming_turn(
            adapters.deps(),
            StreamingTurnRequest {
                run_id: "run-source-edit".to_string(),
                provider: "openai".to_string(),
                prompt: "edit it".to_string(),
                model: "gpt-test".to_string(),
                variant: None,
                session_id: Some("session-1".to_string()),
                invoked_skill: None,
                agent_id: None,
                delegated_agent: None,
                delegate_provider: "openai".to_string(),
                delegate_model: "gpt-4o-mini".to_string(),
                delegate_api_key: "api-key".to_string(),
            },
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let verifications = adapters.verifications.lock().unwrap();
        assert_eq!(verifications.len(), 1);
        assert_eq!(verifications[0].response_to_verify, "Done.");
    }

    #[tokio::test]
    async fn unsuccessful_source_edit_attempt_does_not_schedule_short_response_verification() {
        let history = vec![
            user_message("edit it"),
            assistant_message("Could not edit."),
        ];
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(StreamCompletionResult {
            full_response: "Could not edit.".to_string(),
            history: Some(history),
            source_edit_succeeded: false,
            prompt_tokens: 3,
            response_tokens: 3,
            tool_calls: 0,
            acp_session_id: None,
            acp_turn_blocks: None,
        }));

        let result = run_streaming_turn(
            adapters.deps(),
            StreamingTurnRequest {
                run_id: "run-unsuccessful-edit".to_string(),
                provider: "openai".to_string(),
                prompt: "edit it".to_string(),
                model: "gpt-test".to_string(),
                variant: None,
                session_id: Some("session-1".to_string()),
                invoked_skill: None,
                agent_id: None,
                delegated_agent: None,
                delegate_provider: "openai".to_string(),
                delegate_model: "gpt-4o-mini".to_string(),
                delegate_api_key: "api-key".to_string(),
            },
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert!(adapters.verifications.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn streaming_turn_failure_persists_controlled_stop_with_failed_prompt() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Err(
            LlmError::ControlledStop("Agent stopped".to_string()),
        ));
        let prior_history = vec![user_message("before"), assistant_message("answer")];
        let prior_history_json = serde_json::to_string(&prior_history).unwrap();
        adapters.seed_store(
            "session-1",
            r#"[{"role":"user","content":"hi"}]"#,
            Some(&prior_history_json),
        );

        let err = run_streaming_turn(
            adapters.deps(),
            StreamingTurnRequest {
                run_id: "run-controlled-stop".to_string(),
                provider: "openai".to_string(),
                prompt: "hi".to_string(),
                model: "gpt-test".to_string(),
                variant: None,
                session_id: Some("session-1".to_string()),
                invoked_skill: None,
                agent_id: None,
                delegated_agent: None,
                delegate_provider: "openai".to_string(),
                delegate_model: "gpt-4o-mini".to_string(),
                delegate_api_key: "api-key".to_string(),
            },
        )
        .await
        .unwrap_err();

        assert_eq!(err.code, "CONTROLLED_STOP");
        assert_eq!(
            *adapters.error_traces.lock().unwrap(),
            vec![(
                "session-1".to_string(),
                "main".to_string(),
                "CONTROLLED_STOP".to_string(),
            )]
        );
        assert_eq!(adapters.emitted_errors.lock().unwrap().len(), 1);
        assert_eq!(
            adapters.emitted_errors.lock().unwrap()[0].1,
            "CONTROLLED_STOP".to_string()
        );
        assert!(adapters.done_responses.lock().unwrap().is_empty());
        assert!(adapters.verifications.lock().unwrap().is_empty());

        let persisted = adapters.stored_detail("session-1");
        let model_history: Vec<Message> =
            serde_json::from_str(persisted.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(
            model_history,
            vec![
                user_message("before"),
                assistant_message("answer"),
                user_message("hi"),
            ]
        );
        let display: serde_json::Value =
            serde_json::from_str(&persisted.display_transcript).unwrap();
        assert_eq!(display[0], json!({ "role": "user", "content": "hi" }));
        assert_eq!(display[1]["content"], "Agent stopped");
        assert_eq!(display[1]["error"], false);
        assert_eq!(display[1]["controlled_stop"], true);
        assert!(adapters.ingests.lock().unwrap().is_empty());
    }

    #[test]
    fn production_memory_adapter_is_a_noop() {
        let memory = NoOpMemory;
        assert_eq!(
            memory
                .recall(MemoryRecallRequest {
                    prompt: "write code".to_string(),
                    session_id: Some("session-1".to_string()),
                    workspace_id: Some("workspace-1".to_string()),
                })
                .unwrap(),
            None
        );
        memory.schedule_ingest(MemoryIngestJobRequest {
            display_transcript: "[]".to_string(),
            session_id: "session-1".to_string(),
            workspace_id: Some("workspace-1".to_string()),
        });
    }

    fn successful_history_turn(prompt: &str, reply: &str) -> StreamCompletionResult {
        StreamCompletionResult {
            full_response: reply.to_string(),
            history: Some(vec![user_message(prompt), assistant_message(reply)]),
            source_edit_succeeded: false,
            prompt_tokens: 4,
            response_tokens: 2,
            tool_calls: 0,
            acp_session_id: None,
            acp_turn_blocks: None,
        }
    }

    #[tokio::test]
    async fn unknown_delegated_agent_injects_failure_note_and_proceeds() {
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(successful_history_turn(
            "original prompt",
            "handled",
        )));
        let mut request = streaming_request("run-delegation", "original prompt", Some("session-1"));
        request.delegated_agent = Some(DelegatedAgentRequest {
            name: "missing".to_string(),
            task: "do the thing".to_string(),
        });

        let result = run_streaming_turn(adapters.deps(), request).await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let streams = adapters.stream_requests.lock().unwrap();
        assert!(streams[0].prompt.contains("Delegated report from @missing"));
        assert!(streams[0].prompt.contains("agent not found"));
        assert!(streams[0].prompt.contains("original prompt"));
    }

    fn streaming_request(
        run_id: &str,
        prompt: &str,
        session_id: Option<&str>,
    ) -> StreamingTurnRequest {
        StreamingTurnRequest {
            run_id: run_id.to_string(),
            provider: "openai".to_string(),
            prompt: prompt.to_string(),
            model: "gpt-test".to_string(),
            variant: None,
            session_id: session_id.map(str::to_string),
            invoked_skill: None,
            agent_id: None,
            delegated_agent: None,
            delegate_provider: "openai".to_string(),
            delegate_model: "gpt-4o-mini".to_string(),
            delegate_api_key: "api-key".to_string(),
        }
    }

    fn agent_definition(name: &str) -> AgentDefinition {
        AgentDefinition {
            name: name.to_string(),
            description: "test agent".to_string(),
            source: crate::agents::AgentSource::Workspace,
            body: "test instructions".to_string(),
            tools: Vec::new(),
            skills: Vec::new(),
            model: None,
            worker_model: None,
            orchestration: None,
            max_turns: crate::agents::DEFAULT_MAX_TURNS,
            deadline: None,
            network: false,
        }
    }

    fn detailed_model(provider: &str, model: &str) -> crate::agents::AgentModelRef {
        crate::agents::AgentModelRef::Detailed {
            provider: Some(provider.to_string()),
            model: model.to_string(),
        }
    }

    fn pre_stream_adapters() -> FakeSessionTurnAdapters {
        FakeSessionTurnAdapters::with_stream_result(Ok(successful_history_turn("unused", "unused")))
    }

    async fn expect_pre_stream_error(
        adapters: &FakeSessionTurnAdapters,
        request: StreamingTurnRequest,
        expected_code: &str,
    ) {
        let run_id = request.run_id.clone();
        let err = run_streaming_turn(adapters.deps(), request)
            .await
            .unwrap_err();
        assert_eq!(err.code, expected_code);
        assert_eq!(
            *adapters.emitted_errors.lock().unwrap(),
            vec![(run_id, expected_code.to_string())]
        );
        assert!(adapters.stream_requests.lock().unwrap().is_empty());
        assert!(adapters.error_traces.lock().unwrap().is_empty());
        assert!(adapters.done_responses.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn pre_stream_api_key_failure_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        adapters.api_key_failures.push("openai".to_string());

        expect_pre_stream_error(
            &adapters,
            streaming_request("run-no-api-key", "hello", Some("session-1")),
            "API_KEY_MISSING",
        )
        .await;
    }

    #[tokio::test]
    async fn pre_stream_workspace_binding_failure_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        adapters.workspace_binding_error = Some("workspace binding mismatch".to_string());

        expect_pre_stream_error(
            &adapters,
            streaming_request("run-bad-binding", "hello", Some("session-1")),
            "PROVIDER_ERROR",
        )
        .await;
    }

    #[tokio::test]
    async fn pre_stream_model_update_failure_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        adapters.model_update_error = Some("model selection unavailable".to_string());

        expect_pre_stream_error(
            &adapters,
            streaming_request("run-model-update", "hello", Some("session-1")),
            "PROVIDER_ERROR",
        )
        .await;
    }

    #[tokio::test]
    async fn pre_stream_custom_agent_without_workspace_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        adapters.active_workspace = None;
        let mut request = streaming_request("run-agent-no-workspace", "hello", Some("session-1"));
        request.agent_id = Some("reviewer".to_string());

        expect_pre_stream_error(&adapters, request, "PROVIDER_ERROR").await;
    }

    #[tokio::test]
    async fn pre_stream_missing_agent_emits_one_run_keyed_error() {
        let adapters = pre_stream_adapters();
        let mut request = streaming_request("run-missing-agent", "hello", Some("session-1"));
        request.agent_id = Some("missing".to_string());

        expect_pre_stream_error(&adapters, request, "PROVIDER_ERROR").await;
    }

    #[tokio::test]
    async fn pre_stream_delegate_key_failure_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        let mut agent = agent_definition("reviewer");
        agent.model = Some(detailed_model("anthropic", "claude-test"));
        adapters.agents = vec![agent];
        adapters.api_key_failures.push("anthropic".to_string());
        let mut request = streaming_request("run-delegate-key", "hello", Some("session-1"));
        request.delegated_agent = Some(DelegatedAgentRequest {
            name: "reviewer".to_string(),
            task: "inspect it".to_string(),
        });

        expect_pre_stream_error(&adapters, request, "API_KEY_MISSING").await;
    }

    #[tokio::test]
    async fn pre_stream_delegation_without_workspace_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        adapters.active_workspace = None;
        adapters.agents = vec![agent_definition("reviewer")];
        let mut request =
            streaming_request("run-delegate-no-workspace", "hello", Some("session-1"));
        request.delegated_agent = Some(DelegatedAgentRequest {
            name: "reviewer".to_string(),
            task: "inspect it".to_string(),
        });

        expect_pre_stream_error(&adapters, request, "PROVIDER_ERROR").await;
    }

    #[tokio::test]
    async fn pre_stream_worker_key_failure_emits_one_run_keyed_error() {
        let mut adapters = pre_stream_adapters();
        let mut agent = agent_definition("sweeper");
        agent.orchestration = Some(AgentOrchestration::Sweep);
        agent.worker_model = Some(detailed_model("anthropic", "claude-worker"));
        adapters.agents = vec![agent];
        adapters.api_key_failures.push("anthropic".to_string());
        let mut request = streaming_request("run-worker-key", "hello", Some("session-1"));
        request.delegated_agent = Some(DelegatedAgentRequest {
            name: "sweeper".to_string(),
            task: "inspect it".to_string(),
        });

        expect_pre_stream_error(&adapters, request, "API_KEY_MISSING").await;
    }

    #[tokio::test]
    async fn textless_turn_emits_and_persists_the_fallback_without_touching_model_history() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("do the task", ""),
        ));
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-textless", "do the task", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(
            adapters.done_responses.lock().unwrap()[0].1,
            EMPTY_RESPONSE_FALLBACK
        );
        let persisted = adapters.stored_detail("session-1");
        let display: serde_json::Value =
            serde_json::from_str(&persisted.display_transcript).unwrap();
        assert_eq!(display[1]["content"], EMPTY_RESPONSE_FALLBACK);
        let model_history: Vec<Message> =
            serde_json::from_str(persisted.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(
            model_history,
            vec![user_message("do the task"), assistant_message("")]
        );
        assert!(adapters.verifications.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_delegated_turn_keeps_the_effective_prompt_in_model_history() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Err(
            LlmError::ProviderError("boom".to_string()),
        ));
        adapters.seed_store("session-1", "[]", Some("[]"));
        let mut request =
            streaming_request("run-delegated-fail", "original prompt", Some("session-1"));
        request.delegated_agent = Some(DelegatedAgentRequest {
            name: "missing".to_string(),
            task: "do the thing".to_string(),
        });

        run_streaming_turn(adapters.deps(), request)
            .await
            .unwrap_err();

        let sent_prompt = adapters.stream_requests.lock().unwrap()[0].prompt.clone();
        assert!(sent_prompt.contains("Delegated report from @missing"));
        let persisted = adapters.stored_detail("session-1");
        let model_history: Vec<Message> =
            serde_json::from_str(persisted.model_history.as_deref().unwrap()).unwrap();
        assert_eq!(model_history, vec![user_message(&sent_prompt)]);
        let display: serde_json::Value =
            serde_json::from_str(&persisted.display_transcript).unwrap();
        assert_eq!(
            display[0],
            json!({"role": "user", "content": "original prompt"})
        );
    }
    #[tokio::test]
    async fn streaming_turn_recalls_memory_from_user_prompt_before_stream() {
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(successful_history_turn(
            "write code",
            "```rust\nfn main() {}\n```",
        )));

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-recall", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let recalls = adapters.recall_requests.lock().unwrap();
        assert_eq!(recalls.len(), 1);
        assert_eq!(recalls[0].prompt, "write code");
        assert_eq!(recalls[0].session_id.as_deref(), Some("session-1"));
        assert_eq!(recalls[0].workspace_id.as_deref(), Some("workspace-1"));
        assert!(adapters.stream_requests.lock().unwrap().len() == 1);
    }

    #[tokio::test]
    async fn empty_memory_recall_injects_no_section_and_still_streams() {
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(successful_history_turn(
            "write code",
            "```rust\nfn main() {}\n```",
        )));

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-empty-recall", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(adapters.recall_requests.lock().unwrap().len(), 1);
        assert!(adapters.stream_requests.lock().unwrap()[0]
            .memory_section
            .is_none());
        assert_eq!(adapters.done_responses.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn recalled_memory_is_a_harness_profile_sibling_not_appended_to_the_user_prompt() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("write code", "```rust\nfn main() {}\n```"),
        ));
        adapters.recalled_section = Some("## Memory\nprefer bun".to_string());

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-memory-section", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let stream_request = &adapters.stream_requests.lock().unwrap()[0];
        assert_eq!(stream_request.prompt, "write code");
        assert_eq!(
            stream_request.memory_section.as_deref(),
            Some("## Memory\nprefer bun")
        );
    }

    #[tokio::test]
    async fn memory_recall_error_is_ignored_and_the_turn_still_streams() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("write code", "```rust\nfn main() {}\n```"),
        ));
        adapters.recall_error = Some("store unavailable".to_string());

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-recall-error", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(adapters.recall_requests.lock().unwrap().len(), 1);
        assert!(adapters.stream_requests.lock().unwrap()[0]
            .memory_section
            .is_none());
        assert_eq!(adapters.done_responses.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn skill_match_keys_off_the_user_prompt_not_recalled_memory() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("debug the failing stream", "ok"),
        ));
        adapters.skills = vec![skill(
            "diagnose",
            "debug broken behavior and failing tests",
            "Reproduce first.",
        )];
        adapters.recalled_section = Some("## Memory\nprefer bun not npm".to_string());

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request(
                "run-skill-match",
                "debug the failing stream",
                Some("session-1"),
            ),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let stream_request = &adapters.stream_requests.lock().unwrap()[0];
        assert_eq!(stream_request.prompt, "debug the failing stream");
        assert!(stream_request
            .matched_skills_section
            .as_deref()
            .unwrap()
            .contains("diagnose"));
        assert_eq!(
            stream_request.memory_section.as_deref(),
            Some("## Memory\nprefer bun not npm")
        );
        assert_eq!(
            adapters.recall_requests.lock().unwrap()[0].prompt,
            "debug the failing stream"
        );
    }

    #[tokio::test]
    async fn invoked_skill_still_keys_off_the_user_prompt_not_recalled_memory() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("write regression tests", "ok"),
        ));
        adapters.skills = vec![skill(
            "tdd",
            "test driven development workflow",
            "Use red-green-refactor.",
        )];
        adapters.recalled_section = Some("## Memory\nprefer bun not npm".to_string());

        let mut request = streaming_request(
            "run-invoked-skill",
            "/tdd write regression tests",
            Some("session-1"),
        );
        request.invoked_skill = Some(InvokedSkillRequest {
            name: "tdd".to_string(),
            args: Some("write regression tests".to_string()),
        });

        let result = run_streaming_turn(adapters.deps(), request).await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let stream_request = &adapters.stream_requests.lock().unwrap()[0];
        assert_eq!(stream_request.prompt, "write regression tests");
        assert!(stream_request.matched_skills_section.is_none());
        assert!(stream_request
            .invoked_skill_section
            .as_deref()
            .unwrap()
            .contains("Use red-green-refactor."));
        assert_eq!(
            adapters.recall_requests.lock().unwrap()[0].prompt,
            "/tdd write regression tests"
        );
    }

    #[tokio::test]
    async fn successful_persist_schedules_memory_ingest_once() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("write code", "```rust\nfn main() {}\n```"),
        ));
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-ingest", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let ingests = adapters.ingests.lock().unwrap();
        assert_eq!(ingests.len(), 1);
        assert_eq!(ingests[0].session_id, "session-1");
        assert_eq!(ingests[0].workspace_id.as_deref(), Some("workspace-1"));
        let display: serde_json::Value =
            serde_json::from_str(&ingests[0].display_transcript).unwrap();
        assert_eq!(
            display,
            json!([
                { "role": "user", "content": "write code" },
                {
                    "role": "assistant",
                    "content": "```rust\nfn main() {}\n```",
                    "blocks": [
                        { "kind": "text", "id": "text-0", "text": "```rust\nfn main() {}\n```" }
                    ]
                },
            ])
        );
    }

    #[tokio::test]
    async fn persist_failure_does_not_schedule_memory_ingest() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("write code", "```rust\nfn main() {}\n```"),
        ));
        // A store without the session row makes every persist fail; the turn
        // still completes but no Memory ingest may be scheduled.
        adapters.store = Some(crate::session_store::SessionStore::in_memory_for_test().unwrap());

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-persist-fail", "write code", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(adapters.recall_requests.lock().unwrap().len(), 1);
        assert!(adapters.ingests.lock().unwrap().is_empty());
        assert!(adapters
            .store
            .as_ref()
            .unwrap()
            .get_session("session-1")
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn provider_failure_does_not_schedule_memory_ingest() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Err(
            LlmError::ProviderError("boom".to_string()),
        ));
        let model_history =
            serde_json::to_string(&vec![user_message("prior"), assistant_message("answer")])
                .unwrap();
        adapters.seed_store(
            "session-1",
            r#"[{"role":"user","content":"hi"}]"#,
            Some(&model_history),
        );

        let err = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-provider-fail", "hi", Some("session-1")),
        )
        .await
        .unwrap_err();

        assert_eq!(err.code, "PROVIDER_ERROR");
        assert!(adapters.ingests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn streaming_turn_recalls_and_schedules_memory_ingest() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("inspect", "looks fine"),
        ));
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-memory-ingest", "inspect", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let recalls = adapters.recall_requests.lock().unwrap();
        assert_eq!(recalls.len(), 1);
        assert_eq!(recalls[0].prompt, "inspect");
        drop(recalls);

        let ingests = adapters.ingests.lock().unwrap();
        assert_eq!(ingests.len(), 1);
        assert_eq!(ingests[0].session_id, "session-1");
        assert_eq!(ingests[0].workspace_id.as_deref(), Some("workspace-1"));
    }

    #[tokio::test]
    async fn unscoped_session_recalls_memory_without_a_workspace_id() {
        let mut adapters = FakeSessionTurnAdapters::with_stream_result(Ok(
            successful_history_turn("hello", "hi there"),
        ));
        adapters.active_workspace = None;
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-unscoped", "hello", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let recalls = adapters.recall_requests.lock().unwrap();
        assert_eq!(recalls.len(), 1);
        assert_eq!(recalls[0].prompt, "hello");
        assert_eq!(recalls[0].session_id.as_deref(), Some("session-1"));
        assert!(recalls[0].workspace_id.is_none());
        drop(recalls);

        let ingests = adapters.ingests.lock().unwrap();
        assert_eq!(ingests.len(), 1);
        assert_eq!(ingests[0].session_id, "session-1");
        assert!(ingests[0].workspace_id.is_none());
    }

    #[tokio::test]
    async fn successful_stream_without_model_history_does_not_schedule_memory_ingest() {
        let mut adapters =
            FakeSessionTurnAdapters::with_stream_result(Ok(StreamCompletionResult {
                full_response: "done".to_string(),
                history: None,
                source_edit_succeeded: false,
                prompt_tokens: 1,
                response_tokens: 1,
                tool_calls: 0,
                acp_session_id: None,
                acp_turn_blocks: None,
            }));
        adapters.seed_store("session-1", "[]", None);

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-no-history", "hello", Some("session-1")),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        assert_eq!(adapters.recall_requests.lock().unwrap().len(), 1);
        assert!(adapters.ingests.lock().unwrap().is_empty());
        assert_eq!(
            adapters.stored_detail("session-1").model_history,
            None,
            "nothing is persisted without provider history"
        );
    }

    #[tokio::test]
    async fn local_only_turn_recalls_memory_without_scheduling_ingest() {
        let adapters = FakeSessionTurnAdapters::with_stream_result(Ok(successful_history_turn(
            "hello", "hi there",
        )));

        let result = run_streaming_turn(
            adapters.deps(),
            streaming_request("run-local-only", "hello", None),
        )
        .await;
        if let Err(err) = result {
            panic!("turn failed: {} {}", err.code, err.message);
        }

        let recalls = adapters.recall_requests.lock().unwrap();
        assert_eq!(recalls.len(), 1);
        assert_eq!(recalls[0].prompt, "hello");
        assert!(recalls[0].session_id.is_none());
        assert_eq!(recalls[0].workspace_id.as_deref(), Some("workspace-1"));
        drop(recalls);

        assert_eq!(adapters.stream_requests.lock().unwrap().len(), 1);
        assert!(adapters.ingests.lock().unwrap().is_empty());
        assert_eq!(adapters.done_responses.lock().unwrap().len(), 1);
    }

    struct TestPersistence {
        saved_turns: std::sync::Mutex<Vec<SavedTurn>>,
        drafts_activated: std::sync::Mutex<Vec<String>>,
    }

    impl TestPersistence {
        fn new() -> Self {
            Self {
                saved_turns: std::sync::Mutex::new(Vec::new()),
                drafts_activated: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl TurnPersistenceAdapter for TestPersistence {
        fn activate_draft_if_needed(&self, session_id: &str) -> Result<(), String> {
            self.drafts_activated
                .lock()
                .unwrap()
                .push(session_id.to_string());
            Ok(())
        }

        fn save_turn_success(
            &self,
            session_id: &str,
            user_prompt: &str,
            assistant_reply: &str,
            model_history: Option<&str>,
        ) -> Result<(), String> {
            self.saved_turns.lock().unwrap().push((
                session_id.to_string(),
                user_prompt.to_string(),
                assistant_reply.to_string(),
                model_history.map(|s| s.to_string()),
            ));
            Ok(())
        }

        fn save_turn_failure(
            &self,
            _session_id: &str,
            _user_prompt: &str,
            _error_message: &str,
        ) -> Result<(), String> {
            Ok(())
        }

        fn save_turn_stopped(
            &self,
            _session_id: &str,
            _user_prompt: &str,
            _stopped_reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestEmitter {
        emitted: std::sync::Mutex<Vec<(String, String, SessionTurnEvent)>>,
    }

    impl TestEmitter {
        fn new() -> Self {
            Self {
                emitted: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl TurnEventEmitter for TestEmitter {
        fn emit_event(&self, session_id: &str, run_id: &str, event: &SessionTurnEvent) {
            self.emitted.lock().unwrap().push((
                session_id.to_string(),
                run_id.to_string(),
                event.clone(),
            ));
        }
    }

    struct TestLlm {
        response: String,
    }

    impl TurnLlmAdapter for TestLlm {
        fn stream_turn<'a>(
            &'a self,
            _prompt: &'a str,
            mut on_event: Box<dyn FnMut(SessionTurnEvent) + Send + 'a>,
        ) -> SessionTurnFuture<'a, Result<StreamCompletionResult, LlmError>> {
            on_event(SessionTurnEvent::TextToken(self.response.clone()));
            let result = StreamCompletionResult {
                full_response: self.response.clone(),
                history: Some(vec![user_message("Hi"), assistant_message(&self.response)]),
                source_edit_succeeded: false,
                prompt_tokens: 10,
                response_tokens: 15,
                tool_calls: 0,
                acp_session_id: None,
                acp_turn_blocks: None,
            };
            Box::pin(async move { Ok(result) })
        }
    }

    #[tokio::test]
    async fn orchestrator_executes_successful_turn() {
        use std::sync::Arc;
        let persistence = Arc::new(TestPersistence::new());
        let emitter = Arc::new(TestEmitter::new());
        let llm = TestLlm {
            response: "Hello! How can I help?".to_string(),
        };

        let orchestrator = TurnOrchestrator::new(persistence.clone(), emitter.clone(), llm);
        let summary: TurnSummary = orchestrator
            .execute_turn("session-1", "run-1", "Hi")
            .await
            .unwrap();

        assert_eq!(summary.full_response, "Hello! How can I help?");
        assert_eq!(summary.prompt_tokens, 10);
        assert_eq!(summary.response_tokens, 15);
        assert_eq!(summary.tool_calls, 0);

        let saved = persistence.saved_turns.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].0, "session-1");
        assert_eq!(saved[0].1, "Hi");
        assert_eq!(saved[0].2, "Hello! How can I help?");

        let emitted = emitter.emitted.lock().unwrap();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].0, "session-1");
        assert_eq!(emitted[0].1, "run-1");
        assert!(matches!(
            &emitted[0].2,
            SessionTurnEvent::TextToken(t) if t == "Hello! How can I help?"
        ));
    }

    struct TestFailingLlm {
        err: LlmError,
    }

    impl TurnLlmAdapter for TestFailingLlm {
        fn stream_turn<'a>(
            &'a self,
            _prompt: &'a str,
            _on_event: Box<dyn FnMut(SessionTurnEvent) + Send + 'a>,
        ) -> SessionTurnFuture<'a, Result<StreamCompletionResult, LlmError>> {
            let err = match &self.err {
                LlmError::ControlledStop(r) => LlmError::ControlledStop(r.clone()),
                LlmError::ProviderError(e) => LlmError::ProviderError(e.clone()),
                _ => LlmError::ProviderError("failed".to_string()),
            };
            Box::pin(async move { Err(err) })
        }
    }

    #[tokio::test]
    async fn orchestrator_handles_controlled_stop() {
        use std::sync::Arc;
        let persistence = Arc::new(TestPersistence::new());
        let emitter = Arc::new(TestEmitter::new());
        let llm = TestFailingLlm {
            err: LlmError::ControlledStop("Loop threshold exceeded".to_string()),
        };

        let orchestrator = TurnOrchestrator::new(persistence.clone(), emitter.clone(), llm);
        let err = orchestrator
            .execute_turn("session-1", "run-1", "Hi")
            .await
            .unwrap_err();

        assert!(matches!(err, LlmError::ControlledStop(_)));

        let saved = persistence.saved_turns.lock().unwrap();
        assert!(saved.is_empty());

        let drafts = persistence.drafts_activated.lock().unwrap();
        assert_eq!(*drafts, vec!["session-1".to_string()]);
    }

    #[tokio::test]
    async fn orchestrator_activates_draft_session_on_turn_start() {
        use std::sync::Arc;
        let persistence = Arc::new(TestPersistence::new());
        let emitter = Arc::new(TestEmitter::new());
        let llm = TestLlm {
            response: "Activated!".to_string(),
        };

        let orchestrator = TurnOrchestrator::new(persistence.clone(), emitter.clone(), llm);
        orchestrator
            .execute_turn("draft-session-99", "run-99", "Hello")
            .await
            .unwrap();

        let drafts = persistence.drafts_activated.lock().unwrap();
        assert_eq!(*drafts, vec!["draft-session-99".to_string()]);
    }
}
