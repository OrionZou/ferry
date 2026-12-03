use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use cloud_object_persistence::to_cloud_object_permissions;
use diesel::connection::SimpleConnection;
use pathfinder_geometry::rect::RectF;
use pathfinder_geometry::vector::Vector2F;
use warp_core::features::FeatureFlag;
use warp_graphql::scalars::time::ServerTimestamp;

use super::{
    app_database_file_path, database_file_path_for_scope, decode_path, deduplicate_events,
    encode_path, get_all_codebase_index_metadata, is_removed_pane_kind, read_sqlite_data,
    save_app_state, save_codebase_index_metadata, setup_database, start_writer,
};
use crate::app_state::{
    AppState, BranchSnapshot, CodePaneSnapShot, CodePaneTabSnapshot, LeafContents, LeafSnapshot,
    PaneFlex, PaneNodeSnapshot, RemoteSessionSnapshot, SplitDirection, TabGroupSnapshot,
    TabSnapshot, TerminalPaneSnapshot, WindowSnapshot,
};
use crate::cloud_object::{CloudObjectPermissions, Owner};
use crate::code::editor_management::CodeSource;
use crate::code::persisted_workspace::WorkspaceMetadata;
use crate::notebooks::{CloudNotebook, CloudNotebookModel};
use crate::persistence::model::ObjectPermissions;
use crate::persistence::{BlockCompleted, ModelEvent, PersistenceScope};
use crate::server::ids::ClientId;
use crate::tab::SelectedTabColor;
use crate::terminal::model::block::SerializedBlock;
use crate::terminal::ShellLaunchData;
use crate::themes::theme::AnsiColorIdentifier;
use crate::workspace::tab_group::TabGroupId;

#[test]
fn app_scope_database_path_matches_app_database_path() {
    assert_eq!(
        database_file_path_for_scope(&PersistenceScope::App),
        app_database_file_path()
    );
}

#[test]
fn remote_server_daemon_scope_database_path_uses_identity_data_dir() {
    let path = database_file_path_for_scope(&PersistenceScope::RemoteServerDaemon {
        identity_key: "user@example.com/ssh host".to_string(),
    });
    let expected_data_dir =
        remote_server::setup::remote_server_daemon_data_dir("user@example.com/ssh host");

    assert!(path.is_absolute());
    assert_eq!(
        path,
        PathBuf::from(shellexpand::tilde(&expected_data_dir).into_owned()).join("warp.sqlite")
    );
}

#[test]
fn remote_server_daemon_scope_database_path_handles_empty_identity_key() {
    let path = database_file_path_for_scope(&PersistenceScope::RemoteServerDaemon {
        identity_key: String::new(),
    });
    let expected_data_dir = remote_server::setup::remote_server_daemon_data_dir("");

    assert_eq!(
        path,
        PathBuf::from(shellexpand::tilde(&expected_data_dir).into_owned()).join("warp.sqlite")
    );
}

#[cfg(unix)]
#[test]
fn remote_server_daemon_database_permissions_are_owner_only() {
    use std::fs::Permissions;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let daemon_dir = tempdir.path().join("daemon");
    let database_path = daemon_dir.join("warp.sqlite");

    std::fs::create_dir_all(&daemon_dir).expect("daemon dir should be created");
    std::fs::set_permissions(&daemon_dir, Permissions::from_mode(0o755))
        .expect("daemon dir permissions should be set");
    std::fs::write(&database_path, b"").expect("database file should be created");
    std::fs::set_permissions(&database_path, Permissions::from_mode(0o644))
        .expect("database file permissions should be set");

    super::ensure_owner_only_dir(&daemon_dir).expect("daemon dir should be owner-only");
    super::ensure_owner_only_file(&database_path).expect("database file should be owner-only");

    assert_eq!(daemon_dir.metadata().unwrap().mode() & 0o777, 0o700);
    assert_eq!(database_path.metadata().unwrap().mode() & 0o777, 0o600);
}

fn test_codebase_metadata(path: &str) -> WorkspaceMetadata {
    WorkspaceMetadata {
        path: PathBuf::from(path),
        navigated_ts: Some(Utc::now()),
        modified_ts: None,
        queried_ts: None,
    }
}

#[test]
fn sqlite_read_restores_app_state_and_codebase_metadata() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![test_terminal_window_snapshot(false)],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    let metadata = test_codebase_metadata("/tmp/remote-repo");
    save_codebase_index_metadata(&mut conn, metadata.clone())
        .expect("codebase index metadata should save");
    let restored = read_sqlite_data(&mut conn, None).expect("persisted data should load");
    assert_eq!(restored.app_state.windows.len(), 1);
    assert_eq!(restored.codebase_indices.len(), 1);
    assert_eq!(restored.codebase_indices[0].path, metadata.path);
}

#[test]
fn sqlite_writer_reuses_codebase_index_metadata_events() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let conn = setup_database(&database_path).expect("database should initialize");

    let writer = start_writer(conn, database_path.clone()).expect("writer should start");
    let metadata = test_codebase_metadata("/tmp/writer-repo");
    writer
        .sender
        .send(ModelEvent::UpsertCodebaseIndexMetadata {
            index_metadata: Box::new(metadata.clone()),
        })
        .expect("upsert event should send");
    writer
        .sender
        .send(ModelEvent::Terminate)
        .expect("terminate event should send");
    writer.handle.join().expect("writer should terminate");

    let mut conn = setup_database(&database_path).expect("database should reopen");
    let restored = get_all_codebase_index_metadata(&mut conn).expect("metadata should load");
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].path, metadata.path);
}

