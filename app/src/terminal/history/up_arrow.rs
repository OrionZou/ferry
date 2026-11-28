use std::collections::HashSet;

use warpui::{AppContext, SingletonEntity};

use super::{History, HistoryEntry};
use crate::input_suggestions::cmp_history_entries;
use crate::suggestions::ignored_suggestions_model::{IgnoredSuggestionsModel, SuggestionType};
use crate::terminal::model::session::SessionId;

fn sort_and_dedupe_suggestions(
    mut suggestions: Vec<&HistoryEntry>,
    session_id: Option<SessionId>,
) -> Vec<&HistoryEntry> {
    suggestions.sort_by(|a, b| cmp_history_entries(a, b, session_id));

    // Deduplicate commands: keep the latest occurrence.
    let mut seen_commands: HashSet<&str> = HashSet::new();
    let mut skip_indices: HashSet<usize> = HashSet::new();
    for (idx, suggestion) in suggestions.iter().enumerate().rev() {
        let text = suggestion.command.as_str();
        if seen_commands.contains(text) {
            skip_indices.insert(idx);
        } else {
            seen_commands.insert(text);
        }
    }

    suggestions
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| !skip_indices.contains(idx))
        .map(|(_, suggestion)| suggestion)
        .collect()
}

impl History {
    /// Returns the command history shown when pressing up-arrow in the input for the given
    /// session, oldest first.
    ///
    /// Commands recorded as agent-executed by older builds are excluded.
    pub(crate) fn up_arrow_suggestions<'a>(
        &'a self,
        session_id: Option<SessionId>,
        app: &'a AppContext,
    ) -> Vec<&'a HistoryEntry> {
        let ignored_suggestions = IgnoredSuggestionsModel::handle(app).as_ref(app);

        let commands = session_id
            .and_then(|session_id| self.commands(session_id))
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| {
                !ignored_suggestions.is_ignored(&entry.command, SuggestionType::ShellCommand)
            })
            .collect();

        sort_and_dedupe_suggestions(commands, session_id)
    }
}
