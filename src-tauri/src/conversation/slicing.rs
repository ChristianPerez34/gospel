use super::interface::ConversationError;
use super::transcript::{
    is_terminal_failure_entry, transcript_entry_flag, transcript_entry_role,
    PROMPT_IN_MODEL_HISTORY,
};
use crate::conversation::parse_model_history;
use rig::completion::message::{AssistantContent, Message, UserContent};

fn parse_history(raw_history: Option<&str>) -> Result<Vec<Message>, ConversationError> {
    parse_model_history(raw_history.unwrap_or("[]"))
        .map_err(|error| ConversationError::InvalidModelHistory(error.to_string()))
}

/// Indices of messages that open a user turn: a User message containing text.
/// Tool-result messages have the user role too, but must not count as new
/// prompts.
fn turn_starts(history: &[Message]) -> Vec<usize> {
    history
        .iter()
        .enumerate()
        .filter_map(|(index, message)| match message {
            Message::User { content }
                if content
                    .iter()
                    .any(|item| matches!(item, UserContent::Text(_))) =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect()
}

/// A user prompt resolved in the Display Transcript. The display coordinate
/// is an absolute transcript-entry index; `persisted_turn_position` is its
/// positional coordinate in the subsequence of turns ADR-0017 says Model
/// History can contain (completed turns and failures flagged as persisted).
#[derive(Debug, Clone, Copy)]
pub(crate) struct DisplayPromptResolution {
    pub(crate) entry_index: usize,
    pub(crate) persisted_turn_position: usize,
    pub(crate) persisted_turns: usize,
    pub(crate) target_in_model_history: bool,
    pub(crate) is_latest_user_turn: bool,
}

/// Resolve and verify an absolute display-transcript prompt coordinate. The
/// expected user-turn count is the full transcript's count, so a paginated or
/// otherwise changed view fails closed as stale instead of reinterpreting a
/// position in a different conversation.
pub(crate) fn resolve_display_prompt(
    raw_transcript: &str,
    prompt_entry_index: usize,
    prompt: &str,
    expected_user_turns: usize,
) -> Result<DisplayPromptResolution, ConversationError> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(raw_transcript)
        .map_err(|error| ConversationError::InvalidDisplayTranscript(error.to_string()))?;
    let user_positions: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            (transcript_entry_role(entry) == Some("user")).then_some(index)
        })
        .collect();
    if user_positions.len() != expected_user_turns {
        return Err(ConversationError::Stale);
    }
    let entry = entries
        .get(prompt_entry_index)
        .ok_or(ConversationError::TurnUnavailable)?;
    if transcript_entry_role(entry) != Some("user") {
        return Err(ConversationError::TurnUnavailable);
    }
    if entry.get("content").and_then(|content| content.as_str()) != Some(prompt) {
        return Err(ConversationError::ResponseMismatch);
    }
    let target_turn = user_positions
        .iter()
        .position(|index| *index == prompt_entry_index)
        .ok_or(ConversationError::TurnUnavailable)?;

    // A trailing bare user entry is a pending retry: it is visible but has
    // not re-entered Model History yet. All other non-failure turns persisted
    // their prompt; failure rows defer to the ADR-0017 flag.
    let has_trailing_pending = entries
        .last()
        .is_some_and(|entry| transcript_entry_role(entry) == Some("user"));
    let settled_turns = user_positions
        .len()
        .saturating_sub(usize::from(has_trailing_pending));
    let mut persisted_turn_position = 0;
    let mut persisted_turns = 0;
    let mut target_in_model_history = false;
    for turn in 0..settled_turns {
        let start = user_positions[turn];
        let end = user_positions
            .get(turn + 1)
            .copied()
            .unwrap_or(entries.len());
        let failure = entries[start..end]
            .iter()
            .find(|entry| is_terminal_failure_entry(entry));
        let persisted = match failure {
            Some(failure) => transcript_entry_flag(failure, PROMPT_IN_MODEL_HISTORY),
            None => true,
        };
        if persisted {
            if turn == target_turn {
                target_in_model_history = true;
            }
            if turn < target_turn {
                persisted_turn_position += 1;
            }
            persisted_turns += 1;
        }
    }

    Ok(DisplayPromptResolution {
        entry_index: prompt_entry_index,
        persisted_turn_position,
        persisted_turns,
        target_in_model_history,
        is_latest_user_turn: target_turn + 1 == user_positions.len(),
    })
}

