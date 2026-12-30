//! Google Antigravity CLI integration over the Agent Client Protocol.
//!
//! Uses the user's installed `agy` binary and its stored Google OAuth
//! credentials; Gospel never reads Antigravity's credential files directly.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::{Error, ErrorCode};
use serde_json::json;

use super::client::{agent_config, connect, initialize_request, with_timeout};
use super::dialect::{extract_auth_challenge_from_text, extract_auth_challenge_from_value};
use super::{resolve_cli_binary, untyped_request, AuthCache, AuthFlowHandler};
use crate::models::ModelInfo;
use crate::oauth::OauthChallenge;

pub const ANTIGRAVITY_PROVIDER_ID: &str = "antigravity";
const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MODEL_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const AUTH_FLOW_TIMEOUT: Duration = Duration::from_secs(300);

/// Offline fallback; the live ACP session config is authoritative whenever
/// the CLI is authenticated and reachable.
pub(crate) const ANTIGRAVITY_CURATED_MODELS: &[&str] = &[
    "gemini-4-neon",
    "gemini-4-carbon",
    "gemini-helium",
    "gemini-4-hydrogen",
    "claude-opus-5-5",
    "claude-sonnet-5-5",
];

static ANTIGRAVITY_AUTH_CACHE: AuthCache = AuthCache::new();

pub fn set_cached_authenticated(authenticated: Option<bool>) {
    ANTIGRAVITY_AUTH_CACHE.set(authenticated);
}

fn cached_authenticated() -> Option<bool> {
    ANTIGRAVITY_AUTH_CACHE.get()
}

pub fn is_credentialed_sync() -> bool {
    resolve_antigravity_binary().is_some() && cached_authenticated() == Some(true)
}

pub fn resolve_antigravity_binary() -> Option<PathBuf> {
    let fallbacks = vec![
        PathBuf::from("/opt/homebrew/bin/agy"),
        PathBuf::from("/usr/local/bin/agy"),
    ];
    resolve_cli_binary("GOSPEL_ANTIGRAVITY_PATH", "agy", "agy.exe", &fallbacks)
}

pub fn acp_args() -> Vec<String> {
    vec!["acp".to_string()]
}

/// Probes the CLI's own auth view. `agy login --status` exits zero when
/// signed in and non-zero when signed out.
pub async fn probe_auth_status() -> bool {
    let Some(binary) = resolve_antigravity_binary() else {
        set_cached_authenticated(Some(false));
        return false;
    };
    if cfg!(test) && std::env::var_os("GOSPEL_ANTIGRAVITY_PATH").is_none() {
        return cached_authenticated() == Some(true);
    }

    let output = tokio::time::timeout(
        AUTH_PROBE_TIMEOUT,
        crate::shell_environment::tokio_command(binary)
            .args(["login", "--status"])
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let authenticated = output
        .map(|output| output.status.success())
        .unwrap_or(false);
    set_cached_authenticated(Some(authenticated));
    authenticated
}

/// Starts Antigravity's `oauth-personal` Google sign-in flow over ACP. The
/// CLI owns the browser callback URL; Gospel surfaces any verification URL
/// the agent emits so the existing OAuth UI can complete sign-in.
pub async fn authenticate_browser<F>(on_challenge: F) -> Result<(), String>
where
    F: Fn(OauthChallenge) + Send + Sync + 'static,
{
    let binary = resolve_antigravity_binary().ok_or_else(|| {
        "Antigravity CLI (`agy`) was not found on PATH. Install Antigravity CLI (https://antigravity.google/download) or set GOSPEL_ANTIGRAVITY_PATH."
            .to_string()
    })?;

    let handler = Arc::new(AuthFlowHandler::new(
        "https://accounts.google.com",
        Arc::new(on_challenge),
    ));
    let stderr_handler = Arc::clone(&handler);
    let stderr_cb: super::client::StderrLineCallback = Arc::new(move |line| {
        if let Some(challenge) = extract_auth_challenge_from_text(line) {
            stderr_handler.maybe_emit(challenge);
        }
    });

    let result = connect(
        agent_config(&binary, &acp_args(), &[]),
        handler.clone(),
        Some(stderr_cb),
        move |connection| {
            let handler = handler.clone();
            async move {
                let init = with_timeout(
                    "initialize",
                    AUTH_PROBE_TIMEOUT,
                    connection
                        .send_request(initialize_request(false, false))
                        .block_task(),
                )
                .await?;
                if !init
                    .auth_methods
                    .iter()
                    .any(|method| method.id().to_string() == "oauth-personal")
                {
                    return Err(Error::new(
                        ErrorCode::INTERNAL_ERROR,
                        "Installed Antigravity CLI does not advertise Google login (oauth-personal).",
                    ));
                }

                let fallback_handler = Arc::clone(&handler);
                let fallback_task = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    fallback_handler.emit_fallback_if_needed();
                });
                let auth_result = with_timeout(
                    "authenticate",
                    AUTH_FLOW_TIMEOUT,
                    connection
                        .send_request(untyped_request(
                            "authenticate",
                            &json!({ "methodId": "oauth-personal" }),
                        )?)
                        .block_task(),
                )
                .await;
                fallback_task.abort();
                let value = auth_result?;
                if let Some(challenge) = extract_auth_challenge_from_value(&value) {
                    handler.maybe_emit(challenge);
                }
                handler.emit_fallback_if_needed();
                Ok(())
            }
        },
    )
    .await;

    match result {
        Ok(()) => {
            set_cached_authenticated(Some(true));
            Ok(())
        }
        Err(err) => {
            set_cached_authenticated(Some(false));
            Err(format!("Antigravity sign-in failed: {err}"))
        }
    }
}

