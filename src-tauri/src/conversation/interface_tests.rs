//! Interface-level tests for the Conversation: retry, fork, transcript paging,
//! and export projections asserted against in-memory SQLite.

use super::*;
use crate::conversation::transcript::{FailedTurn, EMPTY_RESPONSE_FALLBACK};
use crate::llm::{LlmError, StreamCompletionResult};
use crate::session_store::{SessionDetail, SessionStore};
use rig::completion::message::{AssistantContent, Message, UserContent};

fn store_and_conversation() -> (SessionStore, String) {
    let store = SessionStore::in_memory_for_test().unwrap();
    let record = store.create_session("t", "p", "m", None).unwrap();
    (store, record.id)
}

fn conv<'a>(store: &'a SessionStore, id: &str) -> Conversation<'a> {
    Conversation::for_session(store, id)
}

fn detail(store: &SessionStore, id: &str) -> SessionDetail {
    store.get_session(id).unwrap().unwrap()
}

fn completion(text: &str, messages: Vec<Message>) -> StreamCompletionResult {
    StreamCompletionResult {
        full_response: text.to_string(),
        history: Some(messages),
        source_edit_succeeded: true,
        prompt_tokens: 0,
        response_tokens: 0,
        tool_calls: 0,
        acp_session_id: None,
        acp_turn_blocks: None,
    }
}

fn exchange(prompt: &str, response: &str) -> Vec<Message> {
    vec![Message::user(prompt), Message::assistant(response)]
}

fn transcript_entries(store: &SessionStore, id: &str) -> Vec<serde_json::Value> {
    serde_json::from_str(&detail(store, id).display_transcript).unwrap()
}

fn history(store: &SessionStore, id: &str) -> Vec<Message> {
    parse_model_history(detail(store, id).model_history.as_deref().unwrap()).unwrap()
}

fn llm_error() -> LlmError {
    LlmError::ProviderError("provider exploded".to_string())
}

fn seed_two_turns(store: &SessionStore, id: &str) {
    let transcript = serde_json::json!([
        {"role": "user", "content": "p1"},
        {"role": "assistant", "content": "a1", "blocks": []},
        {"role": "user", "content": "p2"},
        {"role": "assistant", "content": "a2", "blocks": []}
    ])
    .to_string();
    let history = serde_json::to_string(&vec![
        Message::user("p1"),
        Message::assistant("a1"),
        Message::user("p2"),
        Message::assistant("a2"),
    ])
    .unwrap();
    store.persist_turn(id, &transcript, Some(&history)).unwrap();
}

#[test]
fn retry_truncates_model_history_but_keeps_the_prompt_visible() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);

    let detail = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 2,
            prompt: "p2",
        })
        .unwrap();

    let history = parse_model_history(detail.model_history.as_deref().unwrap()).unwrap();
    assert_eq!(
        history.len(),
        2,
        "history truncated before the retried prompt"
    );
    let entries: Vec<serde_json::Value> = serde_json::from_str(&detail.display_transcript).unwrap();
    let user_count = entries.iter().filter(|e| e["role"] == "user").count();
    assert_eq!(user_count, 2, "the retried prompt stays visible");
    assert!(
        !entries.iter().any(|e| e["content"] == "a2"),
        "the replaced answer is removed from the transcript"
    );
}

#[test]
fn retry_rejects_a_stale_turn_count() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);
    let error = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 5,
            prompt: "p1",
        })
        .unwrap_err();
    assert!(matches!(error, ConversationError::Stale));
}

#[test]
fn retry_and_completion_keep_the_two_histories_in_step() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion("a1", exchange("p1", "a1")))
        .unwrap();
    conv(&store, &id)
        .record_failure(FailedTurn {
            display_prompt: "p2",
            model_prompt: "p2",
            error: &llm_error(),
        })
        .unwrap();

    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 2,
            prompt: "p2",
        })
        .unwrap();

    // The retried prompt stays visible while Model History is truncated
    // before it: one pending turn apart.
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&retried.display_transcript).unwrap();
    assert_eq!(entries.iter().filter(|e| e["role"] == "user").count(), 2);
    assert_eq!(model_user_turns(&store, &id), 1);

    // Completing the retried turn brings the histories back in step.
    conv(&store, &id)
        .record_success(&completion(
            "a2",
            vec![
                Message::user("p1"),
                Message::assistant("a1"),
                Message::user("p2"),
                Message::assistant("a2"),
            ],
        ))
        .unwrap();
    let entries = transcript_entries(&store, &id);
    assert_eq!(entries.iter().filter(|e| e["role"] == "user").count(), 2);
    assert_eq!(model_user_turns(&store, &id), 2);
}