#[test]
fn test_deduplicate_snapshots() {
    let local_notebook = CloudNotebook::new_local(
        CloudNotebookModel {
            title: "Hello".to_string(),
            data: "World".to_string(),
        },
        Owner::mock_current_user(),
        None,
        ClientId::new(),
    );
    let completed_block_1 = BlockCompleted {
        pane_id: vec![1, 2, 3],
        block: Arc::new(SerializedBlock::default()),
        is_local: true,
    };
    let completed_block_2 = BlockCompleted {
        pane_id: vec![4, 5, 6],
        block: Arc::new(SerializedBlock::default()),
        is_local: true,
    };
    let snapshot_1 = AppState {
        active_window_index: Some(1),
        block_lists: Default::default(),
        windows: Default::default(),
    };
    let snapshot_2 = AppState {
        active_window_index: Some(2),
        block_lists: Default::default(),
        windows: Default::default(),
    };
    let snapshot_3 = AppState {
        active_window_index: Some(3),
        block_lists: Default::default(),
        windows: Default::default(),
    };

    let original_events = vec![
        ModelEvent::UpsertNotebook {
            notebook: local_notebook.clone(),
        },
        ModelEvent::Snapshot(snapshot_1.clone()),
        ModelEvent::SaveBlock(completed_block_1.clone()),
        ModelEvent::Snapshot(snapshot_2.clone()),
        ModelEvent::SaveBlock(completed_block_2.clone()),
        ModelEvent::Snapshot(snapshot_3.clone()),
        ModelEvent::UpsertNotebook {
            notebook: local_notebook.clone(),
        },
    ];

    let filtered_events = deduplicate_events(original_events);
    assert_eq!(filtered_events.len(), 5);

    assert!(matches!(
        &filtered_events[0],
        &ModelEvent::UpsertNotebook { .. }
    ));
    // The first snapshot should have been filtered out.
    assert!(matches!(&filtered_events[1], &ModelEvent::SaveBlock(_)));
    // The second snapshot should have been filtered out.
    assert!(matches!(&filtered_events[2], &ModelEvent::SaveBlock(_)));
    // The third snapshot should be preserved.
    match &filtered_events[3] {
        ModelEvent::Snapshot(snapshot) => assert_eq!(snapshot, &snapshot_3),
        other => panic!("Expected ModelEvent::Snapshot, got {other:?}"),
    }
    assert!(matches!(
        &filtered_events[4],
        &ModelEvent::UpsertNotebook { .. }
    ));
}

#[test]
fn test_deduplicate_no_snapshots() {
    let original_events = vec![ModelEvent::SaveBlock(BlockCompleted {
        pane_id: vec![1, 2, 3],
        block: Default::default(),
        is_local: true,
    })];
    let filtered_events = deduplicate_events(original_events);
    assert_eq!(filtered_events.len(), 1);
    assert!(matches!(&filtered_events[0], &ModelEvent::SaveBlock(_)));
}

fn test_terminal_window_snapshot(vertical_tabs_panel_open: bool) -> WindowSnapshot {
    WindowSnapshot {
        tabs: vec![TabSnapshot {
            custom_title: None,
            root: PaneNodeSnapshot::Leaf(LeafSnapshot {
                is_focused: true,
                custom_vertical_tabs_title: None,
                contents: LeafContents::Terminal(TerminalPaneSnapshot {
                    uuid: vec![u8::from(vertical_tabs_panel_open) + 1],
                    cwd: Some("/tmp".to_string()),
                    shell_launch_data: Some(ShellLaunchData::Executable {
                        executable_path: PathBuf::from("/bin/zsh"),
                        shell_type: crate::terminal::shell::ShellType::Zsh,
                    }),
                    is_active: true,
                    is_read_only: false,
                    remote_session: None,
                }),
            }),
            default_directory_color: None,
            selected_color: SelectedTabColor::default(),
            right_panel: None,
            group_id: None,
            pinned: false,
        }],
        active_tab_index: 0,
        bounds: None,
        fullscreen_state: Default::default(),
        quake_mode: false,
        universal_search_width: None,
        voltron_width: None,
        vertical_tabs_panel_open,
        right_panel_width: None,
        tab_groups: vec![],
    }
}

#[test]
fn test_sqlite_round_trips_vertical_tabs_panel_open() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![
            test_terminal_window_snapshot(false),
            test_terminal_window_snapshot(true),
        ],
        active_window_index: Some(1),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.active_window_index, Some(1));
    assert_eq!(
        restored
            .windows
            .iter()
            .map(|window| window.vertical_tabs_panel_open)
            .collect::<Vec<_>>(),
        vec![false, true]
    );
}

