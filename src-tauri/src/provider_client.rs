//! Builds the rig completion model for a provider id.
//!
//! New Credentialed Providers must be registered in
//! `providers::CREDENTIALED_PROVIDERS` and given a match arm in
//! [`completion_model`]. Custom Providers share the fallback arm.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use rig::http_client::{DynHttpClient, Exchange, HeaderMap, HeaderValue, HttpMiddleware};
use rig::providers::{anthropic, chatgpt, copilot, gemini, groq, mistral, openai, xai};
use rig::wasm_compat::WasmBoxedFuture;

use crate::models::{ModelInfo, ModelRegistry};
use crate::providers::{normalize_model_ids, CustomProvider};

pub(crate) type CompletionModel = rig::DynModel<rig::operation::Completion>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProviderClientError {
    /// Building the client failed (missing credential, refresh failure, ...).
    Client(String),
    /// The provider id is not a registered Credentialed Provider.
    Unsupported(String),
}

impl std::fmt::Display for ProviderClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Client(message) => f.write_str(message),
            Self::Unsupported(provider) => write!(f, "unsupported provider: {provider}"),
        }
    }
}

/// The completion model for `model` on `provider`.
///
/// `session` is the conversation id for providers that accept a session
/// header; a fresh UUID is generated when absent. OAuth providers read their
/// cached session and never start an interactive device flow here.
pub(crate) async fn completion_model(
    provider: &str,
    model: &str,
    api_key: &str,
    session: Option<&str>,
) -> Result<CompletionModel, ProviderClientError> {
    let client_err = |error: String| ProviderClientError::Client(error);
    let model = match provider {
        "openai" => openai::OpenAI::new(api_key).completion(model).into(),
        "chatgpt" => {
            let auth = chatgpt_authenticator()
                .auth_context(&rig::rig_reqwest::shared())
                .await
                .map_err(|e| client_err(e.to_string()))?;
            let mut config = openai::OpenAIConfig::with_key(&chatgpt::DIALECT, auth.api_key);
            if let Some(account) = auth.account_id {
                config = config.with_account_id(account);
            }
            config.client().completion(model).into()
        }
        "github_copilot" => {
            let config = copilot_config().await.map_err(client_err)?;
            let endpoints = ModelRegistry::copilot_supported_endpoints(model).await;
            copilot_completion_model(
                config,
                rig::rig_reqwest::shared(),
                model,
                endpoints.as_deref(),
            )
        }
        "grok" => {
            let access_token = grok_access_token(api_key).await.map_err(client_err)?;
            grok_subscription_client(&access_token)
                .completion(model)
                .into()
        }
        "xai" => xai::new(api_key).completion(model).into(),
        "anthropic" => anthropic::Anthropic::new(api_key).completion(model).into(),
        "gemini" => gemini::Gemini::new(api_key).completion(model).into(),
        "groq" => groq::new(api_key).completion(model).into(),
        "mistral" => mistral::new(api_key).completion(model).into(),
        "opencode_go" => {
            let http = opencode_go_http(session);
            match opencode_go_protocol(model) {
                OpencodeGoProtocol::AnthropicMessages => opencode_go_anthropic_config(api_key)
                    .connect(http)
                    .completion(model)
                    .into(),
                OpencodeGoProtocol::OpenAiResponses => opencode_go_openai_config(api_key)
                    .connect(http)
                    .responses(model)
                    .into(),
                OpencodeGoProtocol::OpenAiChatCompletions => opencode_go_openai_config(api_key)
                    .connect(http)
                    .chat(model)
                    .into(),
            }
        }
        other if crate::providers::is_acp_provider(other) => {
            return Err(ProviderClientError::Client(format!(
                "Provider '{other}' uses ACP and does not support Rig completion operations."
            )))
        }
        other => match crate::providers::custom_provider(other) {
            Some(provider) => {
                custom_completion_model(&provider, api_key, rig::rig_reqwest::shared(), model)
            }
            None => return Err(ProviderClientError::Unsupported(other.to_string())),
        },
    };
    Ok(model)
}

/// Rig records a turn's provider as its dialect name and replays recorded provider items only
/// to that same provider, so each Custom Provider needs its own name. Rig wants a
/// `&'static str`; interning leaks one short string per provider rather than one per request.
fn custom_openai_dialect(provider_id: &str) -> openai::wire::Dialect {
    static NAMES: LazyLock<Mutex<HashMap<String, &'static str>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let name = *NAMES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(provider_id.to_string())
        .or_insert_with(|| Box::leak(provider_id.to_string().into_boxed_str()));
    openai::wire::Dialect::gateway(name, "", "")
        .with_quirks(openai::wire::Quirks::openai().without_stream_usage())
}

pub(crate) fn custom_openai_config(
    provider_id: &str,
    base_url: &str,
    api_key: &str,
) -> openai::OpenAIConfig {
    openai::OpenAIConfig::with_key(&custom_openai_dialect(provider_id), api_key)
        .with_base_url(base_url)
        .with_auth(openai::wire::Auth::OptionalBearer)
        .with_route(openai::Route::Chat)
}

