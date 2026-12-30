//! Gemini CLI integration over the Agent Client Protocol.
//!
//! Uses the user's installed `gemini` binary and its stored subscription
//! (`oauth-personal`) or `GEMINI_API_KEY` override; Gospel never reads Gemini's
//! credential files directly.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::{Error, ErrorCode};
use serde_json::json;

use super::client::{agent_config, connect, initialize_request, with_timeout, AcpSessionHandler};
use super::dialect::{
    extract_auth_challenge_from_text, extract_auth_challenge_from_value, DialectSessionSetup,
    ExtractedAuthChallenge,
};
use super::{probe_session_setup, resolve_cli_binary, untyped_request, AuthCache};
use crate::models::ModelInfo;
use crate::oauth::OauthChallenge;

pub const GEMINI_CLI_PROVIDER_ID: &str = "gemini_cli";
const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const MODEL_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const AUTH_FLOW_TIMEOUT: Duration = Duration::from_secs(300);

/// Minimum Gemini CLI with stable `--acp` (`session/set_model` + `session/set_mode`).
/// Older clients (e.g. 0.49.0) are rejected by Google for individuals
/// (`UNSUPPORTED_CLIENT`); Gospel surfaces an upgrade hint instead.
pub const MINIMUM_GEMINI_VERSION: (u64, u64, u64) = (0, 73, 0);

/// Offline fallback; the live ACP `models.availableModels` listing is
/// authoritative whenever the CLI is authenticated and reachable.
pub(crate) const GEMINI_CURATED_MODELS: &[&str] = &[
    "auto",
    "gemini-3.1-pro-preview",
    "gemini-3-flash-preview",
    "gemini-2.5-pro",
    "gemini-3.8-flash",
    "gemini-3.5-flash-lite",
];

static GEMINI_AUTH_CACHE: AuthCache = AuthCache::new();

pub fn set_cached_authenticated(authenticated: Option<bool>) {
    GEMINI_AUTH_CACHE.set(authenticated);
}

fn cached_authenticated() -> Option<bool> {
    GEMINI_AUTH_CACHE.get()
}