fn model_user_turns(store: &SessionStore, id: &str) -> usize {
    history(store, id)
        .iter()
        .filter(|message| {
            matches!(message, Message::User { content }
                if content.iter().any(|item| matches!(item, UserContent::Text(_))))
        })
        .count()
}

#[test]
fn fork_copies_through_the_selected_response_and_leaves_the_source_untouched() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);
    let source_before = detail(&store, &id);

    let fork = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 2,
            response_text: "a1",
            prompt: "p1",
        })
        .unwrap();

    assert!(!fork.is_latest);
    let fork = fork.detail;
    assert_ne!(fork.id, id);
    let fork_history = parse_model_history(fork.model_history.as_deref().unwrap()).unwrap();
    assert_eq!(fork_history.len(), 2, "fork ends at the selected response");
    let fork_entries: Vec<serde_json::Value> =
        serde_json::from_str(&fork.display_transcript).unwrap();
    assert!(!fork_entries.iter().any(|e| e["content"] == "p2"));

    let source_after = detail(&store, &id);
    assert_eq!(
        source_before.display_transcript,
        source_after.display_transcript
    );
    assert_eq!(source_before.model_history, source_after.model_history);
}

#[test]
fn transcript_page_distinguishes_empty_from_unreadable_history() {
    let (store, id) = store_and_conversation();
    let conversation = conv(&store, &id);
    assert_eq!(
        conversation.transcript_page(Some(40), None).unwrap(),
        ("[]".into(), 0, 0, 0)
    );
    for raw in ["not json", "{}"] {
        store.persist_turn(&id, raw, None).unwrap();
        assert!(matches!(
            conversation.transcript_page(Some(40), None),
            Err(ConversationError::InvalidDisplayTranscript(_))
        ));
    }
}

#[test]
fn transcript_page_windows_entries() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);
    let (entries_json, _start, total, user_turn_total) =
        conv(&store, &id).transcript_page(Some(1), None).unwrap();
    assert_eq!(user_turn_total, 2);
    assert_eq!(total, 4);
    let entries: Vec<serde_json::Value> = serde_json::from_str(&entries_json).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["content"], "a2");
}

#[test]
fn export_projections_redact_or_expose_according_to_format() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);
    let conversation = conv(&store, &id);
    let (display_transcript, model_history) = conversation.internal_history().unwrap();
    assert!(model_history.is_some(), "internal keeps raw history");
    assert!(display_transcript.is_array());
    let text = conversation.export_transcript().unwrap();
    assert!(text.contains("p1") && text.contains("a1"));
}

#[test]
fn retry_supports_legacy_failed_turn_and_avoids_double_prefixed_errors() {
    let (store, id) = store_and_conversation();
    let legacy_transcript = serde_json::json!([
        {"role": "user", "content": "p1"},
        {"role": "assistant", "content": "a1", "blocks": []},
        {"role": "user", "content": "p2"},
        {"role": "assistant", "content": "Error: down", "blocks": [], "error": true}
    ])
    .to_string();
    let model_history =
        serde_json::to_string(&vec![Message::user("p1"), Message::assistant("a1")]).unwrap();
    store
        .persist_turn(&id, &legacy_transcript, Some(&model_history))
        .unwrap();

    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 2,
            prompt: "p2",
        })
        .unwrap();
    assert_eq!(
        parse_model_history(retried.model_history.as_deref().unwrap())
            .unwrap()
            .len(),
        2
    );
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&retried.display_transcript).unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[2]["content"], "p2");

    store.persist_turn(&id, "[]", Some("not json")).unwrap();
    let err = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 1,
            prompt: "p1",
        })
        .unwrap_err();
    assert!(matches!(err, ConversationError::InvalidModelHistory(_)));
    assert_eq!(
        err.to_string()
            .matches("Unable to read conversation history: ")
            .count(),
        1
    );

    store
        .persist_turn(&id, "not json", Some(&model_history))
        .unwrap();
    let err = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 1,
            prompt: "p1",
        })
        .unwrap_err();
    assert!(matches!(
        err,
        ConversationError::InvalidDisplayTranscript(_)
    ));
    assert_eq!(
        err.to_string()
            .matches("Unable to read conversation transcript: ")
            .count(),
        1
    );

    let valid_transcript = serde_json::json!([
        {"role": "user", "content": "p1"},
        {"role": "assistant", "content": "a1", "blocks": []}
    ])
    .to_string();
    store
        .persist_turn(&id, &valid_transcript, Some(&model_history))
        .unwrap();
    let err = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 1,
            expected_user_turns: 1,
            response_text: "a1",
            prompt: "p1",
        })
        .unwrap_err();
    assert!(matches!(err, ConversationError::TurnUnavailable));
    let err = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 1,
            response_text: "wrong text",
            prompt: "p1",
        })
        .unwrap_err();
    assert!(matches!(err, ConversationError::ResponseMismatch));
}

