//! Headless IPC contract tests on Tauri's MockRuntime.
//!
//! Argument keys mirror the frontend `invoke(...)` call sites in `src/` (Tauri
//! defaults command arguments to camelCase). These tests catch command
//! registration, argument-name/serde, and return-shape drift that mocked
//! Vitest suites and direct Rust unit tests cannot see.

use super::*;
use serde_json::{json, Value};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY,
};
use tauri::webview::InvokeRequest;
use tauri::WebviewWindow;

fn test_app() -> (tauri::App<MockRuntime>, WebviewWindow<MockRuntime>) {
    let states = AppStates {
        app_config: AppConfigState {
            store: Some(AppConfigStore::in_memory_for_test().unwrap()),
            init_warning: None,
        },
        session_store: SessionStoreState {
            store: Some(SessionStore::in_memory_for_test().unwrap()),
            init_warning: None,
        },
        trace: TraceState::new(),
    };
    let mut app = core_builder(mock_builder(), states)
        .invoke_handler(dispatch_invoke(core_invoke_handler(), None))
        .build(mock_context(noop_assets()))
        .expect("failed to build MockRuntime app");
    let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("failed to build mock webview");
    // Tauri runs the builder's `.setup(...)` lazily on first run iteration.
    // Single pump (not a loop), so busy-loop deprecation does not apply.
    #[allow(deprecated)]
    app.run_iteration(|_, _| {});
    (app, webview)
}