/// Effective Gemini API key: explicit arg, then credential store, then env.
pub fn effective_api_key(explicit: Option<&str>) -> Option<String> {
    if let Some(key) = explicit.map(str::trim).filter(|k| !k.is_empty()) {
        return Some(key.to_string());
    }
    if let Ok(key) = crate::keychain::retrieve(GEMINI_CLI_PROVIDER_ID) {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if let Ok(key) = std::env::var("GEMINI_API_KEY") {
        let trimmed = key.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    None
}

pub fn has_api_key_override() -> bool {
    effective_api_key(None).is_some()
}

fn api_key_override_home() -> Option<PathBuf> {
    let home = crate::keychain::gospel_config_dir().join("gemini-cli-home");
    let gemini_dir = home.join(".gemini");
    std::fs::create_dir_all(&gemini_dir).ok()?;
    // Gemini CLI prefers a saved interactive auth selection over GEMINI_API_KEY.
    // A stable isolated HOME makes the override apply without mutating the user's
    // real ~/.gemini settings or touching their OAuth credential files.
    let settings_path = gemini_dir.join("settings.json");
    let settings = r#"{"security":{"auth":{"selectedType":"gemini-api-key"}}}"#;
    if std::fs::read_to_string(&settings_path).ok().as_deref() != Some(settings) {
        let mut tmp = tempfile::NamedTempFile::new_in(&gemini_dir).ok()?;
        tmp.write_all(settings.as_bytes()).ok()?;
        tmp.persist(settings_path).ok()?;
    }
    Some(home)
}

pub(crate) fn api_key_envs(api_key: Option<&str>) -> Vec<(String, String)> {
    effective_api_key(api_key)
        .map(|key| {
            let mut envs = vec![("GEMINI_API_KEY".to_string(), key)];
            if let Some(home) = api_key_override_home() {
                let home = home.to_string_lossy().to_string();
                envs.push(("HOME".to_string(), home.clone()));
                envs.push(("USERPROFILE".to_string(), home));
            }
            envs
        })
        .unwrap_or_default()
}

pub fn is_credentialed_sync() -> bool {
    resolve_gemini_binary().is_some()
        && (has_api_key_override() || cached_authenticated() == Some(true))
}

pub fn resolve_gemini_binary() -> Option<PathBuf> {
    let fallbacks = vec![
        PathBuf::from("/opt/homebrew/bin/gemini"),
        PathBuf::from("/usr/local/bin/gemini"),
    ];
    resolve_cli_binary("GOSPEL_GEMINI_PATH", "gemini", "gemini.exe", &fallbacks)
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let token = text
        .split_whitespace()
        .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

/// Runs `gemini --version` and warns when older than `MINIMUM_GEMINI_VERSION`.
pub async fn check_gemini_version(binary: &std::path::Path) -> Result<(u64, u64, u64), String> {
    if cfg!(test) && std::env::var_os("GOSPEL_GEMINI_PATH").is_none() {
        return Ok(MINIMUM_GEMINI_VERSION);
    }
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        crate::shell_environment::tokio_command(binary)
            .arg("--version")
            .output(),
    )
    .await
    .map_err(|_| "gemini --version timed out".to_string())
    .and_then(|res| res.map_err(|e| format!("gemini --version failed: {e}")))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = parse_version(&text)
        .ok_or_else(|| format!("Could not parse gemini version from: {}", text.trim()))?;
    if version < MINIMUM_GEMINI_VERSION {
        return Err(format!(
            "Gemini CLI {}.{}.{} is too old; Gospel requires at least {}.{}.{}. Upgrade with: npm install -g @google/gemini-cli@latest",
            version.0,
            version.1,
            version.2,
            MINIMUM_GEMINI_VERSION.0,
            MINIMUM_GEMINI_VERSION.1,
            MINIMUM_GEMINI_VERSION.2
        ));
    }
    Ok(version)
}

pub fn acp_args(model: Option<&str>) -> Vec<String> {
    let mut args = vec!["--acp".to_string()];
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        args.push("--model".to_string());
        args.push(model.to_string());
    }
    args
}

/// Probes auth via a throwaway ACP `session/new`: success means the CLI holds
/// a usable subscription (`oauth-personal`) or `GEMINI_API_KEY`.
pub async fn probe_auth_status() -> bool {
    let Some(binary) = resolve_gemini_binary() else {
        set_cached_authenticated(Some(false));
        return false;
    };
    if cfg!(test) && std::env::var_os("GOSPEL_GEMINI_PATH").is_none() {
        return cached_authenticated() == Some(true);
    }
    if check_gemini_version(&binary).await.is_err() {
        set_cached_authenticated(Some(false));
        return false;
    }
    if has_api_key_override() {
        set_cached_authenticated(Some(true));
        return true;
    }
    let cwd_str = std::env::temp_dir().to_string_lossy().to_string();
    let result = probe_session_setup(
        &binary,
        &acp_args(None),
        &[],
        cwd_str,
        AUTH_PROBE_TIMEOUT,
        "session/close",
    )
    .await;
    let authenticated = result.is_ok();
    set_cached_authenticated(Some(authenticated));
    authenticated
}

fn oauth_challenge(challenge: ExtractedAuthChallenge) -> OauthChallenge {
    match challenge {
        ExtractedAuthChallenge::DeviceCode {
            verification_url,
            user_code,
        } => OauthChallenge::DeviceCode {
            verification_url,
            user_code,
        },
        ExtractedAuthChallenge::Browser { authorize_url } => OauthChallenge::Browser {
            authorize_url,
            browser_launched: true,
        },
    }
}

struct BrowserAuthHandler {
    on_challenge: Arc<dyn Fn(OauthChallenge) + Send + Sync>,
}

#[async_trait::async_trait]
impl AcpSessionHandler for BrowserAuthHandler {
    async fn on_session_update(
        &self,
        notification: &agent_client_protocol::v1::schema::SessionNotification,
    ) {
        if let Ok(value) = serde_json::to_value(&notification.update) {
            if let Some(challenge) = extract_auth_challenge_from_value(&value) {
                (self.on_challenge)(oauth_challenge(challenge));
            }
        }
    }
}

/// Starts Gemini's `oauth-personal` (Google subscription) flow over ACP.
/// The CLI owns the browser callback URL; Gospel surfaces any verification
/// URL the agent emits so the existing OAuth UI can complete sign-in.
pub async fn authenticate_browser<F>(on_challenge: F) -> Result<(), String>
where
    F: Fn(OauthChallenge) + Send + Sync + 'static,
{
    let binary = resolve_gemini_binary().ok_or_else(|| {
        "Gemini CLI (`gemini`) was not found on PATH. Install with `npm install -g @google/gemini-cli` or set GOSPEL_GEMINI_PATH."
            .to_string()
    })?;
    check_gemini_version(&binary).await?;

    let handler = Arc::new(BrowserAuthHandler {
        on_challenge: Arc::new(on_challenge),
    });
    let stderr_handler = Arc::clone(&handler);
    let stderr_cb: super::client::StderrLineCallback = Arc::new(move |line| {
        if let Some(challenge) = extract_auth_challenge_from_text(line) {
            (stderr_handler.on_challenge)(oauth_challenge(challenge));
        }
    });
    let result = connect(
        agent_config(&binary, &acp_args(None), &[]),
        handler.clone(),
        Some(stderr_cb),
        move |connection| async move {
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
                    "Installed Gemini CLI does not advertise Google login (oauth-personal).",
                ));
            }
            with_timeout(
                "authenticate",
                AUTH_FLOW_TIMEOUT,
                connection
                    .send_request(untyped_request(
                        "authenticate",
                        &json!({ "methodId": "oauth-personal" }),
                    )?)
                    .block_task(),
            )
            .await?;
            Ok(())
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
            Err(format!("Gemini sign-in failed: {err}"))
        }
    }
}