#[test]
fn legacy_failure_paginated_coordinate_does_not_truncate_the_wrong_model_turn() {
    let (store, id) = store_and_conversation();
    let mut transcript = Vec::new();
    let mut model = Vec::new();
    for turn in 0..5 {
        transcript.push(serde_json::json!({"role": "user", "content": format!("p{turn}")}));
        transcript.push(
            serde_json::json!({"role": "assistant", "content": format!("a{turn}"), "blocks": []}),
        );
        model.push(Message::user(format!("p{turn}")));
        model.push(Message::assistant(format!("a{turn}")));
    }
    // A pre-ADR-0017 latest failure is display-only. A tail page of ten
    // entries contains five user turns, exactly matching Model History's five
    // turns even though the failure is the sixth display turn.
    transcript.push(serde_json::json!({"role": "user", "content": "p5"}));
    transcript.push(serde_json::json!({"role": "assistant", "content": "Error: down", "blocks": [], "error": true}));
    store
        .persist_turn(
            &id,
            &serde_json::to_string(&transcript).unwrap(),
            Some(&serde_json::to_string(&model).unwrap()),
        )
        .unwrap();

    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 10,
            expected_user_turns: 6,
            prompt: "p5",
        })
        .unwrap();

    assert_eq!(
        parse_model_history(retried.model_history.as_deref().unwrap())
            .unwrap()
            .len(),
        10,
        "the display-only failure is after all five model turns, so retry must not drop turn p4"
    );
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&retried.display_transcript).unwrap();
    assert_eq!(entries.len(), 11);
    assert_eq!(entries[10]["content"], "p5");
}

#[test]
fn retry_and_fork_map_display_positions_into_the_pruned_model_suffix() {
    let (store, id) = store_and_conversation();
    let mut transcript = Vec::new();
    for turn in 0..6 {
        transcript.push(serde_json::json!({"role": "user", "content": format!("p{turn}")}));
        transcript.push(
            serde_json::json!({"role": "assistant", "content": format!("a{turn}"), "blocks": []}),
        );
    }
    // Model History has already pruned turns p0-p2; the Display Transcript
    // still shows all six turns.
    let model = vec![
        Message::user("p3"),
        Message::assistant("a3"),
        Message::user("p4"),
        Message::assistant("a4"),
        Message::user("p5"),
        Message::assistant("a5"),
    ];
    store
        .persist_turn(
            &id,
            &serde_json::to_string(&transcript).unwrap(),
            Some(&serde_json::to_string(&model).unwrap()),
        )
        .unwrap();

    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 8,
            expected_user_turns: 6,
            prompt: "p4",
        })
        .unwrap();
    assert_eq!(
        parse_model_history(retried.model_history.as_deref().unwrap())
            .unwrap()
            .len(),
        2,
        "only retained suffix turn p3 precedes p4"
    );
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(&retried.display_transcript).unwrap();
    assert_eq!(entries.len(), 9);
    assert_eq!(entries[8]["content"], "p4");

    // Restore the pruned fixture. A target before the suffix must truncate to
    // empty for retry rather than aliasing the suffix's first turn.
    store
        .persist_turn(
            &id,
            &serde_json::to_string(&transcript).unwrap(),
            Some(&serde_json::to_string(&model).unwrap()),
        )
        .unwrap();
    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 6,
            prompt: "p1",
        })
        .unwrap();
    assert!(
        parse_model_history(retried.model_history.as_deref().unwrap())
            .unwrap()
            .is_empty()
    );

    store
        .persist_turn(
            &id,
            &serde_json::to_string(&transcript).unwrap(),
            Some(&serde_json::to_string(&model).unwrap()),
        )
        .unwrap();
    let fork = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 8,
            expected_user_turns: 6,
            response_text: "a4",
            prompt: "p4",
        })
        .unwrap();
    assert!(!fork.is_latest);
    assert_eq!(
        parse_model_history(fork.detail.model_history.as_deref().unwrap())
            .unwrap()
            .len(),
        4,
        "the fork contains exactly retained turns p3 and p4"
    );
    let err = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 6,
            response_text: "a1",
            prompt: "p1",
        })
        .unwrap_err();
    assert!(
        matches!(err, ConversationError::TurnUnavailable),
        "a pruned-away fork target cannot manufacture model state"
    );
    let latest = conv(&store, &id)
        .fork(ForkTarget {
            prompt_transcript_index: 10,
            expected_user_turns: 6,
            response_text: "a5",
            prompt: "p5",
        })
        .unwrap();
    assert!(latest.is_latest);
}

