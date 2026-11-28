use super::SuggestionType;

#[test]
fn suggestion_type_round_trips_shell_commands() {
    assert_eq!(
        SuggestionType::from_str(SuggestionType::ShellCommand.as_str()),
        Some(SuggestionType::ShellCommand)
    );
}

/// Older builds also stored ignored AI query suggestions. Those rows have no type in this build
/// and are skipped when the ignored suggestions are loaded.
#[test]
fn suggestion_type_skips_rows_from_removed_ai_query_suggestions() {
    assert_eq!(SuggestionType::from_str("ai_query"), None);
}