/// Routes custom OpenAI-compatible models that cannot call tools on Chat
/// Completions under Gospel's default request (custom providers do not toggle
/// reasoning off) to the Responses API; other models stay on Chat Completions.
pub(crate) fn custom_openai_route(model: &str) -> openai::Route {
    let id = model.to_ascii_lowercase();
    let needs_responses = rig::catalog::Catalog::builtin()
        .resolve(&format!("openai/{id}"))
        .ok()
        .is_some_and(|resolved| match resolved.spec.compat.chat_tools {
            Some(rig::catalog::ChatTools::Never) => true,
            Some(rig::catalog::ChatTools::ReasoningOff) => {
                let reasoning = &resolved.spec.reasoning;
                reasoning.supported()
                    && (reasoning.default_effort().is_some()
                        || reasoning.can_disable() == Some(false))
            }
            Some(rig::catalog::ChatTools::Any) | Some(_) | None => false,
        });
    if needs_responses {
        openai::Route::Responses
    } else {
        openai::Route::Chat
    }
}

fn custom_completion_model(
    provider: &CustomProvider,
    api_key: &str,
    http: impl rig::http_client::HttpClientExt + 'static,
    model: &str,
) -> CompletionModel {
    custom_openai_config(&provider.id, &provider.base_url, api_key)
        .with_route(custom_openai_route(model))
        .connect(http)
        .completion(model)
        .into()
}

/// Model entries for the model IDs the user typed in. Saving already normalized them.
pub(crate) fn custom_manual_models(custom: &CustomProvider) -> Vec<ModelInfo> {
    custom
        .models
        .iter()
        .map(|id| ModelRegistry::model_info(&custom.id, id))
        .collect()
}

/// Model entries the provider's `/models` endpoint lists.
pub(crate) async fn discover_custom_models(
    custom: &CustomProvider,
    api_key: &str,
    http: impl rig::http_client::HttpClientExt + 'static,
) -> Result<Vec<ModelInfo>, String> {
    let listed = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        custom_openai_config(&custom.id, &custom.base_url, api_key)
            .connect(http)
            .list_models(),
    )
    .await
    .map_err(|_| "Custom provider model listing timed out".to_string())?
    .map_err(|error| format!("Failed to list custom provider models: {error}"))?;
    Ok(
        normalize_model_ids(listed.data.into_iter().map(|model| model.id))
            .into_iter()
            .map(|id| ModelRegistry::model_info(&custom.id, &id))
            .collect(),
    )
}

pub(crate) async fn copilot_config() -> Result<openai::OpenAIConfig, String> {
    let auth = copilot_authenticator(None)
        .auth_context(&rig::rig_reqwest::shared())
        .await
        .map_err(|error| error.to_string())?;
    let mut config = openai::OpenAIConfig::with_key(&copilot::DIALECT, auth.api_key);
    if let Some(base) = auth.api_base {
        config = config.with_base_url(base);
    }
    Ok(config)
}

fn copilot_completion_model(
    config: openai::OpenAIConfig,
    http: impl rig::http_client::HttpClientExt + 'static,
    model: &str,
    supported_endpoints: Option<&[String]>,
) -> CompletionModel {
    let route = copilot_route_for_model(model, supported_endpoints);
    if let Some(route) = route {
        openai::OpenAIConfig::with_key(&copilot::wire::DIALECT, config.api_key.clone())
            .with_base_url(config.base_url.clone())
            .with_route(route)
            .connect(http)
            .completion(model)
            .into()
    } else {
        // ponytail: endpoint-less catalogs fall back to Rig; endpoint metadata removes this ceiling.
        config.connect(http).completion(model).into()
    }
}

pub(crate) fn copilot_route_for_model(
    model: &str,
    supported_endpoints: Option<&[String]>,
) -> Option<openai::Route> {
    supported_endpoints
        .and_then(copilot_route_from_supported_endpoints)
        .or_else(|| copilot_response_fallback(model))
}

fn copilot_route_from_supported_endpoints(endpoints: &[String]) -> Option<openai::Route> {
    if endpoints
        .iter()
        .any(|endpoint| endpoint.starts_with('/') && endpoint.ends_with("/responses"))
    {
        Some(openai::Route::Responses)
    } else if endpoints
        .iter()
        .any(|endpoint| endpoint.starts_with('/') && endpoint.ends_with("/chat/completions"))
    {
        Some(openai::Route::Chat)
    } else {
        None
    }
}

fn copilot_response_fallback(model: &str) -> Option<openai::Route> {
    let id = model.to_ascii_lowercase();
    (id.contains("codex") || id.starts_with("gpt-6.1-")).then_some(openai::Route::Responses)
}

