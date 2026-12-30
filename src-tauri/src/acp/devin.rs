//! Devin CLI integration over the Agent Client Protocol.
//!
//! Uses the user's installed `devin` binary and its stored CLI credentials;
//! Gospel never reads Devin's credential files directly.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::{Error, ErrorCode};
use serde_json::json;

use super::client::{agent_config, connect, initialize_request, with_timeout, AcpSessionHandler};
use super::dialect::DialectSessionSetup;
use super::{probe_session_setup, resolve_cli_binary, untyped_request, AuthCache};
use crate::models::ModelInfo;
use crate::oauth::OauthChallenge;

pub const DEVIN_PROVIDER_ID: &str = "devin";
const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MODEL_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const AUTH_FLOW_TIMEOUT: Duration = Duration::from_secs(300);

/// Small offline fallback; the live ACP session config is authoritative and
/// normally replaces this whenever the CLI is authenticated and reachable.
pub(crate) const DEVIN_CURATED_MODELS: &[&str] = &["adaptive", "swe-2-1-medium"];

static DEVIN_AUTH_CACHE: AuthCache = AuthCache::new();

pub fn set_cached_authenticated(authenticated: Option<bool>) {
    DEVIN_AUTH_CACHE.set(authenticated);
}

fn cached_authenticated() -> Option<bool> {
    DEVIN_AUTH_CACHE.get()
}

fn env_api_key() -> Option<String> {
    std::env::var("WINDSURF_API_KEY")
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

pub fn is_credentialed_sync() -> bool {
    resolve_devin_binary().is_some()
        && (env_api_key().is_some() || cached_authenticated() == Some(true))
}

pub fn resolve_devin_binary() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let fallbacks = vec![PathBuf::from(
        "/Applications/Devin.app/Contents/Resources/app/extensions/windsurf/devin/bin/devin",
    )];
    #[cfg(not(target_os = "macos"))]
    let fallbacks: Vec<PathBuf> = Vec::new();
    resolve_cli_binary("GOSPEL_DEVIN_PATH", "devin", "devin.exe", &fallbacks)
}

pub fn acp_args(model: Option<&str>) -> Vec<String> {
    let mut args = vec!["acp".to_string()];
    if let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    args
}

/// Probes the CLI's own auth view. `devin auth status` exits zero either way,
/// so the output text is the signal.
pub async fn probe_auth_status() -> bool {
    let Some(binary) = resolve_devin_binary() else {
        set_cached_authenticated(Some(false));
        return false;
    };
    if env_api_key().is_some() {
        set_cached_authenticated(Some(true));
        return true;
    }
    if cfg!(test) && std::env::var_os("GOSPEL_DEVIN_PATH").is_none() {
        return cached_authenticated() == Some(true);
    }

    let output = tokio::time::timeout(
        AUTH_PROBE_TIMEOUT,
        crate::shell_environment::tokio_command(binary)
            .args(["auth", "status"])
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let authenticated = output
        .map(|output| {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            text.lines()
                .next()
                .is_some_and(|line| line.starts_with("Logged in"))
        })
        .unwrap_or(false);
    set_cached_authenticated(Some(authenticated));
    authenticated
}

struct BrowserAuthHandler {
    on_challenge: Arc<dyn Fn(OauthChallenge) + Send + Sync>,
}

#[async_trait::async_trait]
impl AcpSessionHandler for BrowserAuthHandler {}

/// Starts Devin's browser PKCE flow through ACP. The Devin agent owns the
/// dynamic callback URL and opens it itself; the static URL only gives Gospel's
/// OAuth UI a useful sign-in destination to display.
pub async fn authenticate_browser<F>(on_challenge: F) -> Result<(), String>
where
    F: Fn(OauthChallenge) + Send + Sync + 'static,
{
    let binary = resolve_devin_binary().ok_or_else(|| {
        "Devin CLI (`devin`) was not found on PATH. Install Devin CLI and try again, or set GOSPEL_DEVIN_PATH."
            .to_string()
    })?;

    let handler = Arc::new(BrowserAuthHandler {
        on_challenge: Arc::new(on_challenge),
    });
    let result = connect(
        agent_config(&binary, &acp_args(None), &[]),
        handler.clone(),
        None,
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
                    .any(|method| method.id().to_string() == "devin-browser")
                {
                    return Err(Error::new(
                        ErrorCode::INTERNAL_ERROR,
                        "Installed Devin CLI does not advertise browser login.",
                    ));
                }

                (handler.on_challenge)(OauthChallenge::Browser {
                    authorize_url: "https://app.devin.ai".to_string(),
                    browser_launched: true,
                });
                with_timeout(
                    "authenticate",
                    AUTH_FLOW_TIMEOUT,
                    connection
                        .send_request(untyped_request(
                            "authenticate",
                            &json!({ "methodId": "devin-browser" }),
                        )?)
                        .block_task(),
                )
                .await?;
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
            Err(format!("Devin sign-in failed: {err}"))
        }
    }
}

