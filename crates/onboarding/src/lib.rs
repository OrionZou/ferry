// Onboarding library crate

pub mod callout;
mod model;
mod onboarding_view;
pub mod slides;
pub mod telemetry;

/// The user's intention selected during onboarding slides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingIntention {
    Terminal,
    AgentDrivenDevelopment,
}

impl std::fmt::Display for OnboardingIntention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OnboardingIntention::AgentDrivenDevelopment => write!(f, "agent_driven"),
            OnboardingIntention::Terminal => write!(f, "terminal"),
        }
    }
}

pub use callout::{OnboardingCalloutView, OnboardingKeybindings};

/// User-facing names of the Warp Drive features that need an account. Shared by
/// the login slide's skip-login confirmation dialog so the list stays in sync
/// with any future surfaces that need it.
pub const WARP_DRIVE_FEATURES: &[&str] = &["Warp Drive", "Session Sharing"];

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
    callout::init(app);
}