pub async fn logout() -> Result<(), String> {
    // Gemini CLI v0.73 exposes sign-out only as an interactive `/auth signout`
    // command, not through ACP. Returning success here would leave the reusable
    // subscription credential active and make the next probe sign back in.
    Err("Gemini CLI does not expose sign-out over ACP. Run `gemini` and use `/auth signout`, then retry.".to_string())
}

fn model_info(model: &str) -> ModelInfo {
    ModelInfo {
        model: model.to_string(),
        provider: GEMINI_CLI_PROVIDER_ID.to_string(),
        variants: Vec::new(),
        copilot_supported_endpoints: None,
    }
}

pub fn curated_model_infos() -> Vec<ModelInfo> {
    GEMINI_CURATED_MODELS
        .iter()
        .copied()
        .map(model_info)
        .collect()
}

fn is_entitlement_error(message: &str) -> bool {
    message.contains("IneligibleTier") || message.contains("Antigravity")
}

fn is_reauth_or_client_error(message: &str) -> bool {
    message.contains("GEMINI_API_KEY is missing")
        || message.contains("not configured")
        || message.contains("UNSUPPORTED_CLIENT")
}

pub async fn fetch_models(_api_key: Option<&str>) -> Result<Vec<ModelInfo>, String> {
    let Some(binary) = resolve_gemini_binary() else {
        return Err("Gemini CLI not installed.".to_string());
    };
    if cfg!(test) && std::env::var_os("GOSPEL_GEMINI_PATH").is_none() {
        return Ok(curated_model_infos());
    }
    check_gemini_version(&binary).await?;

    let cwd_str = std::env::temp_dir().to_string_lossy().to_string();
    let envs = api_key_envs(_api_key);
    let result = probe_session_setup(
        &binary,
        &acp_args(None),
        &envs,
        cwd_str,
        MODEL_FETCH_TIMEOUT,
        "session/close",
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
            Err("Gemini session expired or unauthenticated; sign in again.".to_string())
        }
        Err(err) => {
            let msg = err.to_string();
            if is_entitlement_error(&msg) {
                set_cached_authenticated(Some(false));
                return Err(format!(
                    "Gemini subscription is not eligible for this model or client: {msg}"
                ));
            }
            if is_reauth_or_client_error(&msg) {
                set_cached_authenticated(Some(false));
                return Err(
                    "Gemini CLI is not signed in (or this CLI version is no longer supported for individuals). Run `gemini` login or upgrade with `npm install -g @google/gemini-cli@latest`."
                        .to_string(),
                );
            }
            tracing::warn!(
                "Gemini live model discovery failed ({err}); falling back to bundled catalog"
            );
            Ok(curated_model_infos())
        }
    }
}

