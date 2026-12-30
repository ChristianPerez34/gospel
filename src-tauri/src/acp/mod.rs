//! Agent Client Protocol integration built on the official
//! `agent-client-protocol` SDK.
//!
//! - `client`: typed connection glue over the SDK transport
//! - `dialect`: ACP payload dialect (config options, extensions)
//! - `droid`: Factory Droid binary discovery, auth, model catalog
//! - `devin`: Devin binary discovery, auth, model catalog
//! - `gemini`: Gemini CLI binary discovery, auth, model catalog
//! - `turn`: prompt execution, streaming, cancellation, fork
//! - `workspace`: containment, filesystem policy, approval classification

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::{Error, ErrorCode, UntypedMessage};
use serde_json::{json, Value};

pub mod client;
pub mod devin;
pub mod dialect;
pub mod droid;
pub mod gemini;
pub mod turn;
pub mod workspace;

use client::{agent_config, connect, initialize_request, with_timeout, NoOpAcpHandler};
use dialect::DialectSessionSetup;

const AUTH_UNKNOWN: u8 = 0;
const AUTH_UNAUTHENTICATED: u8 = 1;
const AUTH_AUTHENTICATED: u8 = 2;

/// In-process authentication status cache shared by ACP backends.
pub(crate) struct AuthCache(AtomicU8);

impl AuthCache {
    pub(crate) const fn new() -> Self {
        Self(AtomicU8::new(AUTH_UNKNOWN))
    }

    pub(crate) fn set(&self, authenticated: Option<bool>) {
        let val = match authenticated {
            None => AUTH_UNKNOWN,
            Some(false) => AUTH_UNAUTHENTICATED,
            Some(true) => AUTH_AUTHENTICATED,
        };
        self.0.store(val, Ordering::SeqCst);
    }

    pub(crate) fn get(&self) -> Option<bool> {
        match self.0.load(Ordering::SeqCst) {
            AUTH_AUTHENTICATED => Some(true),
            AUTH_UNAUTHENTICATED => Some(false),
            _ => None,
        }
    }
}

