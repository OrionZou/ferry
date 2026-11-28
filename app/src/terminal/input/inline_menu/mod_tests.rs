use std::collections::HashMap;

use serde_json::json;
use settings_value::SettingsValue;

use super::{InlineMenuCustomContentHeights, InlineMenuType};

fn heights(entries: &[(InlineMenuType, f32)]) -> InlineMenuCustomContentHeights {
    InlineMenuCustomContentHeights(entries.iter().copied().collect::<HashMap<_, _>>())
}

#[test]
fn custom_content_heights_serde_round_trips() {
    let saved = heights(&[
        (InlineMenuType::SlashCommands, 120.),
        (InlineMenuType::InlineHistoryMenu, 240.),
    ]);
    let stored = serde_json::to_string(&saved).unwrap();
    assert_eq!(
        serde_json::from_str::<InlineMenuCustomContentHeights>(&stored).unwrap(),
        saved
    );
}

/// A map saved by an older build can name menus that no longer exist (e.g. the model selector
/// or conversation menus). Those entries are dropped; the rest of the map is kept.
#[test]
fn custom_content_heights_serde_skips_removed_menu_types() {
    let stored = r#"{"ModelSelector":300.0,"SlashCommands":120.0,"ConversationMenu":90.0}"#;
    assert_eq!(
        serde_json::from_str::<InlineMenuCustomContentHeights>(stored).unwrap(),
        heights(&[(InlineMenuType::SlashCommands, 120.)])
    );
}

#[test]
fn custom_content_heights_file_value_skips_removed_menu_types() {
    let stored = json!({
        "model_selector": 300.0,
        "inline_history_menu": 240.0,
        "conversation_menu": 90.0,
    });
    assert_eq!(
        InlineMenuCustomContentHeights::from_file_value(&stored),
        Some(heights(&[(InlineMenuType::InlineHistoryMenu, 240.)]))
    );

    let saved = heights(&[(InlineMenuType::SlashCommands, 120.)]);
    assert_eq!(
        InlineMenuCustomContentHeights::from_file_value(&saved.to_file_value()),
        Some(saved)
    );
}
