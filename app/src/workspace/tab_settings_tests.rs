use serde_json::json;
use settings::Setting;
use warpui::{App, SingletonEntity};

use super::*;
use crate::test_util::settings::initialize_settings_for_tests;
use crate::workspace::header_toolbar_item::HeaderToolbarItemKind;

#[test]
fn use_latest_user_prompt_as_conversation_title_in_tab_names_defaults_to_false() {
    App::test((), |mut app| async move {
        initialize_settings_for_tests(&mut app);

        TabSettings::handle(&app).read(&app, |settings, _ctx| {
            assert!(!*settings.use_latest_user_prompt_as_conversation_title_in_tab_names);
        });
    });
}

#[test]
fn use_latest_user_prompt_as_conversation_title_in_tab_names_uses_vertical_tabs_path() {
    assert_eq!(
        UseLatestUserPromptAsConversationTitleInTabNames::toml_path(),
        Some("appearance.vertical_tabs.use_latest_prompt_as_title")
    );
    assert_eq!(
        UseLatestUserPromptAsConversationTitleInTabNames::hierarchy(),
        Some("appearance.vertical_tabs")
    );
    assert_eq!(
        UseLatestUserPromptAsConversationTitleInTabNames::toml_key(),
        "use_latest_prompt_as_title"
    );
}

#[test]
fn show_vertical_tab_panel_in_restored_windows_defaults_to_false() {
    App::test((), |mut app| async move {
        initialize_settings_for_tests(&mut app);

        TabSettings::handle(&app).read(&app, |settings, _ctx| {
            assert!(!*settings.show_vertical_tab_panel_in_restored_windows);
        });
    });
}

#[test]
fn show_vertical_tab_panel_in_restored_windows_uses_vertical_tabs_path() {
    assert_eq!(
        ShowVerticalTabPanelInRestoredWindows::toml_path(),
        Some("appearance.vertical_tabs.show_panel_in_restored_windows")
    );
    assert_eq!(
        ShowVerticalTabPanelInRestoredWindows::hierarchy(),
        Some("appearance.vertical_tabs")
    );
    assert_eq!(
        ShowVerticalTabPanelInRestoredWindows::toml_key(),
        "show_panel_in_restored_windows"
    );
}

#[test]
fn hide_title_bar_search_bar_in_vertical_tabs_defaults_to_false() {
    App::test((), |mut app| async move {
        initialize_settings_for_tests(&mut app);

        TabSettings::handle(&app).read(&app, |settings, _ctx| {
            assert!(!*settings.hide_title_bar_search_bar_in_vertical_tabs);
        });
    });
}

#[test]
fn hide_title_bar_search_bar_in_vertical_tabs_uses_vertical_tabs_path() {
    assert_eq!(
        HideTitleBarSearchBarInVerticalTabs::toml_path(),
        Some("appearance.vertical_tabs.hide_title_bar_search_bar")
    );
    assert_eq!(
        HideTitleBarSearchBarInVerticalTabs::hierarchy(),
        Some("appearance.vertical_tabs")
    );
    assert_eq!(
        HideTitleBarSearchBarInVerticalTabs::toml_key(),
        "hide_title_bar_search_bar"
    );
}

#[test]
fn header_toolbar_chip_selection_default_contains_code_review() {
    let config = HeaderToolbarChipSelection::Default;
    assert!(config.contains_item(&HeaderToolbarItemKind::CodeReview));
}

#[test]
fn header_toolbar_chip_selection_custom_without_code_review_reports_absent() {
    let config = HeaderToolbarChipSelection::Custom {
        left: vec![HeaderToolbarItemKind::TabsPanel],
        right: vec![],
    };
    assert!(!config.contains_item(&HeaderToolbarItemKind::CodeReview));
    assert!(config.contains_item(&HeaderToolbarItemKind::TabsPanel));
}

#[test]
fn header_toolbar_chip_selection_file_value_round_trips() {
    let config = HeaderToolbarChipSelection::Custom {
        left: vec![HeaderToolbarItemKind::TabsPanel],
        right: vec![HeaderToolbarItemKind::CodeReview],
    };
    let file_value = config.to_file_value();
    assert_eq!(
        file_value,
        json!({"custom": {"left": ["tabs_panel"], "right": ["code_review"]}})
    );
    assert_eq!(
        HeaderToolbarChipSelection::from_file_value(&file_value),
        Some(config)
    );

    let default_value = HeaderToolbarChipSelection::Default.to_file_value();
    assert_eq!(default_value, json!("default"));
    assert_eq!(
        HeaderToolbarChipSelection::from_file_value(&default_value),
        Some(HeaderToolbarChipSelection::Default)
    );
}

/// Toolbar configurations saved by older builds may still list the removed tools panel,
/// agent management and notifications items. They are dropped; the rest of the saved
/// configuration is kept.
#[test]
fn header_toolbar_chip_selection_drops_removed_items_from_settings_file() {
    let saved = json!({
        "custom": {
            "left": ["tools_panel", "tabs_panel", "agent_management"],
            "right": ["notifications_mailbox", "code_review"],
        }
    });
    assert_eq!(
        HeaderToolbarChipSelection::from_file_value(&saved),
        Some(HeaderToolbarChipSelection::Custom {
            left: vec![HeaderToolbarItemKind::TabsPanel],
            right: vec![HeaderToolbarItemKind::CodeReview],
        })
    );
}

#[test]
fn header_toolbar_chip_selection_drops_removed_items_from_serialized_json() {
    let saved = json!({
        "Custom": {
            "left": ["ToolsPanel", "AgentManagement", "CodeReview"],
            "right": ["NotificationsMailbox", "TabsPanel"],
        }
    });
    assert_eq!(
        serde_json::from_value::<HeaderToolbarChipSelection>(saved).unwrap(),
        HeaderToolbarChipSelection::Custom {
            left: vec![HeaderToolbarItemKind::CodeReview],
            right: vec![HeaderToolbarItemKind::TabsPanel],
        }
    );
}

#[test]
fn header_toolbar_chip_selection_custom_with_code_review_on_left_reports_present() {
    let config = HeaderToolbarChipSelection::Custom {
        left: vec![HeaderToolbarItemKind::CodeReview],
        right: vec![],
    };
    assert!(config.contains_item(&HeaderToolbarItemKind::CodeReview));
}

#[test]
fn header_toolbar_chip_selection_custom_empty_reports_all_absent() {
    let config = HeaderToolbarChipSelection::Custom {
        left: vec![],
        right: vec![],
    };
    for item in HeaderToolbarItemKind::all_items() {
        assert!(!config.contains_item(&item));
    }
}