#[test]
fn retrying_turn_whose_prompt_was_pruned_mid_turn_drops_orphan_tail() {
    let (store, id) = store_and_conversation();
    let mut transcript = Vec::new();
    for turn in 0..6 {
        transcript.push(serde_json::json!({"role": "user", "content": format!("p{turn}")}));
        transcript.push(
            serde_json::json!({"role": "assistant", "content": format!("a{turn}"), "blocks": []}),
        );
    }
    // Message-granular pruning cut inside turn p2: its prompt is gone, but
    // its assistant tail still precedes the first complete retained turn.
    let model = vec![
        Message::assistant("a2"),
        Message::user("p3"),
        Message::assistant("a3"),
        Message::user("p4"),
        Message::assistant("a4"),
        Message::user("p5"),
        Message::assistant("a5"),
    ];
    store
        .persist_turn(
            &id,
            &serde_json::to_string(&transcript).unwrap(),
            Some(&serde_json::to_string(&model).unwrap()),
        )
        .unwrap();

    let retried = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 4,
            expected_user_turns: 6,
            prompt: "p2",
        })
        .unwrap();

    assert!(
        parse_model_history(retried.model_history.as_deref().unwrap())
            .unwrap()
            .is_empty(),
        "the retried turn's orphaned response tail must not enter its retry context"
    );
}

#[test]
fn retry_verifies_the_prompt_anchor_without_mutating() {
    let (store, id) = store_and_conversation();
    seed_two_turns(&store, &id);
    let before = detail(&store, &id);
    let err = conv(&store, &id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 2,
            prompt: "not p2",
        })
        .unwrap_err();
    assert!(matches!(err, ConversationError::ResponseMismatch));
    let after = detail(&store, &id);
    assert_eq!(before.display_transcript, after.display_transcript);
    assert_eq!(before.model_history, after.model_history);
}

#[test]
fn operations_on_a_missing_row_error_where_the_old_code_errored() {
    let store = SessionStore::in_memory_for_test().unwrap();
    let conversation = conv(&store, "missing");
    assert!(matches!(
        conversation.transcript_page(None, None),
        Err(ConversationError::NotFound)
    ));
    assert!(matches!(
        conversation.export_debug(),
        Err(ConversationError::NotFound)
    ));
}

#[test]
fn record_success_persists_both_histories_and_activates_the_draft() {
    let (store, id) = store_and_conversation();
    assert_eq!(detail(&store, &id).status, "draft");

    let merged = conv(&store, &id)
        .record_success(&completion("answer", exchange("hi", "answer")))
        .unwrap();
    let merged = merged.expect("merged transcript returned for memory ingest");

    let detail = detail(&store, &id);
    assert_eq!(detail.status, "active", "persist_turn activates drafts");
    assert_eq!(detail.display_transcript, merged);
    let history = history(&store, &id);
    assert_eq!(history.len(), 2);

    let entries = transcript_entries(&store, &id);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["role"], "user");
    assert_eq!(entries[0]["content"], "hi");
    assert_eq!(entries[1]["content"], "answer");
}

#[test]
fn record_success_without_provider_history_writes_nothing() {
    let (store, id) = store_and_conversation();
    let mut no_history = completion("answer", vec![]);
    no_history.history = None;
    let result = conv(&store, &id).record_success(&no_history).unwrap();
    assert_eq!(result, None);
    assert_eq!(detail(&store, &id).model_history, None);
}