fn extract_models_from_session(setup: &DialectSessionSetup) -> Vec<ModelInfo> {
    let mut seen = std::collections::HashSet::new();
    // Gemini lists models in `models.availableModels` (no configOptions).
    if let Some(models) = &setup.models {
        let live: Vec<ModelInfo> = models
            .available_models
            .iter()
            .map(|m| m.model_id.trim().to_string())
            .filter(|id| !id.is_empty() && seen.insert(id.clone()))
            .map(|id| model_info(&id))
            .collect();
        if !live.is_empty() {
            return live;
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_version("0.73.0"), Some((0, 73, 0)));
        assert_eq!(parse_version("gemini 0.73.0"), Some((0, 73, 0)));
        assert_eq!(parse_version("garbage"), None);
    }

    #[test]
    fn extracts_unique_model_choices_from_gemini_models_field() {
        let value = json!({
            "sessionId": "s1",
            "models": {"currentModelId": "auto", "availableModels": [
                {"modelId": "auto"},
                {"modelId": "gemini-3-flash-preview"},
                {"modelId": "gemini-3-flash-preview"}
            ]},
            "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}, {"id": "plan"}]}
        });
        let setup = DialectSessionSetup::parse(&value);
        let models = extract_models_from_session(&setup);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].provider, GEMINI_CLI_PROVIDER_ID);
        assert_eq!(models[0].model, "auto");
        assert_eq!(models[1].model, "gemini-3-flash-preview");
    }

    #[test]
    fn builds_acp_launch_args() {
        assert_eq!(acp_args(None), vec!["--acp"]);
        assert_eq!(
            acp_args(Some("gemini-3-flash-preview")),
            vec!["--acp", "--model", "gemini-3-flash-preview"]
        );
    }

    #[test]
    fn classifies_entitlement_separately_from_reauth() {
        assert!(is_entitlement_error("IneligibleTier: upgrade required"));
        assert!(is_entitlement_error("Antigravity access required"));
        assert!(!is_reauth_or_client_error(
            "IneligibleTier: upgrade required"
        ));
        assert!(is_reauth_or_client_error("GEMINI_API_KEY is missing"));
        assert!(is_reauth_or_client_error("UNSUPPORTED_CLIENT"));
    }

    #[tokio::test]
    async fn logout_does_not_claim_false_success() {
        let err = logout().await.unwrap_err();
        assert!(err.contains("does not expose sign-out over ACP"));
    }

    #[test]
    fn api_key_override_uses_isolated_gemini_home() {
        let dir = tempfile::tempdir().unwrap();
        let _lock = crate::keychain::lock_config_home();
        let _home = crate::keychain::isolate_config_home(dir.path());

        let envs = api_key_envs(Some("test-key"));
        assert!(envs.contains(&("GEMINI_API_KEY".to_string(), "test-key".to_string())));
        let home = envs
            .iter()
            .find(|(key, _)| key == "HOME")
            .map(|(_, value)| PathBuf::from(value))
            .unwrap();
        let settings = std::fs::read_to_string(home.join(".gemini/settings.json")).unwrap();
        assert_eq!(
            settings,
            r#"{"security":{"auth":{"selectedType":"gemini-api-key"}}}"#
        );
        assert!(home.ends_with("gemini-cli-home"));
    }
}
