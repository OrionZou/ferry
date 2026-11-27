use enum_iterator::Sequence;
use i18n::Locale;
use serde::{Deserialize, Serialize};
use warp_core::settings::macros::define_settings_group;
use warp_core::settings::{SupportedPlatforms, SyncToCloud};

/// The language the UI is displayed in.
#[derive(
    Default,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Serialize,
    Deserialize,
    Sequence,
    schemars::JsonSchema,
    settings_value::SettingsValue,
)]
#[schemars(
    description = "The language the UI is displayed in.",
    rename_all = "snake_case"
)]
pub enum Language {
    /// Follow the operating system's preferred languages.
    #[default]
    #[schemars(description = "Follow the system language")]
    System,
    #[schemars(description = "English")]
    English,
    #[schemars(description = "Simplified Chinese")]
    SimplifiedChinese,
}

impl Language {
    /// The locale this choice resolves to on this machine.
    pub fn locale(self) -> Locale {
        match self {
            Language::System => Locale::from_system(),
            Language::English => Locale::English,
            Language::SimplifiedChinese => Locale::SimplifiedChinese,
        }
    }

    /// The label shown for this choice in the language picker.
    ///
    /// Specific languages are named in their own language, so that the picker is usable no
    /// matter which language is currently active.
    pub fn display_name(self) -> &'static str {
        match self {
            Language::System => i18n::tr("System default"),
            Language::English => Locale::English.native_name(),
            Language::SimplifiedChinese => Locale::SimplifiedChinese.native_name(),
        }
    }
}

define_settings_group!(LanguageSettings, settings: [
    language: LanguageState {
        type: Language,
        default: Language::System,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Never,
        private: false,
        storage_key: "Language",
        toml_path: "appearance.language",
        description: "The language the UI is displayed in.",
    },
]);
