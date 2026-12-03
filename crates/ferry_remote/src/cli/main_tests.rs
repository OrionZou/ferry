use super::*;

#[test]
fn sessions_table_lines_up() {
    std::env::set_var("LANG", "en_US.UTF-8");
    let sessions = vec![
        SessionInfo {
            name: "work".into(),
            shell: "/bin/zsh".into(),
            created_unix: 1000,
            last_output_unix: 4600,
            attached_clients: 1,
            busy: false,
            exited: false,
            exit_code: None,
            ended_unix: None,
            integrated: false,
            reclaim_at_unix: None,
        },
        SessionInfo {
            name: "build-long".into(),
            shell: "/bin/bash".into(),
            created_unix: 0,
            last_output_unix: 4630,
            attached_clients: 0,
            busy: true,
            exited: false,
            exit_code: None,
            ended_unix: None,
            integrated: false,
            reclaim_at_unix: None,
        },
    ];
    assert_eq!(
        sessions_table(&sessions, 4660),
        "\
SESSION     STATE    ATTACHED  CREATED  LAST OUTPUT  SHELL
work        idle     1         1h ago   1m ago       /bin/zsh
build-long  running  0         1h ago   30s ago      /bin/bash
"
    );
    assert_eq!(sessions_table(&[], 0), "No sessions.\n");

    let ended = vec![SessionInfo {
        name: "old".into(),
        shell: "/bin/sh".into(),
        created_unix: 0,
        last_output_unix: 60,
        attached_clients: 0,
        busy: false,
        exited: true,
        exit_code: Some(129),
        ended_unix: Some(60),
        integrated: false,
        reclaim_at_unix: None,
    }];
    assert!(sessions_table(&ended, 120).contains("old      exited (129)"));
}