pub async fn logout() -> Result<(), String> {
    set_cached_authenticated(Some(false));
    let Some(binary) = resolve_antigravity_binary() else {
        return Ok(());
    };
    if cfg!(test) && std::env::var_os("GOSPEL_ANTIGRAVITY_PATH").is_none() {
        return Ok(());
    }
    let output = tokio::time::timeout(
        AUTH_PROBE_TIMEOUT,
        crate::shell_environment::tokio_command(binary)
            .arg("logout")
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "agy logout timed out".to_string())
    .and_then(|res| res.map_err(|e| format!("agy logout failed: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Antigravity logout failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn model_info(model: &str) -> ModelInfo {
    ModelInfo {
        model: model.to_string(),
        provider: ANTIGRAVITY_PROVIDER_ID.to_string(),
        variants: Vec::new(),
        copilot_supported_endpoints: None,
    }
}

pub fn curated_model_infos() -> Vec<ModelInfo> {
    ANTIGRAVITY_CURATED_MODELS
        .iter()
        .copied()
        .map(model_info)
        .collect()
}

fn is_entitlement_error(message: &str) -> bool {
    message.contains("IneligibleTier") || message.contains("not eligible")
}

pub async fn fetch_models(_api_key: Option<&str>) -> Result<Vec<ModelInfo>, String> {
    let Some(binary) = resolve_antigravity_binary() else {
        return Err("Antigravity CLI not installed.".to_string());
    };
    if cfg!(test) && std::env::var_os("GOSPEL_ANTIGRAVITY_PATH").is_none() {
        return Ok(curated_model_infos());
    }

    let output = match tokio::time::timeout(
        MODEL_FETCH_TIMEOUT,
        crate::shell_environment::tokio_command(binary)
            .arg("models")
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => {
            tracing::warn!(
                "Antigravity live model discovery failed to start ({err}); falling back to bundled catalog"
            );
            return Ok(curated_model_infos());
        }
        Err(_) => {
            tracing::warn!(
                "Antigravity live model discovery timed out; falling back to bundled catalog"
            );
            return Ok(curated_model_infos());
        }
    };

    if output.status.success() {
        set_cached_authenticated(Some(true));
        let stdout = String::from_utf8_lossy(&output.stdout);
        let models = parse_models_output(&stdout);
        return if models.is_empty() {
            Ok(curated_model_infos())
        } else {
            Ok(models)
        };
    }

    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    if is_auth_required_error(&msg) {
        set_cached_authenticated(Some(false));
        return Err("Antigravity session expired or unauthenticated; sign in again.".to_string());
    }
    if is_entitlement_error(&msg) {
        set_cached_authenticated(Some(false));
        return Err(format!(
            "Antigravity subscription is not eligible for this account: {msg}"
        ));
    }
    tracing::warn!(
        "Antigravity live model discovery failed ({}); falling back to bundled catalog",
        msg.trim()
    );
    Ok(curated_model_infos())
}

fn parse_models_output(stdout: &str) -> Vec<ModelInfo> {
    let mut seen = std::collections::HashSet::new();
    stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, _)| id.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .map(|id| model_info(&id))
        .collect()
}

fn is_auth_required_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("sign in")
        || lower.contains("not signed in")
        || lower.contains("unauthenticated")
        || lower.contains("authentication required")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tab_separated_agy_models_output() {
        let models = parse_models_output(
            "Fetching available models...\n\
             gemini-4-neon-high\tGemini Neon (High)\n\
             not-a-model-row\n\
             \tMissing ID\n\
             gemini-4-neon-high\tDuplicate\n\
             claude-sonnet-5-5-high\tClaude Sonnet (High)\n",
        );
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].provider, ANTIGRAVITY_PROVIDER_ID);
        assert_eq!(models[0].model, "gemini-4-neon-high");
        assert_eq!(models[1].model, "claude-sonnet-5-5-high");
    }

    #[test]
    fn classifies_auth_and_entitlement_errors() {
        assert!(is_auth_required_error(
            "Error: Please sign in to view available models"
        ));
        assert!(is_auth_required_error("account is NOT SIGNED IN"));
        assert!(is_auth_required_error("unauthenticated"));
        assert!(is_auth_required_error("Authentication Required"));
        assert!(!is_auth_required_error("IneligibleTier: upgrade required"));

        assert!(is_entitlement_error("IneligibleTier: upgrade required"));
        assert!(is_entitlement_error("account is not eligible"));
        assert!(!is_entitlement_error("authentication required"));
    }

    #[test]
    fn builds_acp_launch_args() {
        assert_eq!(acp_args(), vec!["acp"]);
    }
}
