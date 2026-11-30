use warp_core::telemetry::testing::MockTelemetryContextProvider;
use warpui_core::{App, ModelHandle};

use crate::model::{OnboardingStateModel, OnboardingStep};

fn add_test_model(app: &mut App) -> ModelHandle<OnboardingStateModel> {
    app.update(MockTelemetryContextProvider::register);
    app.add_model(|_| OnboardingStateModel::new())
}

fn step(app: &App, model: &ModelHandle<OnboardingStateModel>) -> OnboardingStep {
    model.read(app, |model, _| model.step())
}

#[test]
fn slides_run_intro_customize_theme_picker() {
    App::test((), |mut app| async move {
        let model = add_test_model(&mut app);
        assert_eq!(step(&app, &model), OnboardingStep::Intro);

        model.update(&mut app, |model, ctx| model.next(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::Customize);
        model.update(&mut app, |model, ctx| model.next(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::ThemePicker);
        // The theme picker is the last slide.
        model.update(&mut app, |model, ctx| model.next(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::ThemePicker);

        // Back navigation mirrors the forward path.
        model.update(&mut app, |model, ctx| model.back(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::Customize);
        model.update(&mut app, |model, ctx| model.back(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::Intro);
        model.update(&mut app, |model, ctx| model.back(ctx));
        assert_eq!(step(&app, &model), OnboardingStep::Intro);
    });
}

#[test]
fn settings_reflect_ui_customization_choices() {
    App::test((), |mut app| async move {
        let model = add_test_model(&mut app);
        let defaults = model.read(&app, |model, _| model.settings());
        assert!(defaults.ui_customization.use_vertical_tabs);
        assert!(!defaults.ui_customization.show_code_review_button);

        model.update(&mut app, |model, ctx| {
            model.set_use_vertical_tabs(false, ctx);
            model.set_show_code_review_button(true, ctx);
        });
        let settings = model.read(&app, |model, _| model.settings());
        assert!(!settings.ui_customization.use_vertical_tabs);
        assert!(settings.ui_customization.show_code_review_button);
    });
}