fn model_turn_count(raw_history: Option<&str>) -> Result<usize, ConversationError> {
    Ok(turn_starts(&parse_history(raw_history)?).len())
}

/// Map a display-resolved retry target onto the current, possibly pruned,
/// Model History suffix. Display-only failures use the insertion position of
/// their missing prompt. A target before the retained suffix truncates to
/// empty rather than being mistaken for the suffix's first turn.
pub(crate) fn retry_model_turn_index(
    raw_history: Option<&str>,
    resolution: DisplayPromptResolution,
) -> Result<usize, ConversationError> {
    let actual_turns = model_turn_count(raw_history)?;
    if actual_turns > resolution.persisted_turns {
        return Err(ConversationError::TurnUnavailable);
    }
    let pruned_turns = resolution.persisted_turns - actual_turns;
    let position = resolution
        .persisted_turn_position
        .saturating_sub(pruned_turns);
    if resolution.persisted_turn_position < pruned_turns {
        return Ok(0);
    }
    if position > actual_turns || (resolution.target_in_model_history && position == actual_turns) {
        return Err(ConversationError::TurnUnavailable);
    }
    Ok(position)
}

/// Map a display-resolved fork target onto the current Model History suffix.
/// Unlike retry, fork cannot manufacture provider-native state for a turn
/// that was display-only or already pruned.
pub(crate) fn fork_model_turn_index(
    raw_history: Option<&str>,
    resolution: DisplayPromptResolution,
) -> Result<usize, ConversationError> {
    if !resolution.target_in_model_history {
        return Err(ConversationError::TurnUnavailable);
    }
    let actual_turns = model_turn_count(raw_history)?;
    if actual_turns > resolution.persisted_turns {
        return Err(ConversationError::TurnUnavailable);
    }
    let pruned_turns = resolution.persisted_turns - actual_turns;
    if resolution.persisted_turn_position < pruned_turns {
        return Err(ConversationError::TurnUnavailable);
    }
    let position = resolution.persisted_turn_position - pruned_turns;
    if position >= actual_turns {
        return Err(ConversationError::TurnUnavailable);
    }
    Ok(position)
}

/// Keep complete user turns, including their tool calls/results.
pub(crate) fn history_before_turn(
    raw_history: Option<&str>,
    turn_index: usize,
) -> Result<Vec<Message>, ConversationError> {
    let history = parse_history(raw_history)?;
    let starts = turn_starts(&history);
    if turn_index > starts.len() {
        return Err(ConversationError::TurnUnavailable);
    }
    // A pruned suffix can begin inside a turn. Messages before the first
    // complete retained prompt belong to that pruned-away turn, so they must
    // never become context for retrying it (or any later turn).
    let start = starts.first().copied().unwrap_or(history.len());
    let end = starts.get(turn_index).copied().unwrap_or(history.len());
    Ok(history[start..end].to_vec())
}