fn invoke_raw(
    webview: &WebviewWindow<MockRuntime>,
    cmd: &str,
    args: Value,
) -> Result<Value, Value> {
    get_ipc_response(
        webview,
        InvokeRequest {
            cmd: cmd.to_string(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: if cfg!(any(windows, target_os = "android")) {
                "http://tauri.localhost"
            } else {
                "tauri://localhost"
            }
            .parse()
            .unwrap(),
            body: InvokeBody::Json(args),
            headers: Default::default(),
            invoke_key: INVOKE_KEY.to_string(),
        },
    )
    .map(|body| {
        body.deserialize::<Value>()
            .expect("IPC response body should deserialize as JSON")
    })
}

fn ok(webview: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Value {
    match invoke_raw(webview, cmd, args) {
        Ok(value) => value,
        Err(error) => panic!("IPC command `{cmd}` failed: {error}"),
    }
}

fn err(webview: &WebviewWindow<MockRuntime>, cmd: &str, args: Value) -> Value {
    match invoke_raw(webview, cmd, args) {
        Err(error) => error,
        Ok(value) => panic!("IPC command `{cmd}` unexpectedly succeeded: {value}"),
    }
}

fn add_temp_workspace(webview: &WebviewWindow<MockRuntime>, dir: &std::path::Path) -> Value {
    ok(
        webview,
        "add_workspace",
        json!({ "path": dir.to_string_lossy() }),
    )
}

fn activate_workspace(webview: &WebviewWindow<MockRuntime>, id: &str) {
    ok(webview, "set_active_workspace", json!({ "id": id }));
}

fn activate_session(app: &tauri::App<MockRuntime>, session_id: &str) {
    app.state::<SessionStoreState>()
        .store
        .as_ref()
        .unwrap()
        .update_status(session_id, "active")
        .unwrap();
}

fn create_session(webview: &WebviewWindow<MockRuntime>, title: &str, workspace_id: &str) -> Value {
    ok(
        webview,
        "create_session",
        json!({
            "title": title,
            "provider": "openai",
            "model": "gpt-4",
            "variant": null,
            "workspaceId": workspace_id,
            "agentId": null,
        }),
    )
}

#[test]
fn app_data_dir_honors_override_and_default() {
    let override_dir = resolve_app_data_dir(Some("/tmp/gospel-test-override".into()));
    assert_eq!(override_dir, PathBuf::from("/tmp/gospel-test-override"));

    let expected_default = dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("gospel");
    assert_eq!(resolve_app_data_dir(None), expected_default);
    assert_eq!(resolve_app_data_dir(Some("".into())), expected_default);
}

#[test]
fn workspace_lifecycle_over_ipc() {
    let (_app, webview) = test_app();
    let dir = tempfile::tempdir().unwrap();

    assert_eq!(ok(&webview, "list_workspaces", json!({})), json!([]));

    let ws = add_temp_workspace(&webview, dir.path());
    let id = ws["id"].as_str().expect("workspace id string").to_string();
    let canonical_path = dir
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert_eq!(ws["path"], json!(canonical_path));
    assert!(
        ws.get("sessionCount").is_some(),
        "camelCase Workspace field"
    );

    activate_workspace(&webview, &id);
    let active = ok(&webview, "get_active_workspace", json!({}));
    assert_eq!(active["id"], json!(id));

    let listed = ok(&webview, "list_workspaces", json!({}));
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    assert_eq!(listed[0]["id"], json!(id));
}

#[test]
fn session_crud_and_model_selection_over_ipc() {
    let (app, webview) = test_app();
    let dir = tempfile::tempdir().unwrap();
    let ws = add_temp_workspace(&webview, dir.path());
    let ws_id = ws["id"].as_str().unwrap();
    activate_workspace(&webview, ws_id);

    let session = create_session(&webview, "Initial title", ws_id);
    let session_id = session["id"].as_str().unwrap();
    assert_eq!(session["workspace_id"], json!(ws_id));

    // Drafts are hidden from `list_sessions` until activated.
    assert_eq!(
        ok(&webview, "list_sessions", json!({ "workspaceId": ws_id })),
        json!([])
    );
    activate_session(&app, session_id);

    let listed = ok(&webview, "list_sessions", json!({ "workspaceId": ws_id }));
    assert_eq!(listed.as_array().map(Vec::len), Some(1));
    assert_eq!(listed[0]["title"], json!("Initial title"));

    ok(
        &webview,
        "update_session_title",
        json!({ "sessionId": session_id, "title": "Renamed by agent" }),
    );
    ok(
        &webview,
        "update_session_model_selection",
        json!({
            "sessionId": session_id,
            "provider": "openai",
            "model": "gpt-4o",
            "variant": null,
        }),
    );

    let page = ok(
        &webview,
        "get_session",
        json!({ "sessionId": session_id, "tail": 50 }),
    );
    assert_eq!(page["id"], json!(session_id));
    assert_eq!(page["transcript_total"], json!(0));

    let listed = ok(&webview, "list_sessions", json!({ "workspaceId": ws_id }));
    assert_eq!(listed[0]["title"], json!("Renamed by agent"));
    assert_eq!(listed[0]["model"], json!("gpt-4o"));

    ok(
        &webview,
        "delete_session_cmd",
        json!({ "sessionId": session_id }),
    );
    assert_eq!(
        ok(&webview, "list_sessions", json!({ "workspaceId": ws_id })),
        json!([])
    );
}

#[test]
fn session_archive_restore_delete_over_ipc() {
    let (app, webview) = test_app();
    let dir = tempfile::tempdir().unwrap();
    let ws = add_temp_workspace(&webview, dir.path());
    let ws_id = ws["id"].as_str().unwrap();
    activate_workspace(&webview, ws_id);

    let session = create_session(&webview, "Archivable", ws_id);
    let session_id = session["id"].as_str().unwrap();

    // Fresh sessions are drafts; promote to active via store before archiving.
    activate_session(&app, session_id);

    let archived = ok(
        &webview,
        "archive_session",
        json!({ "sessionId": session_id }),
    );
    assert_eq!(archived["id"], json!(session_id));
    assert_eq!(
        ok(&webview, "list_sessions", json!({ "workspaceId": ws_id }))
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    let archived_list = ok(
        &webview,
        "list_archived_sessions",
        json!({ "workspaceId": ws_id }),
    );
    assert_eq!(archived_list.as_array().map(Vec::len), Some(1));
    assert!(archived_list[0].get("archived_at").is_some());

    let restored = ok(
        &webview,
        "restore_archived_session",
        json!({ "sessionId": session_id }),
    );
    assert_eq!(restored["id"], json!(session_id));
    assert_eq!(
        ok(
            &webview,
            "list_archived_sessions",
            json!({ "workspaceId": ws_id })
        ),
        json!([])
    );
    assert_eq!(
        ok(&webview, "list_sessions", json!({ "workspaceId": ws_id }))
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // Second archive then delete_archived_session round-trip.
    activate_session(&app, session_id);
    ok(
        &webview,
        "archive_session",
        json!({ "sessionId": session_id }),
    );
    ok(
        &webview,
        "delete_archived_session",
        json!({ "sessionId": session_id }),
    );
    assert_eq!(
        ok(
            &webview,
            "list_archived_sessions",
            json!({ "workspaceId": ws_id }),
        ),
        json!([])
    );
}

#[test]
fn cross_workspace_session_guards_over_ipc() {
    let (_app, webview) = test_app();
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let ws_a = add_temp_workspace(&webview, dir_a.path());
    let ws_b = add_temp_workspace(&webview, dir_b.path());
    let id_a = ws_a["id"].as_str().unwrap();
    let id_b = ws_b["id"].as_str().unwrap();

    // With no active workspace, an explicit workspaceId must be rejected.
    let no_active_err = err(
        &webview,
        "create_session",
        json!({
            "title": "no active",
            "provider": "openai",
            "model": "gpt-4",
            "variant": null,
            "workspaceId": id_a,
            "agentId": null,
        }),
    );
    assert_eq!(no_active_err, json!("No active workspace is available"));

    activate_workspace(&webview, id_a);
    let foreign_err = err(
        &webview,
        "create_session",
        json!({
            "title": "foreign workspace",
            "provider": "openai",
            "model": "gpt-4",
            "variant": null,
            "workspaceId": id_b,
            "agentId": null,
        }),
    );
    assert!(foreign_err
        .as_str()
        .unwrap_or("")
        .contains("not the active workspace"));
    // Unregistered workspace IDs are rejected even on `list_sessions`.
    assert!(invoke_raw(
        &webview,
        "list_sessions",
        json!({ "workspaceId": "not-a-workspace" })
    )
    .is_err());

    // The active workspace itself succeeds, and switching active workspace
    // revokes session-mutation access to its sessions.
    let allowed = create_session(&webview, "Allowed", id_a);
    let session_id = allowed["id"].as_str().unwrap();
    activate_workspace(&webview, id_b);
    assert!(invoke_raw(
        &webview,
        "update_session_title",
        json!({ "sessionId": session_id, "title": "forbidden" }),
    )
    .is_err());
}

#[test]
fn model_preferences_round_trip_over_ipc() {
    let (_app, webview) = test_app();
    assert_eq!(
        ok(&webview, "get_model_preferences", json!({})),
        Value::Null
    );

    let raw = r#"{"provider":"openai","model":"gpt-4o"}"#;
    ok(&webview, "set_model_preferences", json!({ "value": raw }));
    assert_eq!(ok(&webview, "get_model_preferences", json!({})), json!(raw));
}

#[test]
fn approval_policy_round_trip_over_ipc() {
    let (_app, webview) = test_app();
    let initial = ok(&webview, "get_approval_policy", json!({}));
    assert_eq!(initial["mode"], json!("ask"));
    assert!(initial.get("allowed_patterns").is_some());
    assert!(initial.get("reject_patterns").is_some());

    let updated = ok(&webview, "set_autonomy_mode", json!({ "mode": "auto" }));
    assert_eq!(updated["mode"], json!("auto"));
    assert_eq!(
        ok(&webview, "get_approval_policy", json!({}))["mode"],
        json!("auto")
    );

    let restored = ok(&webview, "set_autonomy_mode", json!({ "mode": "ask" }));
    assert_eq!(restored["mode"], json!("ask"));
}

#[test]
fn skills_agents_and_mcp_lists_over_ipc() {
    let (_app, webview) = test_app();
    assert!(ok(&webview, "list_skills", json!({})).is_array());
    assert!(ok(&webview, "list_agents", json!({})).is_array());
    assert!(ok(&webview, "list_mcp_servers", json!({})).is_array());
}

#[test]
fn bad_args_and_unregistered_commands_fail_cleanly() {
    let (_app, webview) = test_app();

    // Missing required `path` argument must reject over IPC.
    assert!(invoke_raw(&webview, "add_workspace", json!({})).is_err());
    // Wrong type for `id` on `set_active_workspace` must reject over IPC.
    assert!(invoke_raw(&webview, "set_active_workspace", json!({ "id": 42 })).is_err());
    // Completely unknown command must reject.
    assert!(invoke_raw(&webview, "definitely_not_a_command", json!({})).is_err());
}

#[test]
fn wry_only_commands_are_not_in_core_mock_handler() {
    let (_app, webview) = test_app();
    assert_eq!(
        WRY_ONLY_COMMANDS,
        [
            "complete_streaming",
            "start_provider_oauth",
            "pick_workspace_directory",
            "start_mcp_server_oauth",
        ]
    );
    for cmd in WRY_ONLY_COMMANDS {
        let error = err(&webview, cmd, json!({}));
        assert!(
            error.to_string().contains("not found"),
            "expected `{cmd}` to be unhandled in MockRuntime core handler, got {error}"
        );
    }
}

#[test]
fn sample_core_commands_are_registered() {
    let (_app, webview) = test_app();
    // Invoking with `{}` may fail argument validation, but never with
    // "Command ... not found".
    for cmd in [
        "get_model_preferences",
        "list_workspaces",
        "get_active_workspace",
        "list_skills",
        "list_agents",
        "get_approval_policy",
        "get_session",
        "list_sessions",
        "list_archived_sessions",
    ] {
        if let Err(error) = invoke_raw(&webview, cmd, json!({})) {
            assert!(
                !error.to_string().contains("not found"),
                "`{cmd}` is missing from core_invoke_handler: {error}"
            );
        }
    }
}