#[test]
fn test_sqlite_round_trips_custom_vertical_tabs_title() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![WindowSnapshot {
            tabs: vec![TabSnapshot {
                custom_title: None,
                root: PaneNodeSnapshot::Leaf(LeafSnapshot {
                    is_focused: true,
                    custom_vertical_tabs_title: Some("Production API".to_string()),
                    contents: LeafContents::Terminal(TerminalPaneSnapshot {
                        uuid: vec![42],
                        cwd: Some("/tmp".to_string()),
                        shell_launch_data: Some(ShellLaunchData::Executable {
                            executable_path: PathBuf::from("/bin/zsh"),
                            shell_type: crate::terminal::shell::ShellType::Zsh,
                        }),
                        is_active: true,
                        is_read_only: false,
                        remote_session: None,
                    }),
                }),
                default_directory_color: None,
                selected_color: SelectedTabColor::default(),
                right_panel: None,
                group_id: None,
                pinned: false,
            }],
            active_tab_index: 0,
            bounds: None,
            fullscreen_state: Default::default(),
            quake_mode: false,
            universal_search_width: None,
            voltron_width: None,
            vertical_tabs_panel_open: false,
            right_panel_width: None,
            tab_groups: vec![],
        }],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    let PaneNodeSnapshot::Leaf(LeafSnapshot {
        custom_vertical_tabs_title,
        ..
    }) = &restored.windows[0].tabs[0].root
    else {
        panic!("Expected terminal pane leaf");
    };
    assert_eq!(
        custom_vertical_tabs_title.as_deref(),
        Some("Production API")
    );
}

#[test]
fn test_sqlite_round_trips_code_pane_with_multiple_tabs() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![WindowSnapshot {
            tabs: vec![TabSnapshot {
                custom_title: None,
                root: PaneNodeSnapshot::Leaf(LeafSnapshot {
                    is_focused: true,
                    custom_vertical_tabs_title: None,
                    contents: LeafContents::Code(CodePaneSnapShot::Local {
                        tabs: vec![
                            CodePaneTabSnapshot {
                                path: Some(PathBuf::from("/tmp/main.rs")),
                            },
                            CodePaneTabSnapshot {
                                path: Some(PathBuf::from("/tmp/lib.rs")),
                            },
                            CodePaneTabSnapshot { path: None },
                        ],
                        active_tab_index: 1,
                        source: Some(CodeSource::FileTree {
                            location: crate::code::buffer_location::LocalOrRemotePath::Local(
                                PathBuf::from("/tmp/main.rs"),
                            ),
                        }),
                    }),
                }),
                default_directory_color: None,
                selected_color: SelectedTabColor::default(),
                right_panel: None,
                group_id: None,
                pinned: false,
            }],
            active_tab_index: 0,
            bounds: None,
            fullscreen_state: Default::default(),
            quake_mode: false,
            universal_search_width: None,
            voltron_width: None,
            vertical_tabs_panel_open: false,
            right_panel_width: None,
            tab_groups: vec![],
        }],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    let restored_tab = &restored.windows[0].tabs[0];
    let PaneNodeSnapshot::Leaf(LeafSnapshot {
        contents:
            LeafContents::Code(CodePaneSnapShot::Local {
                tabs,
                active_tab_index,
                source,
            }),
        ..
    }) = &restored_tab.root
    else {
        panic!("Expected code pane leaf");
    };

    assert_eq!(tabs.len(), 3);
    assert_eq!(*active_tab_index, 1);
    assert_eq!(tabs[0].path, Some(PathBuf::from("/tmp/main.rs")));
    assert_eq!(tabs[1].path, Some(PathBuf::from("/tmp/lib.rs")));
    assert_eq!(tabs[2].path, None);
    assert!(matches!(source, Some(CodeSource::FileTree { .. })));
}