/// Transcript prefix through the user entry at an absolute transcript index.
/// A retried prompt stays visible while its replacement runs, so a failed or
/// abandoned retry does not silently drop it from the user's record.
pub(crate) fn transcript_through_prompt(
    raw_transcript: &str,
    prompt_entry_index: usize,
    prompt: &str,
) -> Result<String, ConversationError> {
    let mut entries: Vec<serde_json::Value> = serde_json::from_str(raw_transcript)
        .map_err(|error| ConversationError::InvalidDisplayTranscript(error.to_string()))?;
    let entry = entries
        .get(prompt_entry_index)
        .ok_or(ConversationError::TurnUnavailable)?;
    if transcript_entry_role(entry) != Some("user") {
        return Err(ConversationError::TurnUnavailable);
    }
    if entry.get("content").and_then(|content| content.as_str()) != Some(prompt) {
        return Err(ConversationError::ResponseMismatch);
    }
    entries.truncate(prompt_entry_index + 1);
    serde_json::to_string(&entries)
        .map_err(|error| ConversationError::UnwriteableDisplayTranscript(error.to_string()))
}

/// Transcript prefix through the assistant response to the user entry at an
/// absolute transcript index. A fork ends at the selected response, so its
/// transcript keeps everything the user saw before it — including turns
/// pruned from Model History — and nothing after it.
pub(crate) fn transcript_through_response(
    raw_transcript: &str,
    prompt_entry_index: usize,
    response: &str,
) -> Result<String, ConversationError> {
    let mut entries: Vec<serde_json::Value> = serde_json::from_str(raw_transcript)
        .map_err(|error| ConversationError::InvalidDisplayTranscript(error.to_string()))?;
    if entries
        .get(prompt_entry_index)
        .is_none_or(|entry| transcript_entry_role(entry) != Some("user"))
    {
        return Err(ConversationError::TurnUnavailable);
    }
    let turn_start = prompt_entry_index;
    let turn_end = entries[turn_start + 1..]
        .iter()
        .position(|entry| entry.get("role").and_then(|role| role.as_str()) == Some("user"))
        .map(|offset| turn_start + 1 + offset)
        .unwrap_or(entries.len());
    let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let target = normalize(response);
    let mut accumulated = String::new();
    for index in turn_start + 1..turn_end {
        let entry = &entries[index];
        if entry.get("role").and_then(|role| role.as_str()) != Some("assistant") {
            continue;
        }
        let text = entry.get("content").and_then(|c| c.as_str()).unwrap_or("");
        accumulated.push_str(text);
        if normalize(text) == target || normalize(&accumulated) == target {
            entries.truncate(index + 1);
            return serde_json::to_string(&entries).map_err(|error| {
                ConversationError::UnwriteableDisplayTranscript(error.to_string())
            });
        }
    }
    Err(ConversationError::ResponseMismatch)
}

pub(crate) fn history_through_response(
    raw_history: Option<&str>,
    turn_index: usize,
    response: &str,
) -> Result<Vec<Message>, ConversationError> {
    let history = parse_history(raw_history)?;
    let starts = turn_starts(&history);
    if turn_index + 1 > starts.len() {
        return Err(ConversationError::TurnUnavailable);
    }
    let start = starts[turn_index];
    let end_bound = starts.get(turn_index + 1).copied().unwrap_or(history.len());
    let mut history = history[..end_bound].to_vec();
    let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let target = normalize(response);
    let mut accumulated = String::new();
    for index in start..history.len() {
        let Message::Assistant(message) = &history[index] else {
            continue;
        };
        if !message.content.iter().any(|item| {
            matches!(
                item,
                AssistantContent::Text(_) | AssistantContent::ToolCall(_)
            )
        }) {
            continue;
        }
        let text = message
            .content
            .iter()
            .filter_map(|item| match item {
                AssistantContent::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        // Match useChatStream's joinTextBlocks and persisted transcript text.
        accumulated.push_str(&text);
        if normalize(&text) == target || normalize(&accumulated) == target {
            // Retain results of this assistant's tool calls, but no later
            // assistant response. This also supports transcripts loaded from
            // disk, where tool iterations can appear as separate agent rows.
            let end = (index + 1..history.len())
                .find(|&next| matches!(history[next], Message::Assistant(_)))
                .unwrap_or(history.len());
            history.truncate(end);
            return Ok(history);
        }
    }
    Err(ConversationError::ResponseMismatch)
}
