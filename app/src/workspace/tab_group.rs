//! Tab group data model. Gated at runtime by `FeatureFlag::GroupedTabs`.

use std::collections::HashMap;

use uuid::Uuid;
use warpui::elements::DraggableState;

use crate::tab::SelectedTabColor;

/// Stable identity for a tab group.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TabGroupId(pub Uuid);

impl TabGroupId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for TabGroupId {
    fn default() -> Self {
        Self::new()
    }
}

/// A named group of tabs in the vertical tabs panel.
/// Member tabs reference their group via `TabData::group_id`.
#[derive(Clone)]
pub struct TabGroup {
    pub id: TabGroupId,
    pub name: Option<String>,
    pub color: SelectedTabColor,
    pub collapsed: bool,
    pub draggable_state: DraggableState,
    /// True when this whole group is pinned to the front of the tab list.
    pub pinned: bool,
    /// The remote host whose tabs the group keeps together, for a group Ferry made. New
    /// tabs opened from such a group do not join it, and see [`is_host_group`].
    pub remote_host: Option<String>,
}

/// Whether `group_id` is a remote host's tab group. Such a group holds the host's sessions
/// only, which Ferry puts there: they stay in it (they can be reordered within it), and other
/// tabs can't join it.
pub fn is_host_group(
    tab_groups: &HashMap<TabGroupId, TabGroup>,
    group_id: Option<TabGroupId>,
) -> bool {
    group_id
        .and_then(|id| tab_groups.get(&id))
        .is_some_and(|group| group.remote_host.is_some())
}

impl TabGroup {
    /// Creates a new, untitled, expanded tab group with a fresh id.
    pub fn new() -> Self {
        Self {
            id: TabGroupId::new(),
            name: None,
            color: SelectedTabColor::default(),
            collapsed: false,
            draggable_state: Default::default(),
            pinned: false,
            remote_host: None,
        }
    }
}

impl Default for TabGroup {
    fn default() -> Self {
        Self::new()
    }
}
