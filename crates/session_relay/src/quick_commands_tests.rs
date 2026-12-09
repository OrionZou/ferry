use super::*;

fn row(name: &str, host: &str, command: &str) -> CommandRow {
    CommandRow {
        name: name.to_owned(),
        host: host.to_owned(),
        command: command.to_owned(),
    }
}

#[test]
fn first_sync_combines_both_sides() {
    let local = [row("dep", "mac", "./deploy.sh")];
    let remote = [row("st", "*", "git status")];
    let merge = merge(&[], &local, &remote);
    assert_eq!(merge.synced.rows, vec![local[0].clone(), remote[0].clone()]);
    assert_eq!(merge.synced.account, merge.synced.rows);
    assert_eq!(merge.upload, vec![local[0].clone()]);
    assert!(merge.remove.is_empty());
}

#[test]
fn first_sync_prefers_the_account_on_a_clash() {
    let merge = merge(&[], &[row("dep", "mac", "a")], &[row("dep", "mac", "b")]);
    assert_eq!(merge.synced.rows, vec![row("dep", "mac", "b")]);
    assert!(merge.upload.is_empty());
}

#[test]
fn nothing_changed_does_nothing() {
    let rows = [row("dep", "mac", "a")];
    let merge = merge(&rows, &rows, &rows);
    assert_eq!(merge.synced.rows, rows.to_vec());
    assert!(merge.upload.is_empty() && merge.remove.is_empty());
}

#[test]
fn takes_changes_from_either_side() {
    let base = [row("a", "*", "1"), row("b", "*", "2")];
    let local = [row("a", "*", "1 changed"), row("b", "*", "2")];
    let remote = [row("a", "*", "1"), row("b", "*", "2 changed")];
    let merge = merge(&base, &local, &remote);
    assert_eq!(
        merge.synced.rows,
        vec![row("a", "*", "1 changed"), row("b", "*", "2 changed")]
    );
    assert_eq!(merge.upload, vec![row("a", "*", "1 changed")]);
    assert!(merge.remove.is_empty());
}

#[test]
fn removals_carry_over() {
    let base = [row("a", "*", "1"), row("b", "*", "2")];
    // Removed here: removed from the account.
    let merge_here = merge(&base, &[row("b", "*", "2")], &base);
    assert_eq!(merge_here.remove, vec![row("a", "*", "1")]);
    assert_eq!(merge_here.synced.rows, vec![row("b", "*", "2")]);
    // Removed elsewhere: removed here.
    let merge_there = merge(&base, &base, &[row("a", "*", "1")]);
    assert_eq!(merge_there.synced.rows, vec![row("a", "*", "1")]);
    assert!(merge_there.upload.is_empty() && merge_there.remove.is_empty());
}

#[test]
fn an_edit_beats_a_removal() {
    let base = [row("a", "*", "1")];
    let edited_here = merge(&base, &[row("a", "*", "2")], &[]);
    assert_eq!(edited_here.synced.rows, vec![row("a", "*", "2")]);
    assert_eq!(edited_here.upload, vec![row("a", "*", "2")]);

    let edited_there = merge(&base, &[], &[row("a", "*", "2")]);
    assert_eq!(edited_there.synced.rows, vec![row("a", "*", "2")]);
    assert!(edited_there.upload.is_empty() && edited_there.remove.is_empty());
}

#[test]
fn both_edited_takes_the_account() {
    let merge = merge(
        &[row("a", "*", "1")],
        &[row("a", "*", "here")],
        &[row("a", "*", "there")],
    );
    assert_eq!(merge.synced.rows, vec![row("a", "*", "there")]);
    assert!(merge.upload.is_empty());
}

#[test]
fn hosts_match_without_case_or_local_suffix() {
    let base = [row("a", "orion-mac", "1")];
    let local = [row("a", "Orion-Mac.local", "2")];
    let remote = [row("a", "orion-mac", "1")];
    let merge = merge(&base, &local, &remote);
    assert_eq!(merge.upload, vec![row("a", "Orion-Mac.local", "2")]);
    // The account's copy under the other spelling goes, so it does not come back as a second
    // row.
    assert_eq!(merge.remove, vec![row("a", "orion-mac", "1")]);
    assert_eq!(merge.synced.rows, local.to_vec());
}

#[test]
fn incomplete_rows_stay_local_in_place() {
    let local = [
        row("", "*", "half typed"),
        row("a", "*", "1"),
        row("two words", "*", "x"),
        row("b", "*", ""),
    ];
    let merge = merge(&[], &local, &[]);
    assert_eq!(merge.synced.rows, local.to_vec());
    assert_eq!(merge.upload, vec![row("a", "*", "1")]);
    assert_eq!(merge.synced.account, vec![row("a", "*", "1")]);
}

#[test]
fn renaming_a_row_replaces_it_in_the_account() {
    let base = [row("dep", "*", "x")];
    let merge = merge(&base, &[row("deploy", "*", "x")], &base);
    assert_eq!(merge.upload, vec![row("deploy", "*", "x")]);
    assert_eq!(merge.remove, vec![row("dep", "*", "x")]);
    assert_eq!(merge.synced.account, vec![row("deploy", "*", "x")]);
}

#[test]
fn duplicate_account_rows_go() {
    let remote = [row("a", "Mac", "1"), row("a", "mac", "1")];
    let merge = merge(&[row("a", "mac", "1")], &[row("a", "mac", "1")], &remote);
    assert_eq!(merge.remove, vec![row("a", "mac", "1")]);
    assert_eq!(merge.synced.rows, vec![row("a", "mac", "1")]);
}

#[test]
fn reads_rows_from_the_service() {
    let rows: Vec<CommandRow> = serde_json::from_value(serde_json::json!([
        {"name": "dep", "host": "*", "command": "./deploy.sh"}
    ]))
    .unwrap();
    assert_eq!(rows, vec![row("dep", "*", "./deploy.sh")]);
}
