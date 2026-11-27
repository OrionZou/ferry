use std::sync::Arc;

use warp_core::ui::appearance::Appearance;
use warpui::platform::WindowStyle;
use warpui::{App, ViewHandle};

use super::WorkflowModal;
use crate::auth::AuthStateProvider;
use crate::cloud_object::model::persistence::CloudModel;
use crate::editor::PlainTextEditorViewAction as EditorAction;
use crate::server::server_api::team::MockTeamClient;
use crate::server::server_api::workspace::MockWorkspaceClient;
use crate::server::server_api::ServerApiProvider;
use crate::settings_view::keybindings::KeybindingChangedNotifier;
use crate::test_util::settings::initialize_settings_for_tests;
use crate::UserWorkspaces;

fn initialize_app(app: &mut App) {
    initialize_settings_for_tests(app);

    app.add_singleton_model(|_| Appearance::mock());
    app.add_singleton_model(CloudModel::mock);
    app.add_singleton_model(|_| ServerApiProvider::new_for_test());
    app.add_singleton_model(|_| KeybindingChangedNotifier::mock());
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());

    let team_client_mock = Arc::new(MockTeamClient::new());
    let workspace_client_mock = Arc::new(MockWorkspaceClient::new());
    app.add_singleton_model(|ctx| {
        UserWorkspaces::mock(
            team_client_mock.clone(),
            workspace_client_mock.clone(),
            vec![],
            ctx,
        )
    });
}

fn create_modal(app: &mut App) -> ViewHandle<WorkflowModal> {
    initialize_app(app);
    let (_, modal_view) = app.add_window(WindowStyle::NotStealFocus, WorkflowModal::new);

    modal_view
}

#[test]
fn test_pasting_command_no_argument_overlap_fewer_arguments() {
    App::test((), |mut app| async move {
        let modal_view = create_modal(&mut app);

        modal_view.update(&mut app, |view, ctx| {
            view.content_editor.update(ctx, |editor, ctx| {
                editor.set_buffer_text("{{foo_1}} {{foo_2}}", ctx);
            });
        });

        modal_view.read(&app, |view, _| {
            assert_eq!(view.arguments_rows.len(), 2);
        });

        modal_view.update(&mut app, |view, ctx| {
            view.arguments_rows[0]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_1", ctx);
                });

            view.arguments_rows[0]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_1", ctx);
                });

            view.arguments_rows[1]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_2", ctx);
                });

            view.arguments_rows[1]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_2", ctx);
                });

            view.content_editor.update(ctx, |command_editor, ctx| {
                command_editor.select_all(ctx);
                command_editor.user_initiated_insert("{{bar_1}}", EditorAction::Paste, ctx);
            });
        });

        modal_view.read(&app, |view, app| {
            assert_eq!(view.arguments_rows.len(), 1);

            assert!(view.arguments_rows[0]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[0]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());
        });
    });
}

#[test]
fn test_pasting_command_no_argument_overlap_more_arguments() {
    App::test((), |mut app| async move {
        let modal_view = create_modal(&mut app);

        modal_view.update(&mut app, |view, ctx| {
            view.content_editor.update(ctx, |editor, ctx| {
                editor.set_buffer_text("{{foo_1}}", ctx);
            });
        });

        modal_view.read(&app, |view, _| {
            assert_eq!(view.arguments_rows.len(), 1);
        });

        modal_view.update(&mut app, |view, ctx| {
            view.arguments_rows[0]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_1", ctx);
                });

            view.arguments_rows[0]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_1", ctx);
                });

            view.content_editor.update(ctx, |command_editor, ctx| {
                command_editor.select_all(ctx);
                command_editor.user_initiated_insert(
                    "{{bar_1}} {{bar_2}}",
                    EditorAction::Paste,
                    ctx,
                );
            });
        });

        modal_view.read(&app, |view, app| {
            assert_eq!(view.arguments_rows.len(), 2);

            assert!(view.arguments_rows[0]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[0]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[1]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[1]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());
        });
    });
}