/// Verifies that a tab group and its membership round-trip through save/restore.
#[test]
fn test_sqlite_round_trips_tab_groups() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let group_id = TabGroupId::new();
    let tab_in_group = TabSnapshot {
        custom_title: None,
        root: PaneNodeSnapshot::Leaf(LeafSnapshot {
            is_focused: true,
            custom_vertical_tabs_title: None,
            contents: LeafContents::Terminal(TerminalPaneSnapshot {
                uuid: vec![1],
                cwd: Some("/tmp/grouped".to_string()),
                shell_launch_data: Some(ShellLaunchData::Executable {
                    executable_path: PathBuf::from("/bin/zsh"),
                    shell_type: crate::terminal::shell::ShellType::Zsh,
                }),
                is_active: true,
                is_read_only: false,
                remote_session: Some(RemoteSessionSnapshot {
                    host: "box-1".to_string(),
                    session: "main".to_string(),
                }),
            }),
        }),
        default_directory_color: None,
        selected_color: SelectedTabColor::default(),
        right_panel: None,
        group_id: Some(group_id),
        pinned: false,
    };
    let tab_outside_group = TabSnapshot {
        custom_title: None,
        root: PaneNodeSnapshot::Leaf(LeafSnapshot {
            is_focused: false,
            custom_vertical_tabs_title: None,
            contents: LeafContents::Terminal(TerminalPaneSnapshot {
                uuid: vec![2],
                cwd: Some("/tmp/ungrouped".to_string()),
                shell_launch_data: Some(ShellLaunchData::Executable {
                    executable_path: PathBuf::from("/bin/zsh"),
                    shell_type: crate::terminal::shell::ShellType::Zsh,
                }),
                is_active: false,
                is_read_only: false,
                remote_session: None,
            }),
        }),
        default_directory_color: None,
        selected_color: SelectedTabColor::default(),
        right_panel: None,
        group_id: None,
        pinned: false,
    };

    let app_state = AppState {
        windows: vec![WindowSnapshot {
            tabs: vec![tab_in_group, tab_outside_group],
            active_tab_index: 0,
            bounds: None,
            fullscreen_state: Default::default(),
            quake_mode: false,
            universal_search_width: None,
            voltron_width: None,
            vertical_tabs_panel_open: false,
            right_panel_width: None,
            tab_groups: vec![TabGroupSnapshot {
                id: group_id,
                name: Some("Backend".to_string()),
                color: SelectedTabColor::Color(AnsiColorIdentifier::Blue),
                collapsed: true,
                pinned: false,
                remote_host: Some("box-1".to_string()),
            }],
        }],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    let restored_window = &restored.windows[0];
    assert_eq!(restored_window.tab_groups.len(), 1);
    let restored_group = &restored_window.tab_groups[0];
    assert_eq!(restored_group.name.as_deref(), Some("Backend"));
    assert_eq!(
        restored_group.color,
        SelectedTabColor::Color(AnsiColorIdentifier::Blue)
    );
    assert!(restored_group.collapsed);
    assert_eq!(restored_group.remote_host.as_deref(), Some("box-1"));

    // The in-memory `TabGroupId` is minted fresh on restore, so we check that
    // the grouped tab points at the restored group, and the ungrouped tab
    // remains ungrouped.
    assert_eq!(restored_window.tabs.len(), 2);
    assert_eq!(restored_window.tabs[0].group_id, Some(restored_group.id));
    assert_eq!(restored_window.tabs[1].group_id, None);

    // The grouped tab's terminal keeps the remote session it attaches to again.
    let remote_sessions: Vec<_> = restored_window
        .tabs
        .iter()
        .map(|tab| match &tab.root {
            PaneNodeSnapshot::Leaf(LeafSnapshot {
                contents: LeafContents::Terminal(terminal),
                ..
            }) => terminal.remote_session.clone(),
            other => panic!("expected a terminal leaf, got {other:?}"),
        })
        .collect();
    assert_eq!(
        remote_sessions,
        vec![
            Some(RemoteSessionSnapshot {
                host: "box-1".to_string(),
                session: "main".to_string(),
            }),
            None,
        ]
    );
}

/// Verifies that the `pinned` flag on tabs and tab groups round-trips through
/// save/restore so the user's pinned layout survives an app restart.
#[test]
fn test_sqlite_round_trips_pinned_state() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let pinned_group_id = TabGroupId::new();
    let unpinned_group_id = TabGroupId::new();

    let pinned_tab = TabSnapshot {
        custom_title: None,
        root: PaneNodeSnapshot::Leaf(LeafSnapshot {
            is_focused: true,
            custom_vertical_tabs_title: None,
            contents: LeafContents::Terminal(TerminalPaneSnapshot {
                uuid: vec![10],
                cwd: Some("/tmp/pinned".to_string()),
                shell_launch_data: Some(ShellLaunchData::Executable {
                    executable_path: PathBuf::from("/bin/zsh"),
                    shell_type: crate::terminal::shell::ShellType::Zsh,
                }),
                is_active: true,
                is_read_only: false,
                remote_session: None,
            }),
        }),
        default_directory_color: None,
        selected_color: SelectedTabColor::default(),
        right_panel: None,
        group_id: None,
        pinned: true,
    };
    let unpinned_tab = TabSnapshot {
        custom_title: None,
        root: PaneNodeSnapshot::Leaf(LeafSnapshot {
            is_focused: false,
            custom_vertical_tabs_title: None,
            contents: LeafContents::Terminal(TerminalPaneSnapshot {
                uuid: vec![11],
                cwd: Some("/tmp/unpinned".to_string()),
                shell_launch_data: Some(ShellLaunchData::Executable {
                    executable_path: PathBuf::from("/bin/zsh"),
                    shell_type: crate::terminal::shell::ShellType::Zsh,
                }),
                is_active: false,
                is_read_only: false,
                remote_session: None,
            }),
        }),
        default_directory_color: None,
        selected_color: SelectedTabColor::default(),
        right_panel: None,
        group_id: Some(unpinned_group_id),
        pinned: false,
    };
    let tab_in_pinned_group = TabSnapshot {
        custom_title: None,
        root: PaneNodeSnapshot::Leaf(LeafSnapshot {
            is_focused: false,
            custom_vertical_tabs_title: None,
            contents: LeafContents::Terminal(TerminalPaneSnapshot {
                uuid: vec![12],
                cwd: Some("/tmp/pinned-group".to_string()),
                shell_launch_data: Some(ShellLaunchData::Executable {
                    executable_path: PathBuf::from("/bin/zsh"),
                    shell_type: crate::terminal::shell::ShellType::Zsh,
                }),
                is_active: false,
                is_read_only: false,
                remote_session: None,
            }),
        }),
        default_directory_color: None,
        selected_color: SelectedTabColor::default(),
        right_panel: None,
        group_id: Some(pinned_group_id),
        pinned: false,
    };

    let app_state = AppState {
        windows: vec![WindowSnapshot {
            tabs: vec![pinned_tab, tab_in_pinned_group, unpinned_tab],
            active_tab_index: 0,
            bounds: None,
            fullscreen_state: Default::default(),
            quake_mode: false,
            universal_search_width: None,
            voltron_width: None,
            vertical_tabs_panel_open: false,
            right_panel_width: None,
            tab_groups: vec![
                TabGroupSnapshot {
                    id: pinned_group_id,
                    name: Some("Pinned".to_string()),
                    color: SelectedTabColor::default(),
                    collapsed: false,
                    pinned: true,
                    remote_host: None,
                },
                TabGroupSnapshot {
                    id: unpinned_group_id,
                    name: Some("Loose".to_string()),
                    color: SelectedTabColor::default(),
                    collapsed: false,
                    pinned: false,
                    remote_host: None,
                },
            ],
        }],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    let restored_window = &restored.windows[0];

    // Tabs come back in insertion order; pinned flag should match what we saved.
    assert_eq!(restored_window.tabs.len(), 3);
    assert!(restored_window.tabs[0].pinned);
    assert!(!restored_window.tabs[1].pinned);
    assert!(!restored_window.tabs[2].pinned);

    // Both groups round-trip with their pinned state preserved. Group ids are
    // minted fresh on restore, so we look them up by name.
    assert_eq!(restored_window.tab_groups.len(), 2);
    let restored_pinned_group = restored_window
        .tab_groups
        .iter()
        .find(|group| group.name.as_deref() == Some("Pinned"))
        .expect("pinned group should restore");
    let restored_loose_group = restored_window
        .tab_groups
        .iter()
        .find(|group| group.name.as_deref() == Some("Loose"))
        .expect("unpinned group should restore");
    assert!(restored_pinned_group.pinned);
    assert!(!restored_loose_group.pinned);
}