pub async fn logout() -> Result<(), String> {
    set_cached_authenticated(Some(false));
    let Some(binary) = resolve_devin_binary() else {
        return Ok(());
    };
    if cfg!(test) && std::env::var_os("GOSPEL_DEVIN_PATH").is_none() {
        return Ok(());
    }
    let output = tokio::time::timeout(
        AUTH_PROBE_TIMEOUT,
        crate::shell_environment::tokio_command(binary)
            .args(["auth", "logout"])
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "devin auth logout timed out".to_string())
    .and_then(|res| res.map_err(|e| format!("devin auth logout failed: {e}")))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Devin logout failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn model_info(model: &str) -> ModelInfo {
    ModelInfo {
        model: model.to_string(),
        provider: DEVIN_PROVIDER_ID.to_string(),
        variants: Vec::new(),
        copilot_supported_endpoints: None,
    }
}

pub fn curated_model_infos() -> Vec<ModelInfo> {
    DEVIN_CURATED_MODELS
        .iter()
        .copied()
        .map(model_info)
        .collect()
}

pub async fn fetch_models(_api_key: Option<&str>) -> Result<Vec<ModelInfo>, String> {
    let Some(binary) = resolve_devin_binary() else {
        return Err("Devin CLI not installed.".to_string());
    };
    if cfg!(test) && std::env::var_os("GOSPEL_DEVIN_PATH").is_none() {
        return Ok(curated_model_infos());
    }

    let cwd_str = std::env::temp_dir().to_string_lossy().to_string();
    let result = probe_session_setup(
        &binary,
        &acp_args(None),
        &[],
        cwd_str,
        MODEL_FETCH_TIMEOUT,
        "session/delete",
    )
    .await;

    match result {
        Ok(setup) => {
            set_cached_authenticated(Some(true));
            let models = extract_models_from_session(&setup);
            if models.is_empty() {
                Ok(curated_model_infos())
            } else {
                Ok(models)
            }
        }
        Err(err) if err.code == ErrorCode::AUTH_REQUIRED => {
            set_cached_authenticated(Some(false));
            Err("Devin session expired or unauthenticated; sign in again.".to_string())
        }
        Err(err) => {
            tracing::warn!(
                "Devin live model discovery failed ({err}); falling back to bundled catalog"
            );
            Ok(curated_model_infos())
        }
    }
}

fn extract_models_from_session(setup: &DialectSessionSetup) -> Vec<ModelInfo> {
    let mut seen = std::collections::HashSet::new();
    setup
        .config_options
        .iter()
        .filter(|option| option.category.as_deref() == Some("model") || option.id == "model")
        .flat_map(|option| option.all_choices())
        .map(|choice| choice.value.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .map(|id| model_info(&id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_unique_model_choices() {
        let value = json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "model",
                "category": "model",
                "type": "select",
                "currentValue": "swe-2-1-medium",
                "options": [
                    {"value": "adaptive", "name": "Adaptive"},
                    {"value": "swe-2-1-medium", "name": "SWE-2.1"},
                    {"value": "swe-2-1-medium", "name": "Duplicate"}
                ]
            }]
        });
        let setup = DialectSessionSetup::parse(&value);
        let models = extract_models_from_session(&setup);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].provider, DEVIN_PROVIDER_ID);
        assert_eq!(models[0].model, "adaptive");
        assert_eq!(models[1].model, "swe-2-1-medium");
    }

    #[test]
    fn builds_acp_launch_args() {
        assert_eq!(acp_args(None), vec!["acp"]);
        assert_eq!(
            acp_args(Some("adaptive")),
            vec!["acp", "--model", "adaptive"]
        );
    }
}