/// The ChatGPT subscription authenticator over Gospel's auth cache. Requests
/// use only the cached session; interactive browser sign-in is started explicitly.
pub(crate) fn chatgpt_authenticator() -> chatgpt::auth::Authenticator {
    chatgpt::auth::Authenticator::new(
        chatgpt::auth::AuthSource::OAuth,
        crate::provider_token_store::ProviderTokenStore,
        rig::providers::auth::DeviceCodeHandler::default(),
        false,
    )
}

/// The GitHub Copilot authenticator over Gospel's token directory. See
/// [`chatgpt_authenticator`] for how the device code handler is used.
pub(crate) fn copilot_authenticator(
    device_code_handler: Option<rig::providers::auth::DeviceCodeHandler>,
) -> copilot::auth::Authenticator {
    let allow_device_flow = device_code_handler.is_some();
    copilot::auth::Authenticator::new(
        copilot::auth::AuthSource::OAuth,
        crate::provider_token_store::ProviderTokenStore,
        device_code_handler.unwrap_or_default(),
        allow_device_flow,
    )
}

/// Inserts fixed headers into every request, replacing any value the
/// provider wire already set.
#[derive(Clone, Debug)]
pub(crate) struct StaticHeaders(HeaderMap);

impl StaticHeaders {
    pub(crate) fn apply(&self, headers: &mut HeaderMap) {
        for (name, value) in &self.0 {
            headers.insert(name.clone(), value.clone());
        }
    }
}

impl HttpMiddleware for StaticHeaders {
    fn before_request_headers<'a>(
        &'a self,
        _exchange: Exchange<'a>,
        headers: &'a mut HeaderMap,
    ) -> WasmBoxedFuture<'a, rig::http_client::Result<()>> {
        self.apply(headers);
        Box::pin(async { Ok(()) })
    }
}

fn http_with_headers(headers: HeaderMap) -> DynHttpClient {
    rig::rig_reqwest::shared().with_middleware(StaticHeaders(headers))
}

const GROK_SUBSCRIPTION_BASE_URL: &str = "https://cli-chat-proxy.grok.com";
const GROK_CLI_TOKEN_AUTH: &str = "xai-grok-cli";
const GROK_CLI_CLIENT_IDENTIFIER: &str = "grok-shell";
const GROK_CLI_CLIENT_VERSION: &str = "0.2.93";

fn grok_subscription_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-xai-token-auth",
        HeaderValue::from_static(GROK_CLI_TOKEN_AUTH),
    );
    headers.insert(
        "x-grok-client-identifier",
        HeaderValue::from_static(GROK_CLI_CLIENT_IDENTIFIER),
    );
    headers.insert(
        "x-grok-client-version",
        HeaderValue::from_static(GROK_CLI_CLIENT_VERSION),
    );
    // Rig selects Accept per request; unary prompts must not be forced to SSE.
    headers
}

pub(crate) async fn grok_access_token(api_key: &str) -> Result<String, String> {
    if !api_key.trim().is_empty() {
        return Ok(api_key.to_string());
    }
    let auth_path = crate::keychain::grok_auth_file_path();
    match crate::grok_oauth::ensure_fresh_access_token(&auth_path).await {
        Ok(token) => Ok(token),
        Err(e) if refresh_requires_reauth(&e) => Err(format!(
            "Grok OAuth session expired or invalid; sign in again ({e})"
        )),
        Err(e) => {
            tracing::warn!("Grok token refresh failed ({e}); using stored access token");
            crate::grok_oauth::access_token(&auth_path).map_err(|stored_err| {
                format!("Grok OAuth session expired or invalid; sign in again ({e}; {stored_err})")
            })
        }
    }
}

fn refresh_requires_reauth(error: &str) -> bool {
    crate::credential_failure::refresh_error_requires_reauth(error)
}

fn grok_subscription_config(access_token: &str) -> openai::OpenAIConfig {
    openai::OpenAIConfig::with_key(&xai::DIALECT, access_token)
        .with_base_url(GROK_SUBSCRIPTION_BASE_URL)
}

pub(crate) fn grok_subscription_client(access_token: &str) -> openai::OpenAI {
    grok_subscription_config(access_token).connect(http_with_headers(grok_subscription_headers()))
}

/// OpenCode Go serves one upstream endpoint per model family
/// (<https://opencode.ai/docs/go/>): MiniMax and Qwen models speak Anthropic
/// Messages, Grok/GPT Luna/Muse Spark speak OpenAI Responses, and every other
/// model speaks OpenAI Chat Completions. Unknown models default to chat
/// completions, which is where OpenCode adds new open-model families; update
/// the mapping if OpenCode adds a future Anthropic-Messages family.
pub(crate) const OPENCODE_GO_OPENAI_BASE_URL: &str = "https://opencode.ai/zen/go/v1";
pub(crate) const OPENCODE_GO_ANTHROPIC_BASE_URL: &str = "https://opencode.ai/zen/go";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpencodeGoProtocol {
    OpenAiResponses,
    OpenAiChatCompletions,
    AnthropicMessages,
}