/// Resolves an ACP CLI binary from an override env var, `PATH`, `~/.local/bin`,
/// and backend-specific fallback paths.
pub(crate) fn resolve_cli_binary(
    override_env: &str,
    unix_name: &str,
    windows_name: &str,
    extra_fallbacks: &[PathBuf],
) -> Option<PathBuf> {
    if let Ok(custom) = std::env::var(override_env) {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }

    let binary_name = if cfg!(target_os = "windows") {
        windows_name
    } else {
        unix_name
    };

    if let Some(path_var) = crate::shell_environment::path() {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(binary_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut fallbacks = Vec::with_capacity(extra_fallbacks.len() + 1);
    if let Some(home) = dirs::home_dir() {
        fallbacks.push(home.join(".local").join("bin").join(binary_name));
    }
    fallbacks.extend(extra_fallbacks.iter().cloned());
    fallbacks.into_iter().find(|path| path.is_file())
}

pub(crate) fn untyped_request(method: &str, params: &Value) -> Result<UntypedMessage, Error> {
    UntypedMessage::new(method, params)
        .map_err(|e| Error::new(ErrorCode::INTERNAL_ERROR, e.to_string()))
}

/// Opens a throwaway ACP session to read its `DialectSessionSetup` (models and
/// config options), then cleans it up via `cleanup_method` (`session/close` or
/// `session/delete`).
pub(crate) async fn probe_session_setup(
    binary: &Path,
    args: &[String],
    envs: &[(String, String)],
    cwd: String,
    timeout: Duration,
    cleanup_method: &'static str,
) -> Result<DialectSessionSetup, Error> {
    connect(
        agent_config(binary, args, envs),
        Arc::new(NoOpAcpHandler),
        None,
        move |connection| {
            let cwd = cwd.clone();
            async move {
                with_timeout(
                    "initialize",
                    timeout,
                    connection
                        .send_request(initialize_request(false, false))
                        .block_task(),
                )
                .await?;
                let params = json!({ "cwd": cwd, "mcpServers": Vec::<Value>::new() });
                let value = with_timeout(
                    "session/new",
                    timeout,
                    connection
                        .send_request(untyped_request("session/new", &params)?)
                        .block_task(),
                )
                .await?;
                let setup = DialectSessionSetup::parse(&value);
                if let Some(session_id) = setup.session_id.clone() {
                    let cleanup_params = json!({ "sessionId": session_id });
                    if let Ok(msg) = untyped_request(cleanup_method, &cleanup_params) {
                        let _ = with_timeout(
                            cleanup_method,
                            Duration::from_secs(3),
                            connection.send_request(msg).block_task(),
                        )
                        .await;
                    }
                }
                Ok(setup)
            }
        },
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpBackend {
    FactoryDroid,
    Devin,
    GeminiCli,
}

impl AcpBackend {
    pub fn for_provider(provider: &str) -> Option<Self> {
        match provider {
            droid::FACTORY_DROID_PROVIDER_ID => Some(Self::FactoryDroid),
            devin::DEVIN_PROVIDER_ID => Some(Self::Devin),
            gemini::GEMINI_CLI_PROVIDER_ID => Some(Self::GeminiCli),
            _ => None,
        }
    }

    pub fn provider_id(self) -> &'static str {
        match self {
            Self::FactoryDroid => droid::FACTORY_DROID_PROVIDER_ID,
            Self::Devin => devin::DEVIN_PROVIDER_ID,
            Self::GeminiCli => gemini::GEMINI_CLI_PROVIDER_ID,
        }
    }

    pub fn display_name(self) -> &'static str {
        crate::providers::provider_display_name(self.provider_id())
    }

    pub fn resolve_binary(self) -> Option<PathBuf> {
        match self {
            Self::FactoryDroid => droid::resolve_droid_binary(),
            Self::Devin => devin::resolve_devin_binary(),
            Self::GeminiCli => gemini::resolve_gemini_binary(),
        }
    }

    pub fn missing_binary_error(self) -> &'static str {
        match self {
            Self::FactoryDroid => {
                "Factory Droid CLI not found. Install droid or set GOSPEL_DROID_PATH."
            }
            Self::Devin => "Devin CLI not found. Install devin or set GOSPEL_DEVIN_PATH.",
            Self::GeminiCli => {
                "Gemini CLI not found. Install with `npm install -g @google/gemini-cli` or set GOSPEL_GEMINI_PATH."
            }
        }
    }

    pub fn should_skip_real_binary_in_tests(self) -> bool {
        let override_env = match self {
            Self::FactoryDroid => "GOSPEL_DROID_PATH",
            Self::Devin => "GOSPEL_DEVIN_PATH",
            Self::GeminiCli => "GOSPEL_GEMINI_PATH",
        };
        cfg!(test) && std::env::var_os(override_env).is_none()
    }

    pub fn supports_reasoning_effort(self) -> bool {
        matches!(self, Self::FactoryDroid)
    }

    /// Returns the `(config_option_key, desired_value)` that pins this backend
    /// to its least permissive mode matching `source_edit_allowed`. See
    /// ADR-0020 for the backend-specific permission contract.
    pub fn desired_permission_config(
        self,
        source_edit_allowed: bool,
    ) -> (&'static str, &'static str) {
        match self {
            Self::FactoryDroid => ("autonomy_level", "normal"),
            Self::Devin => (
                "mode",
                if source_edit_allowed {
                    "accept-edits"
                } else {
                    "ask"
                },
            ),
            // Gemini has no `session/set_config_option`; `apply_session_config`
            // pins it via `session/set_mode` instead. Kept for docs parity.
            Self::GeminiCli => (
                "mode",
                if source_edit_allowed {
                    "default"
                } else {
                    "plan"
                },
            ),
        }
    }

    pub fn turn_args(self, cwd: &str, model: &str, effort: Option<&str>) -> Vec<String> {
        match self {
            Self::FactoryDroid => {
                let mut args = droid::droid_acp_args(Some(cwd));
                if !model.trim().is_empty() {
                    args.push("-m".to_string());
                    args.push(model.to_string());
                }
                if let Some(level) = effort {
                    args.push("-r".to_string());
                    args.push(level.to_string());
                }
                args
            }
            Self::Devin => devin::acp_args(Some(model)),
            Self::GeminiCli => gemini::acp_args(Some(model)),
        }
    }

    pub fn fork_args(self, cwd: &str) -> Vec<String> {
        match self {
            Self::FactoryDroid => droid::droid_acp_args(Some(cwd)),
            Self::Devin => devin::acp_args(None),
            // `cwd` travels in `session/new` params; the CLI takes no `--cwd`.
            Self::GeminiCli => gemini::acp_args(None),
        }
    }

    pub fn turn_envs(self, explicit_api_key: Option<&str>) -> Vec<(String, String)> {
        match self {
            Self::FactoryDroid => droid::api_key_envs(explicit_api_key),
            Self::Devin => Vec::new(),
            Self::GeminiCli => gemini::api_key_envs(explicit_api_key),
        }
    }

    pub fn set_cached_authenticated(self, authenticated: Option<bool>) {
        match self {
            Self::FactoryDroid => droid::set_cached_authenticated(authenticated),
            Self::Devin => devin::set_cached_authenticated(authenticated),
            Self::GeminiCli => gemini::set_cached_authenticated(authenticated),
        }
    }

    pub fn is_credentialed_sync(self) -> bool {
        match self {
            Self::FactoryDroid => droid::is_credentialed_sync(),
            Self::Devin => devin::is_credentialed_sync(),
            Self::GeminiCli => gemini::is_credentialed_sync(),
        }
    }

    pub async fn probe_auth_status(self) -> bool {
        // Model availability probes run as soon as the window opens.
        crate::shell_environment::ready().await;
        match self {
            Self::FactoryDroid => droid::probe_auth_status().await,
            Self::Devin => devin::probe_auth_status().await,
            Self::GeminiCli => gemini::probe_auth_status().await,
        }
    }

    pub async fn logout(self) -> Result<(), String> {
        match self {
            Self::FactoryDroid => droid::logout().await,
            Self::Devin => devin::logout().await,
            Self::GeminiCli => gemini::logout().await,
        }
    }
}

pub fn is_credentialed_sync(provider: &str) -> bool {
    AcpBackend::for_provider(provider).is_some_and(AcpBackend::is_credentialed_sync)
}

pub async fn probe_auth_status(provider: &str) -> bool {
    match AcpBackend::for_provider(provider) {
        Some(backend) => backend.probe_auth_status().await,
        None => false,
    }
}

pub async fn logout(provider: &str) -> Result<(), String> {
    match AcpBackend::for_provider(provider) {
        Some(backend) => backend.logout().await,
        None => Err(format!("Provider {provider} is not an ACP backend")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_display_names_project_from_provider_registry() {
        for backend in [
            AcpBackend::FactoryDroid,
            AcpBackend::Devin,
            AcpBackend::GeminiCli,
        ] {
            assert_eq!(
                backend.display_name(),
                crate::providers::provider_display_name(backend.provider_id())
            );
        }
    }

    #[test]
    fn backend_permission_config_respects_source_edit_allowed() {
        assert_eq!(
            AcpBackend::FactoryDroid.desired_permission_config(true),
            ("autonomy_level", "normal")
        );
        assert_eq!(
            AcpBackend::FactoryDroid.desired_permission_config(false),
            ("autonomy_level", "normal")
        );
        assert_eq!(
            AcpBackend::Devin.desired_permission_config(true),
            ("mode", "accept-edits")
        );
        assert_eq!(
            AcpBackend::Devin.desired_permission_config(false),
            ("mode", "ask")
        );
        assert_eq!(
            AcpBackend::GeminiCli.desired_permission_config(true),
            ("mode", "default")
        );
        assert_eq!(
            AcpBackend::GeminiCli.desired_permission_config(false),
            ("mode", "plan")
        );
    }
}