#[test]
fn test_pasting_command_some_argument_overlap_fewer_arguments() {
    App::test((), |mut app| async move {
        let modal_view = create_modal(&mut app);

        modal_view.update(&mut app, |view, ctx| {
            view.content_editor.update(ctx, |editor, ctx| {
                editor.set_buffer_text("{{foo_1}} {{foo_2}} {{foo_3}}", ctx);
            });
        });

        modal_view.read(&app, |view, _| {
            assert_eq!(view.arguments_rows.len(), 3);
        });

        modal_view.update(&mut app, |view, ctx| {
            view.arguments_rows[0]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_1", ctx);
                });

            view.arguments_rows[0]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_1", ctx);
                });

            view.arguments_rows[1]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_2", ctx);
                });

            view.arguments_rows[1]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_2", ctx);
                });

            view.arguments_rows[2]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_3", ctx);
                });

            view.arguments_rows[2]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_3", ctx);
                });

            view.content_editor.update(ctx, |command_editor, ctx| {
                command_editor.select_all(ctx);
                command_editor.user_initiated_insert(
                    "{{foo_3}} {{bar_1}}",
                    EditorAction::Paste,
                    ctx,
                );
            });
        });

        modal_view.read(&app, |view, app| {
            assert_eq!(view.arguments_rows.len(), 2);

            assert_eq!(
                view.arguments_rows[0]
                    .description_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "description for foo_3"
            );

            assert_eq!(
                view.arguments_rows[0]
                    .default_value_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "default value for foo_3"
            );

            assert!(view.arguments_rows[1]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[1]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());
        });
    });
}

#[test]
fn test_pasting_command_some_argument_overlap_more_arguments() {
    App::test((), |mut app| async move {
        let modal_view = create_modal(&mut app);

        modal_view.update(&mut app, |view, ctx| {
            view.content_editor.update(ctx, |editor, ctx| {
                editor.set_buffer_text("{{foo_1}} {{foo_2}}", ctx);
            });
        });

        modal_view.read(&app, |view, _| {
            assert_eq!(view.arguments_rows.len(), 2);
        });

        modal_view.update(&mut app, |view, ctx| {
            view.arguments_rows[0]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_1", ctx);
                });

            view.arguments_rows[0]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_1", ctx);
                });

            view.arguments_rows[1]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_2", ctx);
                });

            view.arguments_rows[1]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_2", ctx);
                });

            view.content_editor.update(ctx, |command_editor, ctx| {
                command_editor.select_all(ctx);
                command_editor.user_initiated_insert(
                    "{{bar_1}} {{bar_2}} {{foo_2}} {{bar_3}}",
                    EditorAction::Paste,
                    ctx,
                );
            });
        });

        modal_view.read(&app, |view, app| {
            assert_eq!(view.arguments_rows.len(), 4);

            assert!(view.arguments_rows[0]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[0]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[1]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[1]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert_eq!(
                view.arguments_rows[2]
                    .description_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "description for foo_2"
            );

            assert_eq!(
                view.arguments_rows[2]
                    .default_value_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "default value for foo_2"
            );

            assert!(view.arguments_rows[3]
                .description_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());

            assert!(view.arguments_rows[3]
                .default_value_editor
                .as_ref(app)
                .buffer_text(app)
                .is_empty());
        });
    });
}

#[test]
fn test_pasting_command_same_number_of_arguments() {
    App::test((), |mut app| async move {
        let modal_view = create_modal(&mut app);

        modal_view.update(&mut app, |view, ctx| {
            view.content_editor.update(ctx, |editor, ctx| {
                editor.set_buffer_text("{{foo_1}} {{foo_2}}", ctx);
            });
        });

        modal_view.read(&app, |view, _| {
            assert_eq!(view.arguments_rows.len(), 2);
        });

        modal_view.update(&mut app, |view, ctx| {
            view.arguments_rows[0]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_1", ctx);
                });

            view.arguments_rows[0]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_1", ctx);
                });

            view.arguments_rows[1]
                .description_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("description for foo_2", ctx);
                });

            view.arguments_rows[1]
                .default_value_editor
                .update(ctx, |editor, ctx| {
                    editor.set_buffer_text("default value for foo_2", ctx);
                });

            view.content_editor.update(ctx, |command_editor, ctx| {
                command_editor.select_all(ctx);
                command_editor.user_initiated_insert(
                    "{{bar_1}} {{bar_2}}",
                    EditorAction::Paste,
                    ctx,
                );
            });
        });

        modal_view.read(&app, |view, app| {
            assert_eq!(view.arguments_rows.len(), 2);

            // if we have the same # of args before/after, it's a coin toss as to whether the args
            // are semantically the same or not. err on the side of not blowing away the associated
            // descriptions / default values.
            assert_eq!(
                view.arguments_rows[0]
                    .description_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "description for foo_1"
            );

            assert_eq!(
                view.arguments_rows[0]
                    .default_value_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "default value for foo_1"
            );

            assert_eq!(
                view.arguments_rows[1]
                    .description_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "description for foo_2"
            );

            assert_eq!(
                view.arguments_rows[1]
                    .default_value_editor
                    .as_ref(app)
                    .buffer_text(app)
                    .as_str(),
                "default value for foo_2"
            );
        });
    });
}
