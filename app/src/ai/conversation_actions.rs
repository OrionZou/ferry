//! Types describing how agent conversations are forked and restored.

use crate::ai::agent::conversation::AIConversationId;
use crate::ai::agent::AIAgentExchangeId;

/// Specifies where a forked conversation should be opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ForkedConversationDestination {
    /// Open the forked conversation in a new pane (split to the right).
    #[default]
    SplitPane,
    /// Open the forked conversation in the current pane, replacing the current view.
    CurrentPane,
    /// Open the forked conversation in a new tab.
    NewTab,
}

impl ForkedConversationDestination {
    pub fn is_new_tab(&self) -> bool {
        matches!(self, Self::NewTab)
    }

    pub fn is_split_pane(&self) -> bool {
        matches!(self, Self::SplitPane)
    }

    pub fn is_current_pane(&self) -> bool {
        matches!(self, Self::CurrentPane)
    }
}

/// Specifies the exchange at which to fork an AI conversation.
#[derive(Debug, Clone, Copy)]
pub struct ForkFromExchange {
    pub exchange_id: AIAgentExchangeId,
    /// When true, the fork stops immediately after this exchange without extending
    /// to the next user query boundary.
    pub fork_from_exact_exchange: bool,
}

/// Parameters for forking an AI conversation.
pub struct ForkAIConversationParams {
    pub conversation_id: AIConversationId,
    /// When Some, fork from the given response (or exchange if `fork_from_exact_exchange` is true).
    pub fork_from_exchange: Option<ForkFromExchange>,
    pub summarize_after_fork: bool,
    pub summarization_prompt: Option<String>,
    pub initial_prompt: Option<String>,
    pub destination: ForkedConversationDestination,
}

/// Specifies how to restore a conversation when it's not already open in a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum RestoreConversationLayout {
    /// Restore the conversation into the currently active pane.
    ActivePane,
    /// Restore the conversation in a new split pane.
    SplitPane,
    /// Restore the conversation in a new tab.
    #[default]
    NewTab,
}
