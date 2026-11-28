//! Generic inline menu view for rendering search results with selection and navigation.
mod message_bar;
mod message_provider;
mod model;
pub(crate) mod positioning;
pub mod styles;
mod view;

use std::collections::HashMap;

pub use message_bar::{InlineMenuMessageArgs, InlineMenuMessageBarArgs};
pub use message_provider::{default_navigation_message_items, InlineMenuMessageProvider};
pub use model::{InlineMenuModel, InlineMenuModelEvent};
pub use positioning::InlineMenuPositioner;
use serde::de::value::StrDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use settings_value::SettingsValue;
pub use view::{
    DetailsRenderConfig, InlineMenuAction, InlineMenuClickBehavior, InlineMenuEvent,
    InlineMenuHeaderConfig, InlineMenuRowAction, InlineMenuView, QueryResultRendererExt,
};

use super::InputSuggestionsMode;

/// Identifies a specific inline menu type.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    settings_value::SettingsValue,
)]
#[schemars(
    description = "Identifies a specific inline menu.",
    rename_all = "snake_case"
)]
pub enum InlineMenuType {
    SlashCommands,
    InlineHistoryMenu,
    IndexedReposMenu,
}

/// Custom content heights of the inline menus, as set by drag-to-resize.
///
/// This is persisted. A map saved by an older build can contain menu types that no longer
/// exist; those entries are skipped on load so the heights of the remaining menus are kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct InlineMenuCustomContentHeights(pub HashMap<InlineMenuType, f32>);

impl<'de> Deserialize<'de> for InlineMenuCustomContentHeights {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stored = HashMap::<String, f32>::deserialize(deserializer)?;
        Ok(Self(
            stored
                .into_iter()
                .filter_map(|(menu_type, height)| {
                    let deserializer: StrDeserializer<'_, D::Error> =
                        StrDeserializer::new(&menu_type);
                    let menu_type = InlineMenuType::deserialize(deserializer).ok()?;
                    Some((menu_type, height))
                })
                .collect(),
        ))
    }
}

impl SettingsValue for InlineMenuCustomContentHeights {
    fn to_file_value(&self) -> Value {
        self.0.to_file_value()
    }

    fn from_file_value(value: &Value) -> Option<Self> {
        let stored = value.as_object()?;
        let mut heights = HashMap::new();
        for (menu_type, height) in stored {
            let Some(menu_type) =
                InlineMenuType::from_file_value(&Value::String(menu_type.clone()))
            else {
                continue;
            };
            heights.insert(menu_type, f32::from_file_value(height)?);
        }
        Some(Self(heights))
    }
}

impl InlineMenuType {
    fn display_label(&self) -> &'static str {
        match self {
            InlineMenuType::SlashCommands => "/Commands",
            InlineMenuType::InlineHistoryMenu => "History",
            InlineMenuType::IndexedReposMenu => "/Repos",
        }
    }

    pub(crate) fn from_suggestions_mode(mode: &InputSuggestionsMode) -> Option<Self> {
        match mode {
            InputSuggestionsMode::SlashCommands => Some(InlineMenuType::SlashCommands),
            InputSuggestionsMode::InlineHistoryMenu => Some(InlineMenuType::InlineHistoryMenu),
            InputSuggestionsMode::IndexedReposMenu => Some(InlineMenuType::IndexedReposMenu),
            InputSuggestionsMode::Closed
            | InputSuggestionsMode::HistoryUp { .. }
            | InputSuggestionsMode::CompletionSuggestions { .. }
            | InputSuggestionsMode::StaticWorkflowEnumSuggestions { .. }
            | InputSuggestionsMode::DynamicWorkflowEnumSuggestions { .. } => None,
        }
    }
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