fn assert_encode_then_decode_preserves_original_path(original_path: PathBuf) {
    let bytes = encode_path(original_path.clone());
    let decoded_path = decode_path(bytes);
    assert_eq!(original_path, decoded_path);
}

/// Test that a local path can be encoded and decoded. We use this when persisting a local
/// file path for notebooks in sqlite. We need this test because Windows `OsString`s are
/// often arbitrary sequences of 16-bit values, unlike Unix which uses sequences of 8-bit
/// values (bytes). Since `diesel::sql_types::Binary` deals with sequences of bytes (`u8`)
/// we need to perform special casting on `OsString`s on Windows.
#[test]
fn test_path_encode_decode() {
    // Empty path
    assert_encode_then_decode_preserves_original_path(PathBuf::new());

    // Windows-style paths
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"C:\windows\system32.dll"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("c:temp"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"\temp"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"\temp\emoji\🙈.txt"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"\temp\ñoñàscii\temp.txt"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"\temp\hindi\हिन्दी"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from(r"\temp\cjk\狗没有耐心"));

    // Unix-style paths
    assert_encode_then_decode_preserves_original_path(PathBuf::from(
        "/home/persistence/example.sql",
    ));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("./database/log.txt"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("/temp/emoji/🙈.txt"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("/temp/ñoñàscii/temp.txt"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("/temp/hindi/हिन्दी"));
    assert_encode_then_decode_preserves_original_path(PathBuf::from("/temp/cjk/狗没有耐心"));
}

#[test]
fn test_deserialize_corrupted_guests() {
    let _ = FeatureFlag::SharedWithMe.override_enabled(true);
    // Use a hardcoded timestamp to ensure this test works on systems with more-than-microsecond
    // precision.
    let permissions_ts_micros = 123456;
    let permissions_ts =
        ServerTimestamp::from_unix_timestamp_micros(permissions_ts_micros).unwrap();

    let db_permissions = ObjectPermissions {
        id: 42,
        object_metadata_id: 10,
        subject_type: "TEAM".to_string(),
        subject_id: Some("7".to_string()),
        subject_uid: "team_uid12345678912345".to_string(),
        permissions_last_updated_at: Some(permissions_ts_micros),
        // This is not a valid set of encoded object guests.
        object_guests: Some(vec![1, 2, 3]),
        anyone_with_link_access_level: None,
        anyone_with_link_source: None,
    };

    // The overall permissions should successfully convert, minus the object guests.
    let cloud_permissions = to_cloud_object_permissions(&db_permissions, None);
    assert_eq!(
        cloud_permissions,
        Some(CloudObjectPermissions {
            owner: Owner::Team {
                team_uid: crate::server::ids::ServerId::from_string_lossy("team_uid12345678912345"),
            },
            permissions_last_updated_ts: Some(permissions_ts),
            anyone_with_link: None,
            guests: vec![],
        })
    );
}

// Regression: GH#10083. The macOS green-tile button could leave a 1px-wide
// window bound in `AppContext::window_bounds`, which previously round-tripped
// through SQLite and restored as an unusable 1px sliver. Bounds below the
// platform minimum window size must be dropped on save.
#[test]
fn test_sqlite_drops_too_small_bounds_on_save() {
    use diesel::prelude::*;

    use crate::persistence::schema::windows;

    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let mut snapshot = test_terminal_window_snapshot(false);
    snapshot.bounds = Some(RectF::new(
        Vector2F::new(0.0, -1410.0),
        Vector2F::new(1.0, 1410.0),
    ));

    let app_state = AppState {
        windows: vec![snapshot],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };

    save_app_state(&mut conn, &app_state).expect("app state should save");

    // Query the row directly so the assertion isolates the save guard and is
    // not masked by the read-side guard in `read_sqlite_data`.
    let row: (Option<f32>, Option<f32>, Option<f32>, Option<f32>) = windows::dsl::windows
        .select((
            windows::columns::window_width,
            windows::columns::window_height,
            windows::columns::origin_x,
            windows::columns::origin_y,
        ))
        .first(&mut conn)
        .expect("a windows row should have been inserted");

    assert_eq!(
        row,
        (None, None, None, None),
        "save-path guard must persist NULL bound columns for sub-minimum geometry"
    );
}

// Regression: GH#10083. Users whose warp.sqlite already contains a 1px row
// (because they hit the bug on an earlier build) must still recover to default
// geometry on next launch rather than restoring the sliver.
#[test]
fn test_sqlite_drops_too_small_bounds_on_read() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    // Save with no bounds so a row exists, then corrupt it directly to bypass
    // the save-path guard and simulate a pre-existing bad row.
    let app_state = AppState {
        windows: vec![test_terminal_window_snapshot(false)],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    conn.batch_execute(
        "UPDATE windows \
         SET window_width = 1.0, window_height = 1410.0, \
             origin_x = 0.0, origin_y = -1410.0",
    )
    .expect("corrupting update should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    assert!(
        restored.windows[0].bounds.is_none(),
        "tiny persisted bounds must be discarded on read so users recover from a corrupt DB"
    );
}

// Older builds persisted tools (left) panel state and agent management filters. Those
// columns are no longer read or written, but rows that still contain them must load.
#[test]
fn test_sqlite_ignores_left_panel_and_agent_management_state_from_older_builds() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![test_terminal_window_snapshot(true)],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    conn.batch_execute(
        r#"UPDATE windows
           SET left_panel_open = 1,
               warp_drive_index_width = 320.0,
               agent_management_filters = '{"filters":{"owners":"Everyone","status":"All"}}';
           INSERT INTO panels (tab_id, left_panel, right_panel)
           SELECT id,
                  '{"left_panel_displayed_tab":"WarpDrive","pane_group_id":"1","width":300}',
                  NULL
           FROM tabs;"#,
    )
    .expect("writing state from an older build should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    assert_eq!(restored.windows[0].tabs.len(), 1);
    assert!(restored.windows[0].vertical_tabs_panel_open);
    assert!(restored.windows[0].tabs[0].right_panel.is_none());

    // Saving again must not fail on the leftover columns either.
    save_app_state(&mut conn, &restored).expect("app state should save again");
}

// Older builds persisted panes for features that no longer exist (e.g. the execution profile
// editor). Restoring must skip just those panes: a split keeps its remaining pane, and a tab
// whose only pane is gone is dropped.
#[test]
fn test_sqlite_skips_panes_of_removed_kinds_from_older_builds() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let terminal_pane = |uuid: u8| {
        let mut tab = test_terminal_window_snapshot(true).tabs.remove(0);
        if let PaneNodeSnapshot::Leaf(LeafSnapshot {
            contents: LeafContents::Terminal(terminal),
            ..
        }) = &mut tab.root
        {
            terminal.uuid = vec![uuid];
        }
        tab
    };
    let kept_pane = terminal_pane(1).root;
    let mut split_tab = terminal_pane(1);
    split_tab.root = PaneNodeSnapshot::Branch(BranchSnapshot {
        direction: SplitDirection::Horizontal,
        children: vec![
            (PaneFlex(1.), kept_pane.clone()),
            (PaneFlex(1.), terminal_pane(2).root),
        ],
    });
    let mut window = test_terminal_window_snapshot(true);
    window.tabs = vec![split_tab, terminal_pane(3)];

    let app_state = AppState {
        windows: vec![window],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    // Turn the second pane of the split and the only pane of the second tab into panes of a
    // removed kind, as an older build would have written them (such panes had no row in a
    // per-kind table).
    conn.batch_execute(
        r#"DELETE FROM terminal_panes
           WHERE id IN (
               SELECT pane_node_id FROM pane_leaves ORDER BY pane_node_id DESC LIMIT 2
           );
           UPDATE pane_leaves
           SET kind = 'execution_profile_editor'
           WHERE pane_node_id IN (
               SELECT pane_node_id FROM pane_leaves ORDER BY pane_node_id DESC LIMIT 2
           );"#,
    )
    .expect("writing state from an older build should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    let tabs = &restored.windows[0].tabs;
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].root, kept_pane);
}

#[test]
fn test_removed_pane_kinds_are_recognized() {
    assert!(is_removed_pane_kind("execution_profile_editor"));
    assert!(is_removed_pane_kind("mcp_server"));
    assert!(is_removed_pane_kind("ai_memory"));
    assert!(is_removed_pane_kind("ai_document"));
    assert!(is_removed_pane_kind("ambient_agent"));
    assert!(!is_removed_pane_kind("terminal"));
    assert!(!is_removed_pane_kind("settings"));
}

// Older builds persisted cloud agent, plan and rules panes, each with a row in its own table.
// Restoring must skip them without failing: a split keeps its remaining pane, a tab whose only
// pane is gone is dropped, and other tabs are untouched. Saving afterwards clears the old rows.
#[test]
fn test_sqlite_skips_agent_panes_from_older_builds() {
    use diesel::prelude::*;

    use crate::persistence::schema::{ai_document_panes, ai_memory_panes, ambient_agent_panes};

    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let terminal_pane = |uuid: u8| {
        let mut tab = test_terminal_window_snapshot(true).tabs.remove(0);
        if let PaneNodeSnapshot::Leaf(LeafSnapshot {
            contents: LeafContents::Terminal(terminal),
            ..
        }) = &mut tab.root
        {
            terminal.uuid = vec![uuid];
        }
        tab
    };
    let kept_split_pane = terminal_pane(1).root;
    let kept_tab_pane = terminal_pane(5).root;
    let mut split_tab = terminal_pane(1);
    split_tab.root = PaneNodeSnapshot::Branch(BranchSnapshot {
        direction: SplitDirection::Horizontal,
        children: vec![
            (PaneFlex(1.), kept_split_pane.clone()),
            (PaneFlex(1.), terminal_pane(2).root),
        ],
    });
    let mut window = test_terminal_window_snapshot(true);
    window.tabs = vec![
        split_tab,
        terminal_pane(3),
        terminal_pane(4),
        terminal_pane(5),
    ];

    let app_state = AppState {
        windows: vec![window],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    // Rewrite panes 2, 3 and 4 the way an older build stored a cloud agent pane, a plan pane
    // and a rules pane.
    conn.batch_execute(
        r#"CREATE TEMP TABLE agent_panes AS
               SELECT id, uuid FROM terminal_panes WHERE uuid IN (X'02', X'03', X'04');
           DELETE FROM terminal_panes WHERE id IN (SELECT id FROM agent_panes);

           UPDATE pane_leaves SET kind = 'ambient_agent'
           WHERE pane_node_id = (SELECT id FROM agent_panes WHERE uuid = X'02');
           INSERT INTO ambient_agent_panes (id, uuid, task_id)
           SELECT id, uuid, '550e8400-e29b-41d4-a716-446655440000'
           FROM agent_panes WHERE uuid = X'02';

           UPDATE pane_leaves SET kind = 'ai_document'
           WHERE pane_node_id = (SELECT id FROM agent_panes WHERE uuid = X'03');
           INSERT INTO ai_document_panes (id, document_id, version, content, title)
           SELECT id, '8c7f3c0a-4d5e-4f6a-9b1c-2d3e4f5a6b7c', 1, '# Plan', 'Plan'
           FROM agent_panes WHERE uuid = X'03';

           UPDATE pane_leaves SET kind = 'ai_memory'
           WHERE pane_node_id = (SELECT id FROM agent_panes WHERE uuid = X'04');
           INSERT INTO ai_memory_panes (id)
           SELECT id FROM agent_panes WHERE uuid = X'04';"#,
    )
    .expect("writing state from an older build should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;

    assert_eq!(restored.windows.len(), 1);
    let tabs = &restored.windows[0].tabs;
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].root, kept_split_pane);
    assert_eq!(tabs[1].root, kept_tab_pane);

    // Saving again must not fail on the leftover rows, and must clear them.
    save_app_state(&mut conn, &restored).expect("app state should save again");
    let ambient_agent_rows: i64 = ambient_agent_panes::table
        .count()
        .get_result(&mut conn)
        .expect("ambient agent panes should be countable");
    let ai_document_rows: i64 = ai_document_panes::table
        .count()
        .get_result(&mut conn)
        .expect("AI document panes should be countable");
    let ai_memory_rows: i64 = ai_memory_panes::table
        .count()
        .get_result(&mut conn)
        .expect("AI memory panes should be countable");
    assert_eq!(
        (ambient_agent_rows, ai_document_rows, ai_memory_rows),
        (0, 0, 0)
    );
}

// Older builds stored agent state (input mode, model override, execution profile and the
// conversations to restore) on terminal pane rows. Such a pane restores as a plain terminal
// session, and the next save no longer writes those columns.
#[test]
fn test_sqlite_restores_terminal_pane_with_agent_state_as_plain_terminal() {
    use diesel::prelude::*;

    use crate::persistence::schema::terminal_panes;

    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let app_state = AppState {
        windows: vec![test_terminal_window_snapshot(true)],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    conn.batch_execute(
        r#"UPDATE terminal_panes
           SET input_config = '{"input_type":"AI","is_locked":true}',
               llm_model_override = '"some-model"',
               active_profile_id = '{"ServerId":"abcdefghijklmnopqrstuv"}',
               conversation_ids = '["550e8400-e29b-41d4-a716-446655440000","not a conversation id"]',
               active_conversation_id = '550e8400-e29b-41d4-a716-446655440000';"#,
    )
    .expect("writing state from an older build should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;
    assert_eq!(restored.windows.len(), 1);
    assert_eq!(restored.windows[0].tabs.len(), 1);
    assert_eq!(
        restored.windows[0].tabs[0].root,
        app_state.windows[0].tabs[0].root
    );

    save_app_state(&mut conn, &restored).expect("app state should save again");
    type AgentColumns = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let agent_columns: AgentColumns = terminal_panes::table
        .select((
            terminal_panes::input_config,
            terminal_panes::llm_model_override,
            terminal_panes::active_profile_id,
            terminal_panes::conversation_ids,
            terminal_panes::active_conversation_id,
        ))
        .first(&mut conn)
        .expect("terminal pane row should exist");
    assert_eq!(agent_columns, (None, None, None, None, None));
}

// A code pane opened from an agent action stored a source that this build no longer knows.
// It is read back without a source, which makes the pane group skip it on restore.
#[test]
fn test_sqlite_reads_code_pane_with_removed_source_without_a_source() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let mut window = test_terminal_window_snapshot(true);
    window.tabs[0].root = PaneNodeSnapshot::Leaf(LeafSnapshot {
        is_focused: true,
        custom_vertical_tabs_title: None,
        contents: LeafContents::Code(CodePaneSnapShot::Local {
            tabs: vec![CodePaneTabSnapshot {
                path: Some(PathBuf::from("/tmp/main.rs")),
            }],
            active_tab_index: 0,
            source: Some(CodeSource::Finder {
                path: PathBuf::from("/tmp/main.rs"),
            }),
        }),
    });
    let app_state = AppState {
        windows: vec![window],
        active_window_index: Some(0),
        block_lists: Default::default(),
    };
    save_app_state(&mut conn, &app_state).expect("app state should save");

    conn.batch_execute(r#"UPDATE code_panes SET source_data = '{"AIAction":{"id":"toolu_01"}}';"#)
        .expect("writing state from an older build should succeed");

    let restored = read_sqlite_data(&mut conn, None)
        .expect("app state should load")
        .app_state;
    let PaneNodeSnapshot::Leaf(LeafSnapshot {
        contents: LeafContents::Code(CodePaneSnapShot::Local { source, .. }),
        ..
    }) = &restored.windows[0].tabs[0].root
    else {
        panic!("the code pane should still be read");
    };
    assert_eq!(*source, None);
}

/// Rows for AI-only cloud objects written by older builds (e.g. rules, and Agent Mode "prompt"
/// workflows) stay in the database, but are skipped when cloud objects are loaded. Supported
/// objects next to them still load.
#[test]
fn test_sqlite_skips_ai_only_cloud_objects_from_older_builds() {
    use diesel::prelude::*;

    use crate::cloud_object::model::generic_string_model::GenericStringModel;
    use crate::cloud_object::{CloudObjectMetadata, GenericCloudObject};
    use crate::persistence::schema::{object_metadata, workflows};
    use crate::server::ids::SyncId;
    use crate::workflows::workflow::Workflow;
    use crate::workflows::workflow_enum::WorkflowEnum;
    use crate::workflows::{CloudWorkflow, CloudWorkflowModel};

    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let database_path = tempdir.path().join("warp.sqlite");
    let mut conn = setup_database(&database_path).expect("database should initialize");

    let permissions = || CloudObjectPermissions {
        owner: Owner::mock_current_user(),
        guests: Vec::new(),
        permissions_last_updated_ts: None,
        anyone_with_link: None,
    };
    let workflow_enum = |name: &str| -> Box<dyn super::CloudStringObject> {
        let json = format!(
            r#"{{"name":"{name}","is_shared":false,"variants":{{"Static":["dev","prod"]}}}}"#
        );
        Box::new(GenericCloudObject::new(
            SyncId::ClientId(ClientId::new()),
            GenericStringModel::new(
                serde_json::from_str::<WorkflowEnum>(&json)
                    .expect("workflow enum should deserialize"),
            ),
            CloudObjectMetadata::mock(),
            permissions(),
        ))
    };
    let workflow = |name: &str| {
        CloudWorkflow::new(
            SyncId::ClientId(ClientId::new()),
            CloudWorkflowModel::new(Workflow::new(name, "echo hi")),
            CloudObjectMetadata::mock(),
            permissions(),
        )
    };

    super::upsert_generic_string_objects(
        &mut conn,
        vec![workflow_enum("kept"), workflow_enum("was a rule")],
    )
    .expect("generic string objects should be saved");
    super::workflow_persistence::upsert_workflows(
        &mut conn,
        vec![workflow("kept"), workflow("was a prompt")],
    )
    .expect("workflows should be saved");

    // Rewrite the second object of each kind into what an older build stored for an AI rule and
    // for an Agent Mode prompt.
    let rule_metadata_id: i32 = object_metadata::table
        .filter(object_metadata::object_type.like("GENERIC_STRING_%"))
        .select(object_metadata::id)
        .order(object_metadata::id.desc())
        .first(&mut conn)
        .expect("generic string object metadata should exist");
    diesel::update(object_metadata::table.filter(object_metadata::id.eq(rule_metadata_id)))
        .set(object_metadata::object_type.eq("GENERIC_STRING_JSON_AIFACT"))
        .execute(&mut conn)
        .expect("metadata should be updated");
    let prompt_id: i32 = workflows::table
        .select(workflows::id)
        .order(workflows::id.desc())
        .first(&mut conn)
        .expect("workflow should exist");
    diesel::update(workflows::table.filter(workflows::id.eq(prompt_id)))
        .set(workflows::data.eq(
            r#"{"type":"agent_mode","name":"was a prompt","query":"do something","arguments":[]}"#,
        ))
        .execute(&mut conn)
        .expect("workflow should be updated");

    let restored = read_sqlite_data(&mut conn, None).expect("persisted data should load");
    // Only the kept workflow enum and the kept workflow are loaded.
    let mut names: Vec<_> = restored
        .cloud_objects
        .iter()
        .map(|object| object.display_name())
        .collect();
    names.sort();
    assert_eq!(names, vec!["WorkflowEnum".to_string(), "kept".to_string()]);
}