#[test]
fn record_success_applies_the_empty_response_fallback_to_display_only() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion("", exchange("hi", "")))
        .unwrap();
    let entries = transcript_entries(&store, &id);
    assert_eq!(entries[1]["content"], EMPTY_RESPONSE_FALLBACK);
    // The fallback never enters Model History: the persisted history is the
    // verbatim provider history.
    let history = history(&store, &id);
    match &history[1] {
        Message::Assistant(message) => {
            let empty = message
                .content
                .iter()
                .any(|c| matches!(c, AssistantContent::Text(t) if t.text.is_empty()));
            assert!(
                empty,
                "the assistant entry is the verbatim empty provider response"
            );
        }
        other => panic!("expected assistant message, got {other:?}"),
    }
}

#[test]
fn record_success_merges_across_turns_preserving_failed_rows() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion(
            "first answer",
            exchange("first", "first answer"),
        ))
        .unwrap();
    conv(&store, &id)
        .record_failure(FailedTurn {
            display_prompt: "second",
            model_prompt: "second",
            error: &llm_error(),
        })
        .unwrap();
    conv(&store, &id)
        .record_success(&completion(
            "third answer",
            vec![
                Message::user("first"),
                Message::assistant("first answer"),
                Message::user("second"),
                Message::user("third"),
                Message::assistant("third answer"),
            ],
        ))
        .unwrap();

    let entries = transcript_entries(&store, &id);
    let user_contents: Vec<&str> = entries
        .iter()
        .filter(|e| e["role"] == "user")
        .map(|e| e["content"].as_str().unwrap())
        .collect();
    assert_eq!(user_contents, vec!["first", "second", "third"]);
    let failure = entries.iter().find(|e| e["error"] == true);
    assert!(failure.is_some(), "failed turn row survives the merge");
}

#[test]
fn record_failure_appends_prompt_only_to_model_history() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion("answer", exchange("first", "answer")))
        .unwrap();
    conv(&store, &id)
        .record_failure(FailedTurn {
            display_prompt: "shown prompt",
            model_prompt: "effective prompt",
            error: &llm_error(),
        })
        .unwrap();

    let history = history(&store, &id);
    assert_eq!(history.len(), 3, "only the effective prompt is appended");
    match &history[2] {
        Message::User { content } => {
            let text = content.iter().find_map(|c| match c {
                UserContent::Text(t) => Some(t.text.clone()),
                _ => None,
            });
            assert_eq!(text.as_deref(), Some("effective prompt"));
        }
        other => panic!("expected user message, got {other:?}"),
    }

    let entries = transcript_entries(&store, &id);
    let last_user = entries.iter().rfind(|e| e["role"] == "user").unwrap();
    assert_eq!(last_user["content"], "shown prompt");
    let failure = entries.iter().last().unwrap();
    assert_eq!(failure["role"], "assistant");
    assert_eq!(failure["error"], true);
    assert_eq!(failure["prompt_in_model_history"], true);
}

#[test]
fn record_failure_with_malformed_persisted_history_leaves_it_unchanged() {
    let (store, id) = store_and_conversation();
    store
        .persist_turn(&id, "[]", Some("this is not json"))
        .unwrap();
    conv(&store, &id)
        .record_failure(FailedTurn {
            display_prompt: "p",
            model_prompt: "p",
            error: &llm_error(),
        })
        .unwrap();

    let detail = detail(&store, &id);
    assert_eq!(
        detail.model_history.as_deref(),
        Some("this is not json"),
        "malformed history is left byte-for-byte unchanged"
    );
    let entries = transcript_entries(&store, &id);
    let failure = entries
        .iter()
        .find(|e| e["error"] == true)
        .expect("failure row present");
    assert_eq!(
        failure["prompt_in_model_history"], false,
        "row is display-only"
    );
}

#[test]
fn record_failure_on_a_missing_row_is_a_noop() {
    let store = SessionStore::in_memory_for_test().unwrap();
    conv(&store, "no-such-session")
        .record_failure(FailedTurn {
            display_prompt: "p",
            model_prompt: "p",
            error: &llm_error(),
        })
        .unwrap();
}

#[test]
fn continuation_reads_migrates_and_prunes_without_writing_back() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion("answer", exchange("hi", "answer")))
        .unwrap();
    let before = detail(&store, &id).model_history.clone();
    let continuation = conv(&store, &id).continuation();
    assert_eq!(continuation.len(), 2);
    assert_eq!(
        detail(&store, &id).model_history,
        before,
        "reading the continuation never writes"
    );
}

