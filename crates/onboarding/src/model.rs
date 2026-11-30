use warp_core::send_telemetry_from_ctx;
use warpui_core::{Entity, ModelContext};

use crate::telemetry::OnboardingEvent;

/// UI customization settings chosen during the "Customize your UI" onboarding slide.
#[derive(Clone, Debug)]
pub struct UICustomizationSettings {
    pub use_vertical_tabs: bool,
    pub show_code_review_button: bool,
}

impl Default for UICustomizationSettings {
    fn default() -> Self {
        Self {
            // Ferry shows tabs as a column on the left by default.
            use_vertical_tabs: true,
            show_code_review_button: false,
        }
    }
}

/// The settings the user picked while going through the onboarding slides.
#[derive(Clone, Debug)]
pub struct SelectedSettings {
    pub ui_customization: UICustomizationSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnboardingStep {
    Intro,
    Customize,
    ThemePicker,
}

impl OnboardingStep {
    /// Slide name reported in telemetry.
    fn slide_name(self) -> &'static str {
        match self {
            OnboardingStep::Intro => "intro",
            OnboardingStep::Customize => "customize",
            OnboardingStep::ThemePicker => "theme_picker",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum OnboardingStateEvent {
    SelectedSlideChanged,
    Completed,
}

#[derive(Clone, Debug)]
pub(crate) struct OnboardingStateModel {
    step: OnboardingStep,
    ui_customization: UICustomizationSettings,
}

impl OnboardingStateModel {
    /// Creates a new OnboardingStateModel.
    pub(crate) fn new() -> Self {
        Self {
            step: OnboardingStep::Intro,
            ui_customization: UICustomizationSettings::default(),
        }
    }

    pub(crate) fn settings(&self) -> SelectedSettings {
        SelectedSettings {
            ui_customization: self.ui_customization.clone(),
        }
    }

    pub(crate) fn step(&self) -> OnboardingStep {
        self.step
    }

    pub fn ui_customization(&self) -> &UICustomizationSettings {
        &self.ui_customization
    }

    pub(crate) fn set_use_vertical_tabs(&mut self, value: bool, ctx: &mut ModelContext<Self>) {
        if self.ui_customization.use_vertical_tabs == value {
            return;
        }
        send_telemetry_from_ctx!(
            OnboardingEvent::SettingChanged {
                setting: "tab_styling".to_string(),
                value: if value { "vertical" } else { "horizontal" }.to_string(),
            },
            ctx
        );
        self.ui_customization.use_vertical_tabs = value;
        ctx.notify();
    }

    pub(crate) fn set_show_code_review_button(
        &mut self,
        value: bool,
        ctx: &mut ModelContext<Self>,
    ) {
        if self.ui_customization.show_code_review_button == value {
            return;
        }
        send_telemetry_from_ctx!(
            OnboardingEvent::SettingChanged {
                setting: "code_review".to_string(),
                value: if value { "enabled" } else { "disabled" }.to_string(),
            },
            ctx
        );
        self.ui_customization.show_code_review_button = value;
        ctx.notify();
    }

    pub(crate) fn complete(&mut self, ctx: &mut ModelContext<Self>) {
        send_telemetry_from_ctx!(OnboardingEvent::OnboardingSlidesCompleted, ctx);
        ctx.emit(OnboardingStateEvent::Completed);
        ctx.notify();
    }

    pub(crate) fn back(&mut self, ctx: &mut ModelContext<Self>) {
        let prev = match self.step {
            OnboardingStep::Intro => None,
            OnboardingStep::Customize => Some(OnboardingStep::Intro),
            OnboardingStep::ThemePicker => Some(OnboardingStep::Customize),
        };

        if let Some(prev) = prev {
            send_telemetry_from_ctx!(OnboardingEvent::SlideNavigatedBack, ctx);
            self.set_step(prev, ctx);
        }
    }

    pub(crate) fn next(&mut self, ctx: &mut ModelContext<Self>) {
        let next = match self.step {
            OnboardingStep::Intro => Some(OnboardingStep::Customize),
            OnboardingStep::Customize => Some(OnboardingStep::ThemePicker),
            OnboardingStep::ThemePicker => None,
        };

        if let Some(next) = next {
            send_telemetry_from_ctx!(OnboardingEvent::SlideNavigatedNext, ctx);
            self.set_step(next, ctx);
        }
    }

    pub(crate) fn set_step(&mut self, step: OnboardingStep, ctx: &mut ModelContext<Self>) {
        if self.step == step {
            return;
        }

        self.step = step;
        send_telemetry_from_ctx!(
            OnboardingEvent::SlideViewed {
                slide_name: step.slide_name().to_string(),
            },
            ctx
        );

        ctx.emit(OnboardingStateEvent::SelectedSlideChanged);
        ctx.notify();
    }

    /// Returns (current step index, total step count) for the progress dots.
    /// The intro slide has no progress dots, so it shares index 0.
    pub(crate) fn progress(&self) -> (usize, usize) {
        let step_index = match self.step {
            OnboardingStep::Intro | OnboardingStep::Customize => 0,
            OnboardingStep::ThemePicker => 1,
        };
        (step_index, 2)
    }
}

impl Entity for OnboardingStateModel {
    type Event = OnboardingStateEvent;
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