pub(crate) fn opencode_go_protocol(model: &str) -> OpencodeGoProtocol {
    let id = model.to_lowercase();
    if id.starts_with("minimax-") || id.starts_with("qwen") {
        OpencodeGoProtocol::AnthropicMessages
    } else if id.starts_with("grok-") || id.starts_with("gpt-") || id.starts_with("muse-") {
        OpencodeGoProtocol::OpenAiResponses
    } else {
        OpencodeGoProtocol::OpenAiChatCompletions
    }
}

pub(crate) fn opencode_go_headers(session: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_static(concat!("gospel/", env!("CARGO_PKG_VERSION"))),
    );
    let session = session
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Ok(value) = HeaderValue::from_str(&session) {
        headers.insert("x-opencode-session", value);
    }
    headers
}

pub(crate) fn opencode_go_http(session: Option<&str>) -> DynHttpClient {
    http_with_headers(opencode_go_headers(session))
}

pub(crate) fn opencode_go_openai_config(api_key: &str) -> openai::OpenAIConfig {
    openai::OpenAIConfig::new(api_key).with_base_url(OPENCODE_GO_OPENAI_BASE_URL)
}

fn opencode_go_anthropic_config(api_key: &str) -> anthropic::AnthropicConfig {
    anthropic::AnthropicConfig::new(api_key).with_base_url(OPENCODE_GO_ANTHROPIC_BASE_URL)
}

#[cfg(test)]
mod tests {
    // The config-home lock is held across awaits on purpose to serialize
    // tests that mutate the process-global config-home env var.
    #![allow(clippy::await_holding_lock)]
    use super::*;

    struct TestTool;

    impl rig::tool::Tool for TestTool {
        const NAME: &'static str = "lookup";
        type Args = serde_json::Value;
        type Output = serde_json::Value;
        type Error = rig::tool::ToolExecutionError;

        fn description(&self) -> String {
            "Look up a value".into()
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({"type":"object","properties":{}})
        }
        async fn call(
            &self,
            _: &mut rig::tool::ToolContext,
            _: Self::Args,
        ) -> Result<Self::Output, Self::Error> {
            Ok(serde_json::json!({"found": true}))
        }
    }

