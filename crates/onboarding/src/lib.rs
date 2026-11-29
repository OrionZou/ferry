// Onboarding library crate

mod model;
mod onboarding_view;
pub mod slides;
pub mod telemetry;

cfg_if::cfg_if! {
    if #[cfg(feature = "bin")] {
        mod telemetry_provider;
        pub use telemetry_provider::MockTelemetryContextProvider;
    }
}

pub mod components;

pub use model::{SelectedSettings, UICustomizationSettings};
pub use onboarding_view::{OnboardingAction, OnboardingView, OnboardingViewEvent};
pub use telemetry::OnboardingEvent;

pub fn init(app: &mut warpui_core::AppContext) {
    onboarding_view::init(app);
}
