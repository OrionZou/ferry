use onboarding::{SelectedSettings, UICustomizationSettings};
use settings::Setting as _;
use warp_core::features::FeatureFlag;
use warpui::{AppContext, SingletonEntity as _};

use crate::report_if_error;
use crate::workspace::tab_settings::TabSettings;

/// Applies the settings the user chose during onboarding.
pub fn apply_onboarding_settings(selected_settings: &SelectedSettings, app: &mut AppContext) {
    apply_ui_customization_settings(&selected_settings.ui_customization, app);
}

/// Applies the explicit UI customization settings chosen during the
/// "Customize your UI" onboarding slide.
fn apply_ui_customization_settings(ui: &UICustomizationSettings, app: &mut AppContext) {
    // Customize UI slide should only exist with this flag enabled.
    if !FeatureFlag::OpenWarpNewSettingsModes.is_enabled() {
        return;
    }
    TabSettings::handle(app).update(app, |settings, ctx| {
        report_if_error!(settings
            .use_vertical_tabs
            .set_value(ui.use_vertical_tabs, ctx));
        report_if_error!(settings
            .show_code_review_button
            .set_value(ui.show_code_review_button, ctx));
    });
}