#[test]
fn continuation_is_empty_for_missing_or_malformed_history() {
    let store = SessionStore::in_memory_for_test().unwrap();
    assert!(conv(&store, "missing").continuation().is_empty());
    let record = store.create_session("t", "p", "m", None).unwrap();
    assert!(conv(&store, &record.id).continuation().is_empty());
    store
        .persist_turn(&record.id, "[]", Some("garbage"))
        .unwrap();
    assert!(conv(&store, &record.id).continuation().is_empty());
}

#[test]
fn skill_harvest_entries_expose_user_text_and_tool_names() {
    let (store, id) = store_and_conversation();
    conv(&store, &id)
        .record_success(&completion("a1", exchange("/skill do a thing", "a1")))
        .unwrap();
    let entries = conv(&store, &id).skill_harvest_entries().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0],
        SkillHarvestEntry::User {
            content: "/skill do a thing".to_string()
        }
    );
    assert!(matches!(entries[1], SkillHarvestEntry::Assistant { .. }));
}

#[test]
fn acp_record_turn_success_retry_and_fork_work_without_model_history() {
    let store = SessionStore::in_memory_for_test().unwrap();
    let s = store
        .create_session("Droid", "factory_droid", "claude-opus-5-5", None)
        .unwrap();

    let acp_completion = |reply: &str, sid: &str| StreamCompletionResult {
        full_response: reply.to_string(),
        history: None,
        source_edit_succeeded: false,
        prompt_tokens: 1,
        response_tokens: 1,
        tool_calls: 1,
        acp_session_id: Some(sid.to_string()),
        acp_turn_blocks: Some(vec![
            serde_json::json!({"kind": "tool", "id": "t1", "name": "read_file", "arguments": {}, "status": "completed"}),
            serde_json::json!({"kind": "text", "id": "text-0", "text": reply}),
        ]),
    };

    conv(&store, &s.id)
        .record_turn_success(
            Some("first question"),
            &acp_completion("first answer", "acp-1"),
        )
        .unwrap();
    conv(&store, &s.id)
        .record_turn_success(
            Some("second question"),
            &acp_completion("second answer", "acp-1"),
        )
        .unwrap();

    let after = detail(&store, &s.id);
    assert_eq!(after.acp_session_id.as_deref(), Some("acp-1"));
    assert!(after.model_history.is_none());
    let harvested = conv(&store, &s.id).skill_harvest_entries().unwrap();
    assert_eq!(harvested.len(), 4);

    let forked = conv(&store, &s.id)
        .fork(ForkTarget {
            prompt_transcript_index: 0,
            expected_user_turns: 2,
            response_text: "first answer",
            prompt: "first question",
        })
        .unwrap();
    assert!(!forked.is_latest);
    let forked = forked.detail;
    assert!(forked.model_history.is_none());
    assert!(forked.acp_session_id.is_none());
    assert_eq!(transcript_entries(&store, &forked.id).len(), 2);

    let latest_fork = conv(&store, &s.id)
        .fork(ForkTarget {
            prompt_transcript_index: 2,
            expected_user_turns: 2,
            response_text: "second answer",
            prompt: "second question",
        })
        .unwrap();
    assert!(latest_fork.is_latest);

    let err = conv(&store, &s.id)
        .retry(RetryTarget {
            prompt_transcript_index: 0,
            prompt: "first question",
            expected_user_turns: 2,
        })
        .unwrap_err();
    assert!(matches!(
        err,
        ConversationError::MidThreadAcpRetryUnsupported
    ));

    let retried = conv(&store, &s.id)
        .retry(RetryTarget {
            prompt_transcript_index: 2,
            prompt: "second question",
            expected_user_turns: 2,
        })
        .unwrap();
    assert!(retried.acp_session_id.is_none());
    assert!(retried.model_history.is_none());
    let retried_entries = transcript_entries(&store, &s.id);
    assert_eq!(retried_entries.len(), 3);
    assert_eq!(retried_entries[2]["content"], "second question");

    // Re-running the retried turn must not duplicate the trailing user entry.
    conv(&store, &s.id)
        .record_turn_success(
            Some("second question"),
            &acp_completion("better answer", "acp-2"),
        )
        .unwrap();
    let final_entries = transcript_entries(&store, &s.id);
    assert_eq!(final_entries.len(), 4);
    assert_eq!(final_entries[3]["content"], "better answer");
    assert_eq!(
        detail(&store, &s.id).acp_session_id.as_deref(),
        Some("acp-2")
    );
}
