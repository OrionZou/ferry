use std::path::PathBuf;

use warpui::App;

use super::SlashCommandEntryState;
use crate::search::slash_command_menu::static_commands::commands;
use crate::terminal::input::tests::{add_window_with_bootstrapped_terminal, initialize_app};

#[test]
fn test_parse_slash_command_handles_argument_rules() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let terminal = add_window_with_bootstrapped_terminal(
            &mut app, None, /* history_file_commands */
            None,
        )
        .await;
        let input = terminal.read(&app, |terminal, _| terminal.input().clone());
        let slash_command_data_source =
            input.read(&app, |input, _| input.slash_command_data_source.clone());

        // Commands without an argument (e.g. `/open-code-review`) require a repository.
        slash_command_data_source.update(&mut app, |data_source, ctx| {
            data_source.set_active_repo_root(Some(PathBuf::from("/tmp/repo")), ctx);
        });

        slash_command_data_source.read(&app, |data_source, _| {
            let no_argument_command_name = data_source
                .active_commands()
                .find_map(|(_, command)| command.argument.is_none().then_some(command.name))
                .expect("expected at least one slash command without an argument");

            let optional_argument_command_name = data_source
                .active_commands()
                .find_map(|(_, command)| {
                    (command.argument.is_some()
                        && data_source.parse_slash_command(command.name).is_some())
                    .then_some(command.name)
                })
                .expect("expected at least one slash command that accepts optional arguments");

            let with_extra_text = format!("{no_argument_command_name} trailing");
            assert!(
                data_source.parse_slash_command(&with_extra_text).is_none(),
                "commands without arguments should reject non-whitespace suffixes"
            );

            let with_whitespace = format!("{no_argument_command_name}   ");
            let detected_with_whitespace = data_source
                .parse_slash_command(&with_whitespace)
                .expect("command with whitespace-only suffix should still be parsed");
            assert_eq!(
                detected_with_whitespace.command.name,
                no_argument_command_name
            );

            let detected_without_argument = data_source
                .parse_slash_command(optional_argument_command_name)
                .expect("optional-argument command should parse without an argument");
            assert_eq!(detected_without_argument.argument, None);

            let with_argument = format!("{optional_argument_command_name} prompt");
            let detected_with_argument = data_source
                .parse_slash_command(&with_argument)
                .expect("optional-argument command should parse with an argument");
            assert_eq!(detected_with_argument.argument.as_deref(), Some("prompt"));
        });
    });
}

#[test]
fn test_parse_rename_tab_slash_command_arguments() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let terminal = add_window_with_bootstrapped_terminal(
            &mut app, None, /* history_file_commands */
            None,
        )
        .await;
        let input = terminal.read(&app, |terminal, _| terminal.input().clone());
        let slash_command_data_source =
            input.read(&app, |input, _| input.slash_command_data_source.clone());

        slash_command_data_source.read(&app, |data_source, _| {
            assert!(
                data_source
                    .parse_slash_command(commands::RENAME_TAB.name)
                    .is_none(),
                "expected /rename-tab without an argument not to parse"
            );

            let detected_with_argument = data_source
                .parse_slash_command("/rename-tab Backend")
                .expect("expected /rename-tab to parse with an argument");
            assert_eq!(detected_with_argument.argument.as_deref(), Some("Backend"));

            let detected_with_multi_word_argument = data_source
                .parse_slash_command("/rename-tab Backend API")
                .expect("expected /rename-tab to preserve the rest of the line as one argument");
            assert_eq!(
                detected_with_multi_word_argument.argument.as_deref(),
                Some("Backend API")
            );

            let detected_with_empty_argument = data_source
                .parse_slash_command("/rename-tab ")
                .expect("expected /rename-tab to parse once the required argument is started");
            assert_eq!(detected_with_empty_argument.argument.as_deref(), Some(""));
        });
    });
}

#[test]
fn test_disabled_until_empty_buffer_ignores_non_slash_edits() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let terminal = add_window_with_bootstrapped_terminal(
            &mut app, None, /* history_file_commands */
            None,
        )
        .await;
        let input = terminal.read(&app, |terminal, _| terminal.input().clone());

        input.update(&mut app, |input, ctx| {
            input.user_insert("echo hello", ctx);
        });
        input.update(&mut app, |input, ctx| {
            input.slash_command_model.update(ctx, |model, ctx| {
                model.disable(ctx);
            });
        });

        input.read(&app, |input, ctx| {
            assert!(matches!(
                input.slash_command_model.as_ref(ctx).state(),
                SlashCommandEntryState::DisabledUntilEmptyBuffer
            ));
        });

        input.update(&mut app, |input, ctx| {
            input.user_insert(" world", ctx);
        });

        input.read(&app, |input, ctx| {
            assert!(matches!(
                input.slash_command_model.as_ref(ctx).state(),
                SlashCommandEntryState::DisabledUntilEmptyBuffer
            ));
        });
    });
}

#[test]
fn test_disabled_until_empty_buffer_reevaluates_when_slash_is_added_to_start() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let terminal = add_window_with_bootstrapped_terminal(
            &mut app, None, /* history_file_commands */
            None,
        )
        .await;
        let input = terminal.read(&app, |terminal, _| terminal.input().clone());
        let slash_command_data_source =
            input.read(&app, |input, _| input.slash_command_data_source.clone());
        let detected_command_name = slash_command_data_source.read(&app, |data_source, _| {
            data_source
                .active_commands()
                .find_map(|(_, command)| {
                    data_source
                        .parse_slash_command(command.name)
                        .is_some()
                        .then(|| command.name.to_owned())
                })
                .expect("expected at least one active slash command")
        });

        input.update(&mut app, |input, ctx| {
            input.user_insert("echo hello", ctx);
        });
        input.update(&mut app, |input, ctx| {
            input.slash_command_model.update(ctx, |model, ctx| {
                model.disable(ctx);
            });
        });

        input.update(&mut app, |input, ctx| {
            input.user_replace_editor_text(&detected_command_name, ctx);
        });

        input.read(&app, |input, ctx| {
            assert!(
                matches!(
                    input.slash_command_model.as_ref(ctx).state(),
                    SlashCommandEntryState::SlashCommand(_)
                ),
                "adding '/' at the start of the buffer should re-enable slash command parsing"
            );
        });
    });
}

#[test]
fn test_second_slash_in_command_token_sets_state_to_none() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let terminal = add_window_with_bootstrapped_terminal(
            &mut app, None, /* history_file_commands */
            None,
        )
        .await;
        let input = terminal.read(&app, |terminal, _| terminal.input().clone());

        input.update(&mut app, |input, ctx| {
            input.user_insert("/foo/bar", ctx);
        });

        input.read(&app, |input, ctx| {
            assert!(matches!(
                input.slash_command_model.as_ref(ctx).state(),
                SlashCommandEntryState::None
            ));
        });
    });
}
