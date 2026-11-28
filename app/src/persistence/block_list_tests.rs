//! Unit tests for restoring persisted block list rows in [`super`].

use super::{restorable_block_list_items, Block};
use crate::terminal::model::block::SerializedBlockListItem;

/// A block row as written by a build that still had AI features.
fn persisted_block(
    block_id: &str,
    ai_metadata: Option<&str>,
    agent_view_visibility: Option<&str>,
) -> Block {
    Block {
        id: Some(1),
        pane_leaf_uuid: vec![1, 2, 3],
        stylized_command: b"echo hello".to_vec(),
        stylized_output: b"hello".to_vec(),
        pwd: Some("/tmp".to_owned()),
        git_branch: None,
        git_branch_name: None,
        virtual_env: None,
        conda_env: None,
        exit_code: 0,
        did_execute: true,
        completed_ts: None,
        start_ts: None,
        ps1: None,
        honor_ps1: false,
        shell: None,
        user: None,
        host: None,
        is_background: false,
        rprompt: None,
        prompt_snapshot: None,
        block_id: block_id.to_owned(),
        ai_metadata: ai_metadata.map(str::to_owned),
        is_local: Some(true),
        agent_view_visibility: agent_view_visibility.map(str::to_owned),
    }
}

fn restored_block_ids(blocks: Vec<Block>) -> Vec<String> {
    restorable_block_list_items(blocks)
        .into_iter()
        .map(|item| match item {
            SerializedBlockListItem::Command { block } => block.id.to_string(),
        })
        .collect()
}

#[test]
fn plain_command_block_rows_are_restored() {
    let blocks = vec![
        persisted_block("plain", None, None),
        // Some old builds wrote a JSON `null` instead of leaving the column empty.
        persisted_block("null-metadata", Some("null"), None),
        // Unparseable metadata never marked a block as agent-run.
        persisted_block("garbage-metadata", Some("not json"), None),
    ];

    assert_eq!(
        restored_block_ids(blocks),
        vec!["plain", "null-metadata", "garbage-metadata"]
    );
}

#[test]
fn agent_run_command_block_rows_are_skipped() {
    let blocks = vec![
        persisted_block("before", None, None),
        persisted_block(
            "agent-requested",
            Some(
                r#"{"requested_command_action_id":"toolu_123","conversation_id":"4f6f2c6e-8f2b-4c0e-9d57-0e3b1d3c2a11"}"#,
            ),
            None,
        ),
        // Oldest format: the action id was stored under `action_id`.
        persisted_block(
            "agent-requested-legacy",
            Some(r#"{"action_id":null,"conversation_id":"4f6f2c6e-8f2b-4c0e-9d57-0e3b1d3c2a11"}"#),
            None,
        ),
        persisted_block("after", None, None),
    ];

    assert_eq!(restored_block_ids(blocks), vec!["before", "after"]);
}

#[test]
fn agent_view_visibility_on_old_rows_is_ignored() {
    let blocks = vec![
        persisted_block(
            "attached-as-context",
            None,
            Some(
                r#"{"Terminal":{"pending_conversation_ids":[],"conversation_ids":["4f6f2c6e-8f2b-4c0e-9d57-0e3b1d3c2a11"]}}"#,
            ),
        ),
        // A command the user ran themselves while inside an agent view.
        persisted_block(
            "run-in-agent-view",
            None,
            Some(
                r#"{"Agent":{"origin_conversation_id":"4f6f2c6e-8f2b-4c0e-9d57-0e3b1d3c2a11","pending_other_conversation_ids":[],"other_conversation_ids":[]}}"#,
            ),
        ),
        persisted_block("unparseable-visibility", None, Some("{")),
    ];

    assert_eq!(
        restored_block_ids(blocks),
        vec![
            "attached-as-context",
            "run-in-agent-view",
            "unparseable-visibility"
        ]
    );
}