    const TOOL_TURN: &str = concat!(
        "data: {\"object\":\"chat.completion.chunk\",\"id\":\"one\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{}\"}}]}}]}\n\n",
        "data: {\"object\":\"chat.completion.chunk\",\"id\":\"one\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    const FINAL_TURN: &str = concat!(
        "data: {\"object\":\"chat.completion.chunk\",\"id\":\"two\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done\"}}]}\n\n",
        "data: {\"object\":\"chat.completion.chunk\",\"id\":\"two\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );

    fn sse_replies(bodies: &[&str]) -> rig::test_utils::SequencedHttpClient {
        rig::test_utils::SequencedHttpClient::new(bodies.iter().map(|body| {
            rig::test_utils::MockHttpResponse::success_typed(
                body.as_bytes().to_vec(),
                "text/event-stream",
            )
        }))
    }

    fn custom_chat_model(
        http: &rig::test_utils::SequencedHttpClient,
        provider_id: &str,
    ) -> CompletionModel {
        custom_openai_config(provider_id, "https://example.test/v1", "key")
            .connect(http.clone())
            .chat("m")
            .into()
    }

    fn lookup_run(
        model: CompletionModel,
        prompt: &str,
        history: Vec<rig::completion::Message>,
    ) -> crate::agent_runtime::RunRequest {
        crate::agent_runtime::RunRequest {
            session_id: Some("session".into()),
            model,
            prompt: prompt.into(),
            preamble: None,
            tools: vec![rig::tool::RegisteredTool::from_tool(TestTool)],
            history,
            guards: crate::harness_profile::guards_for_role(
                crate::harness_profile::AgentRole::Main,
            ),
            additional_params: None,
            reasoning: None,
            subagents: None,
        }
    }

    fn request_messages(request: &rig::test_utils::CapturedHttpRequest) -> Vec<serde_json::Value> {
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        body["messages"].as_array().unwrap().clone()
    }

    fn assistant_origin_provider(history: &[rig::completion::Message]) -> String {
        history
            .iter()
            .find_map(|message| match message {
                rig::completion::Message::Assistant(turn) => turn.origin.clone(),
                _ => None,
            })
            .expect("an assistant turn records which provider produced it")
            .provider
    }

    #[tokio::test]
    async fn custom_gateway_streams_tool_calls_and_replays_results() {
        let http = sse_replies(&[TOOL_TURN, FINAL_TURN]);
        let request = lookup_run(
            custom_chat_model(&http, "custom_test"),
            "Look it up",
            vec![],
        );
        let result = crate::agent_runtime::run(request, |_| {}).await.unwrap();
        assert_eq!(result.full_response, "Done");
        let requests = http.requests();
        assert_eq!(requests.len(), 2);
        let first: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(first["tools"][0]["function"]["name"], "lookup");
        assert!(request_messages(&requests[1])
            .iter()
            .any(|message| message["role"] == "tool" && message["tool_call_id"] == "call_1"));
    }

    #[tokio::test]
    async fn custom_provider_tool_calls_replay_from_persisted_model_history() {
        let first_http = sse_replies(&[TOOL_TURN, FINAL_TURN]);
        let first = crate::agent_runtime::run(
            lookup_run(
                custom_chat_model(&first_http, "custom_test"),
                "Look it up",
                vec![],
            ),
            |_| {},
        )
        .await
        .unwrap();

        // Sessions store Model History as JSON between turns.
        let stored = serde_json::to_string(&first.history.unwrap()).unwrap();
        let restored = crate::conversation::parse_model_history(&stored).unwrap();

        let second_http = sse_replies(&[FINAL_TURN]);
        crate::agent_runtime::run(
            lookup_run(
                custom_chat_model(&second_http, "custom_test"),
                "And again",
                restored,
            ),
            |_| {},
        )
        .await
        .unwrap();

        let messages = request_messages(&second_http.requests()[0]);
        let call = messages
            .iter()
            .position(|message| {
                message["role"] == "assistant"
                    && message["tool_calls"][0]["id"] == "call_1"
                    && message["tool_calls"][0]["function"]["name"] == "lookup"
            })
            .expect("the stored tool call is replayed");
        let result = messages
            .iter()
            .position(|message| message["role"] == "tool" && message["tool_call_id"] == "call_1")
            .expect("the stored tool result is replayed");
        let prompt = messages.len() - 1;
        assert!(call < result && result < prompt);
        assert_eq!(messages[prompt]["role"], "user");
        assert!(messages[prompt].to_string().contains("And again"));
    }

    #[tokio::test]
    async fn custom_providers_sharing_a_model_id_record_distinct_origins() {
        let mut origins = Vec::new();
        for provider_id in ["custom_alpha", "custom_beta"] {
            let http = sse_replies(&[FINAL_TURN]);
            let result = crate::agent_runtime::run(
                lookup_run(custom_chat_model(&http, provider_id), "hi", vec![]),
                |_| {},
            )
            .await
            .unwrap();
            origins.push(assistant_origin_provider(&result.history.unwrap()));
        }
        assert_eq!(origins, ["custom_alpha", "custom_beta"]);
    }

    #[tokio::test]
    async fn custom_openai_models_discovery_and_streaming_use_the_configured_endpoint() {
        use rig::test_utils::{MockHttpResponse, RecordingHttpClient, SequencedHttpClient};
        let mut provider = crate::providers::CustomProvider {
            id: "custom_test".into(),
            name: "Local".into(),
            base_url: "https://example.test/v1".into(),
            models: Vec::new(),
        };
        let discovery = RecordingHttpClient::new(
            br#"{"data":[{"id":" llama-3 "},{"id":"other/model"},{"id":"llama-3"}]}"#.to_vec(),
        );
        let models = discover_custom_models(&provider, "token", discovery.clone())
            .await
            .unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.model.as_str())
                .collect::<Vec<_>>(),
            ["llama-3", "other/model"]
        );
        assert!(models.iter().all(|model| model.provider == provider.id));
        assert_eq!(
            discovery.requests()[0].uri,
            "https://example.test/v1/models"
        );
        assert_eq!(
            discovery.requests()[0].headers["authorization"],
            "Bearer token"
        );
        provider.models = vec!["manual-model".into()];
        let models = custom_manual_models(&provider);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].model, "manual-model");
        assert_eq!(models[0].provider, provider.id);

        for key in ["", "token"] {
            let sse = concat!(
                "data: {\"object\":\"chat.completion.chunk\",\"id\":\"reply\",\"model\":\"manual-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                "data: {\"object\":\"chat.completion.chunk\",\"id\":\"reply\",\"model\":\"manual-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            );
            let http = SequencedHttpClient::new([MockHttpResponse::success_typed(
                sse.as_bytes().to_vec(),
                "text/event-stream",
            )]);
            let model = custom_openai_config(&provider.id, &provider.base_url, key)
                .connect(http.clone())
                .chat("manual-model")
                .into();
            let request = crate::agent_runtime::RunRequest {
                session_id: None,
                model,
                prompt: "Say hello".into(),
                preamble: None,
                tools: Vec::new(),
                history: Vec::new(),
                guards: crate::harness_profile::guards_for_role(
                    crate::harness_profile::AgentRole::Main,
                ),
                additional_params: None,
                reasoning: None,
                subagents: None,
            };
            let response = crate::agent_runtime::run(request, |_| {}).await.unwrap();
            assert_eq!(response.full_response, "Hello");
            let requests = http.requests();
            assert_eq!(requests[0].uri, "https://example.test/v1/chat/completions");
            assert_eq!(
                requests[0]
                    .headers
                    .get("authorization")
                    .map(|value| value.to_str().unwrap()),
                if key.is_empty() {
                    None
                } else {
                    Some("Bearer token")
                }
            );
            let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
            assert_eq!(body["model"], "manual-model");
            assert_eq!(body["stream"], true);
            assert!(body.get("stream_options").is_none());
        }
    }

    const RESPONSES_TOOL_TURN: &str = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"lookup\",\"arguments\":\"\"}}\n\n",
        "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{}\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"lookup\",\"arguments\":\"{}\",\"status\":\"completed\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n",
    );
    const RESPONSES_FINAL_TURN: &str = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[]}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"item_id\":\"msg_1\",\"content_index\":0,\"delta\":\"Done\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"Done\",\"annotations\":[]}]}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"status\":\"completed\",\"output\":[]}}\n\n",
    );

    #[test]
    fn custom_openai_route_uses_responses_for_openai_models_requiring_it_for_tools() {
        for model in [
            "gpt-6.1-terra",
            "GPT-6.1-Terra",
            "gpt-6.1-terra-2026-10-26",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-6.2-astra",
            "gpt-6.2-sol",
        ] {
            assert_eq!(
                custom_openai_route(model),
                openai::Route::Responses,
                "{model}"
            );
        }

        for model in ["gpt-4o", "gpt-5.2", "llama-3", "openai/gpt-6.1-terra", ""] {
            assert_eq!(custom_openai_route(model), openai::Route::Chat, "{model}");
        }
    }

    #[tokio::test]
    async fn custom_provider_routes_gpt_6_1_terra_with_tools_via_responses_api() {
        let provider = crate::providers::CustomProvider {
            id: "custom_test".into(),
            name: "Gateway".into(),
            base_url: "https://example.test/v1".into(),
            models: vec!["gpt-6.1-terra".into()],
        };

        {
            let _lock = crate::keychain::lock_config_home();
            let _registry =
                crate::providers::RegisteredCustomProviders::new(vec![provider.clone()]);
            let built = completion_model("custom_test", "gpt-6.1-terra", "token", Some("session"))
                .await
                .unwrap();
            assert_eq!(built.name(), "custom_test");
            assert_eq!(built.id(), Some("gpt-6.1-terra"));
        }

        let first_http = sse_replies(&[RESPONSES_TOOL_TURN, RESPONSES_FINAL_TURN]);
        let model: CompletionModel =
            custom_completion_model(&provider, "token", first_http.clone(), "gpt-6.1-terra");
        let first = crate::agent_runtime::run(lookup_run(model, "Look it up", vec![]), |_| {})
            .await
            .unwrap();
        assert_eq!(first.full_response, "Done");

        let requests = first_http.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].uri, "https://example.test/v1/responses");
        let first_body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(first_body["model"], "gpt-6.1-terra");
        assert_eq!(first_body["tools"][0]["type"], "function");
        assert_eq!(first_body["tools"][0]["name"], "lookup");
        let second_body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
        assert!(second_body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1"));

        let stored = serde_json::to_string(&first.history.unwrap()).unwrap();
        let restored = crate::conversation::parse_model_history(&stored).unwrap();

        let second_http = sse_replies(&[RESPONSES_FINAL_TURN]);
        let model: CompletionModel =
            custom_completion_model(&provider, "token", second_http.clone(), "gpt-6.1-terra");
        crate::agent_runtime::run(lookup_run(model, "And again", restored), |_| {})
            .await
            .unwrap();

        let replay_requests = second_http.requests();
        assert_eq!(replay_requests[0].uri, "https://example.test/v1/responses");
        let replay_body: serde_json::Value =
            serde_json::from_slice(&replay_requests[0].body).unwrap();
        let input = replay_body["input"].as_array().unwrap();
        let call = input
            .iter()
            .position(|item| {
                item["type"] == "function_call"
                    && item["call_id"] == "call_1"
                    && item["name"] == "lookup"
            })
            .expect("the stored Responses tool call is replayed");
        let output = input
            .iter()
            .position(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1")
            .expect("the stored Responses tool output is replayed");
        let prompt = input.len() - 1;
        assert!(call < output && output < prompt);
        assert_eq!(input[prompt]["role"], "user");
        assert!(input[prompt].to_string().contains("And again"));
    }

    fn header_value(headers: &HeaderMap, name: impl reqwest::header::AsHeaderName) -> String {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    fn applied(headers: HeaderMap) -> HeaderMap {
        let mut request_headers = HeaderMap::new();
        request_headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        StaticHeaders(headers).apply(&mut request_headers);
        request_headers
    }

    fn assert_subscription_config(config: &openai::OpenAIConfig, access_token: &str) {
        assert_eq!(config.base_url, "https://cli-chat-proxy.grok.com");
        assert!(!config.base_url.contains("api.x.ai"));
        assert_eq!(config.dialect.name, xai::DIALECT.name);
        assert_eq!(config.api_key.expose(), access_token);
    }

    #[tokio::test]
    async fn copilot_uses_advertised_responses_endpoint_and_keeps_copilot_headers() {
        use rig::test_utils::RecordingHttpClient;
        use std::future::IntoFuture;

        let model_id = "future-responses-only-model";
        let endpoints = vec!["/responses".to_string()];
        let http = RecordingHttpClient::new(
            serde_json::to_vec(&serde_json::json!({
                "id": "response-1",
                "object": "response",
                "created_at": 0,
                "status": "completed",
                "model": model_id,
                "output": [{
                    "id": "message-1",
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "Hello from Copilot",
                        "annotations": []
                    }]
                }],
                "tools": []
            }))
            .unwrap(),
        );
        let model = copilot_completion_model(
            openai::OpenAIConfig::with_key(&copilot::DIALECT, "copilot-session-token")
                .with_base_url("https://api.business.githubcopilot.com"),
            DynHttpClient::new(http.clone()),
            model_id,
            Some(&endpoints),
        );
        let agent = rig::AgentBuilder::new(model).default_max_turns(1).build();

        let response = agent
            .prompt("Say hello")
            .max_turns(1)
            .into_future()
            .await
            .unwrap();

        assert_eq!(response.output(), "Hello from Copilot");
        let requests = http.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(
            request.uri,
            "https://api.business.githubcopilot.com/responses"
        );
        assert_eq!(
            header_value(&request.headers, "copilot-integration-id"),
            "vscode-chat"
        );
        assert_eq!(
            header_value(&request.headers, "authorization"),
            "Bearer copilot-session-token"
        );
    }

    #[test]
    fn copilot_route_uses_advertised_endpoint_paths() {
        assert_eq!(
            copilot_route_from_supported_endpoints(&["/responses".to_string()]),
            Some(openai::Route::Responses)
        );
        assert_eq!(
            copilot_route_from_supported_endpoints(&["/chat/completions".to_string()]),
            Some(openai::Route::Chat)
        );
        assert_eq!(
            copilot_route_from_supported_endpoints(&["/v1/messages".to_string()]),
            None
        );
        assert_eq!(
            copilot_response_fallback("gpt-6.1-sol"),
            Some(openai::Route::Responses)
        );
        assert_eq!(
            copilot_route_for_model("future-model", Some(&["/responses".to_string()])),
            Some(openai::Route::Responses)
        );
        assert_eq!(
            copilot_route_for_model("gpt-6.1-sol", None),
            Some(openai::Route::Responses)
        );
        assert_eq!(copilot_route_for_model("future-model", None), None);
    }

    #[test]
    fn grok_subscription_headers_identify_cli() {
        let headers = applied(grok_subscription_headers());
        assert_eq!(header_value(&headers, "x-xai-token-auth"), "xai-grok-cli");
        assert_eq!(
            header_value(&headers, "x-grok-client-identifier"),
            "grok-shell"
        );
        assert_eq!(header_value(&headers, "x-grok-client-version"), "0.2.93");
    }

    #[test]
    fn grok_subscription_headers_preserve_json_accept_for_one_shot_requests() {
        let headers = applied(grok_subscription_headers());
        assert_eq!(header_value(&headers, "accept"), "application/json");
    }

    #[test]
    fn grok_subscription_headers_preserve_sse_accept_for_streaming_requests() {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            HeaderValue::from_static("text/event-stream"),
        );
        StaticHeaders(grok_subscription_headers()).apply(&mut headers);
        assert_eq!(header_value(&headers, "accept"), "text/event-stream");
    }

    #[tokio::test]
    async fn grok_subscription_one_shot_prompt_does_not_request_sse() {
        use rig::test_utils::RecordingHttpClient;
        use std::future::IntoFuture;

        let http = RecordingHttpClient::new(
            serde_json::to_vec(&serde_json::json!({
                "id": "title-response",
                "object": "response",
                "created_at": 0,
                "status": "completed",
                "model": "grok-4",
                "output": [{
                    "id": "title-message",
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{
                        "type": "output_text",
                        "text": "Review billing invoices",
                        "annotations": []
                    }]
                }],
                "tools": []
            }))
            .unwrap(),
        );
        let transport = DynHttpClient::new(http.clone())
            .with_middleware(StaticHeaders(grok_subscription_headers()));
        let client = grok_subscription_config("grok-oauth-access-token").connect(transport);
        let agent = rig::AgentBuilder::new(client.completion("grok-4"))
            .default_max_turns(1)
            .build();

        let response = agent
            .prompt("Review the billing invoices")
            .max_turns(1)
            .into_future()
            .await
            .unwrap();

        assert_eq!(response.output(), "Review billing invoices");
        let requests = http.requests();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.uri, "https://cli-chat-proxy.grok.com/v1/responses");
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        assert_ne!(body.get("stream"), Some(&serde_json::json!(true)));
        assert_ne!(
            header_value(&request.headers, "accept"),
            "text/event-stream"
        );
    }

    #[test]
    fn grok_subscription_client_targets_cli_proxy() {
        let client = grok_subscription_client("grok-oauth-access-token");
        assert_subscription_config(client.config(), "grok-oauth-access-token");
    }

    #[tokio::test]
    async fn grok_dispatch_with_invalid_stored_refresh_requires_reauth() {
        let _lock = crate::keychain::lock_config_home();
        let dir = tempfile::tempdir().unwrap();
        let _home = crate::keychain::isolate_config_home(dir.path());
        let grok_dir = dir.path().join("gospel").join("grok");
        std::fs::create_dir_all(&grok_dir).unwrap();
        std::fs::write(
            grok_dir.join("auth.json"),
            r#"{"access_token":"stored-grok-oauth-token","refresh_token":"stored-refresh"}"#,
        )
        .unwrap();

        let err = completion_model("grok", "grok-4", "", None)
            .await
            .unwrap_err()
            .to_string();
        let lower = err.to_lowercase();
        assert!(
            lower.contains("sign in again"),
            "invalid refresh must direct the user to re-auth, got: {err}"
        );
        assert!(
            crate::credential_failure::classify_credential_failure(&err)
                == Some(crate::credential_failure::CredentialFailureKind::ReauthRequired)
        );
    }

    #[test]
    fn opencode_go_protocol_maps_documented_model_families() {
        use OpencodeGoProtocol::*;

        for model in [
            "minimax-m3",
            "minimax-m2.7",
            "qwen3.8-max",
            "qwen3.8-flash",
            "qwen3.7-plus",
        ] {
            assert_eq!(opencode_go_protocol(model), AnthropicMessages, "{model}");
        }
        for model in [
            "grok-4.7",
            "grok-4.6",
            "gpt-6-luna",
            "gpt-5.6-luna",
            "muse-spark-1.3-contributor",
        ] {
            assert_eq!(opencode_go_protocol(model), OpenAiResponses, "{model}");
        }
        for model in [
            "glm-5.3",
            "kimi-k3",
            "longcat-2.0",
            "deepseek-v4-flash",
            "mimo-v2.6-pro",
            "hy4-preview",
            "hy3",
            "space-bunny-free",
            "some-future-model",
        ] {
            assert_eq!(
                opencode_go_protocol(model),
                OpenAiChatCompletions,
                "{model}"
            );
        }
    }

    #[test]
    fn opencode_go_headers_identify_client_and_session() {
        let headers = applied(opencode_go_headers(Some("conversation-123")));
        assert_eq!(
            header_value(&headers, "x-opencode-session"),
            "conversation-123"
        );
        let user_agent = header_value(&headers, reqwest::header::USER_AGENT);
        assert!(
            user_agent.starts_with("gospel/"),
            "user agent: {user_agent}"
        );

        let generated = opencode_go_headers(None);
        assert!(generated.get("x-opencode-session").is_some());
    }

    #[test]
    fn opencode_go_configs_target_documented_endpoints() {
        let openai_config = opencode_go_openai_config("sk-test");
        assert_eq!(openai_config.base_url, "https://opencode.ai/zen/go/v1");
        assert_eq!(openai_config.api_key.expose(), "sk-test");

        let anthropic_config = opencode_go_anthropic_config("sk-test");
        assert_eq!(anthropic_config.base_url, "https://opencode.ai/zen/go");
    }

    #[tokio::test]
    async fn opencode_go_dispatch_builds_a_model_for_every_protocol() {
        for model in ["grok-4.7", "glm-5.3", "minimax-m3"] {
            let built = completion_model("opencode_go", model, "sk-test", Some("conversation-123"))
                .await
                .unwrap();
            assert_eq!(built.id(), Some(model));
            assert_eq!(
                built.name() == "anthropic",
                opencode_go_protocol(model) == OpencodeGoProtocol::AnthropicMessages,
                "{model} built on {}",
                built.name()
            );
        }
    }

    #[test]
    fn stored_oauth_provider_credential_constructs_subscription_client() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        std::fs::write(
            &path,
            r#"{"access_token":"stored-grok-oauth-token","refresh_token":"stored-refresh"}"#,
        )
        .unwrap();

        let token = crate::grok_oauth::access_token(&path).unwrap();
        let client = grok_subscription_client(&token);

        assert_eq!(token, "stored-grok-oauth-token");
        assert_subscription_config(client.config(), "stored-grok-oauth-token");
    }

    #[test]
    fn xai_api_key_client_uses_developer_api_not_subscription_proxy() {
        let client = xai::new("xai-payg-api-key");
        let config = client.config();
        assert_eq!(config.base_url, "https://api.x.ai");
        assert!(!config.base_url.contains("cli-chat-proxy"));
        assert_eq!(config.api_key.expose(), "xai-payg-api-key");
    }

    #[tokio::test]
    async fn unknown_provider_is_unsupported() {
        let err = completion_model("not-a-provider", "m", "k", None)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            ProviderClientError::Unsupported("not-a-provider".to_string())
        );
    }

    #[test]
    fn invalid_refresh_error_requires_reauth() {
        assert!(refresh_requires_reauth(
            "Grok token refresh failed (HTTP 400): invalid_grant"
        ));
        assert!(refresh_requires_reauth(
            "Grok OAuth Provider Credential not found"
        ));
        assert!(!refresh_requires_reauth("connection refused"));
        assert!(!refresh_requires_reauth("HTTP 503 service unavailable"));
    }
}
