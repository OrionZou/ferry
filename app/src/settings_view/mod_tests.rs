use settings_page::MatchData;

use super::*;

// ── SettingsSection classification ──────────────────────────────────────────

#[test]
fn code_subpages_are_identified() {
    assert!(SettingsSection::EditorAndCodeReview.is_code_subpage());
    assert!(SettingsSection::EditorAndCodeReview.is_subpage());

    assert!(!SettingsSection::Code.is_code_subpage());
    assert!(!SettingsSection::Code.is_subpage());
    assert!(!SettingsSection::Account.is_subpage());
    assert!(!SettingsSection::Appearance.is_subpage());
}

#[test]
fn code_subpages_map_to_code_backing_page() {
    assert_eq!(
        SettingsSection::EditorAndCodeReview.parent_page_section(),
        SettingsSection::Code
    );
}

#[test]
fn non_subpage_sections_map_to_themselves() {
    for section in [
        SettingsSection::About,
        SettingsSection::Account,
        SettingsSection::Appearance,
        SettingsSection::Features,
        SettingsSection::Keybindings,
        SettingsSection::Privacy,
        SettingsSection::Teams,
        SettingsSection::Code,
    ] {
        assert_eq!(section.parent_page_section(), section);
    }
}

#[test]
fn code_subpages_list_contains_only_code_subpages() {
    let subpages = SettingsSection::code_subpages();
    assert_eq!(subpages, [SettingsSection::EditorAndCodeReview]);
    assert!(subpages.iter().all(SettingsSection::is_code_subpage));
}

// ── MatchData behavior ──────────────────────────────────────────────────────

#[test]
fn match_data_uncounted_true_is_truthy() {
    assert!(MatchData::Uncounted(true).is_truthy());
}

#[test]
fn match_data_uncounted_false_is_not_truthy() {
    assert!(!MatchData::Uncounted(false).is_truthy());
}

#[test]
fn match_data_countable_nonzero_is_truthy() {
    assert!(MatchData::Countable(3).is_truthy());
    assert!(MatchData::Countable(1).is_truthy());
}

#[test]
fn match_data_countable_zero_is_not_truthy() {
    assert!(!MatchData::Countable(0).is_truthy());
}

// ── Display / FromStr round-trip ────────────────────────────────────────────

#[test]
fn subpage_display_names_are_correct() {
    assert_eq!(
        SettingsSection::EditorAndCodeReview.to_string(),
        "Editor and Code Review"
    );
}

#[test]
fn subpage_from_str_parses_display_names() {
    assert_eq!(
        SettingsSection::from_str("Editor and Code Review"),
        Ok(SettingsSection::EditorAndCodeReview)
    );
    assert_eq!(
        SettingsSection::from_str("EditorAndCodeReview"),
        Ok(SettingsSection::EditorAndCodeReview)
    );
}

// Saved state and deep links from older builds can name settings pages that no longer exist
// (the AI, MCP, billing, environments and API key pages). Those names must be rejected rather
// than panic, so that callers fall back to the default page.
#[test]
fn removed_sections_do_not_parse_and_fall_back_to_the_default_page() {
    for removed in [
        "AI",
        "Oz",
        "Warp Agent",
        "Profiles",
        "AgentProfiles",
        "MCP Servers",
        "MCP servers",
        "AgentMCPServers",
        "Knowledge",
        "Third party CLI agents",
        "ThirdPartyCLIAgents",
        "Billing and usage",
        "Indexing and projects",
        "CodeIndexing",
        "CloudEnvironments",
        "Oz Cloud API Keys",
        "OzCloudAPIKeys",
    ] {
        assert_eq!(SettingsSection::from_str(removed), Err(()), "{removed}");
        assert_eq!(
            SettingsSection::from_str(removed).ok().unwrap_or_default(),
            SettingsSection::Appearance,
            "{removed}"
        );
    }
}

#[test]
fn code_backing_section_resolves_to_its_only_subpage() {
    assert_eq!(SettingsSection::from_str("Code"), Ok(SettingsSection::Code));
    assert_eq!(
        SettingsSection::Code.parent_page_section(),
        SettingsSection::Code
    );
}

// The umbrella and search-filter logic below is generic over sections, so these tests group
// arbitrary sections into umbrellas with several subpages to exercise it. The first umbrella
// starts with a real subpage (`EditorAndCodeReview`, backed by the `Code` page); the other
// sections stand in for subpages and are backed by their own pages.
const FIRST_UMBRELLA: &[SettingsSection] = &[
    SettingsSection::EditorAndCodeReview,
    SettingsSection::Features,
    SettingsSection::Keybindings,
    SettingsSection::Privacy,
    SettingsSection::Scripting,
];
const SECOND_UMBRELLA: &[SettingsSection] =
    &[SettingsSection::SharedBlocks, SettingsSection::WarpDrive];
const THIRD_UMBRELLA: &[SettingsSection] = &[SettingsSection::Warpify, SettingsSection::About];

// ── Subpage search filter simulation ────────────────────────────────────────
// These tests simulate the per-subpage search filtering logic used in
// handle_search_editor_event: each subpage should only be visible if its
// own widgets' search terms match, not if a sibling subpage's terms match.

/// Helper: given a map of subpage→MatchData, returns which subpages are visible.
fn visible_subpages(
    subpage_filter: &HashMap<SettingsSection, MatchData>,
    subpages: &[SettingsSection],
) -> Vec<SettingsSection> {
    subpages
        .iter()
        .filter(|s| {
            subpage_filter
                .get(s)
                .map(|md| md.is_truthy())
                .unwrap_or(false)
        })
        .copied()
        .collect()
}

#[test]
fn search_shows_only_the_matching_subpage() {
    // Simulate: a search matched the Privacy subpage but not others.
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(1));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    let visible = visible_subpages(&filter, FIRST_UMBRELLA);

    assert_eq!(visible, vec![SettingsSection::Privacy]);
}

#[test]
fn search_can_match_several_subpages() {
    // The query appears in both the Features and Scripting search terms.
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(2));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(0));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(1));

    let visible = visible_subpages(&filter, FIRST_UMBRELLA);

    assert!(visible.contains(&SettingsSection::Features));
    assert!(visible.contains(&SettingsSection::Scripting));
    assert!(!visible.contains(&SettingsSection::EditorAndCodeReview));
    assert!(!visible.contains(&SettingsSection::Privacy));
}

#[test]
fn empty_search_shows_no_subpages_in_filter() {
    // When search is cleared, subpage_filter is empty — all subpages fall back
    // to their backing page visibility (Uncounted(true) by default).
    let filter: HashMap<SettingsSection, MatchData> = HashMap::new();

    let visible = visible_subpages(&filter, FIRST_UMBRELLA);

    // No entries in filter means no subpage-specific filtering; all return false
    // from the filter map. The actual rendering code falls back to the backing
    // page's pages_filter which defaults to Uncounted(true).
    assert!(visible.is_empty());
}

#[test]
fn search_with_no_matches_hides_all_subpages() {
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(0));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    let visible = visible_subpages(&filter, FIRST_UMBRELLA);

    assert!(visible.is_empty());
}

/// Helper: check if an umbrella should be visible given a subpage filter.
fn umbrella_visible(
    subpage_filter: &HashMap<SettingsSection, MatchData>,
    umbrella_subpages: &[SettingsSection],
) -> bool {
    umbrella_subpages.iter().any(|s| {
        subpage_filter
            .get(s)
            .map(|md| md.is_truthy())
            .unwrap_or(false)
    })
}

#[test]
fn umbrella_hidden_when_no_subpages_match() {
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(0));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    assert!(!umbrella_visible(&filter, FIRST_UMBRELLA));
}

// ── cycle_pages search filter ────────────────────────────────────────────────
// These tests validate the logic added to cycle_pages() to ensure arrow key
// navigation respects the active search filter.

/// Mirrors the filter predicate used in cycle_pages() when search is active.
fn section_passes_nav_filter(
    section: SettingsSection,
    subpage_filter: &HashMap<SettingsSection, MatchData>,
    pages_filter: &[(SettingsSection, MatchData)],
) -> bool {
    if let Some(md) = subpage_filter.get(&section) {
        md.is_truthy()
    } else {
        let backing = section.parent_page_section();
        pages_filter
            .iter()
            .any(|(s, md)| *s == backing && md.is_truthy())
    }
}

#[test]
fn nav_filter_includes_matching_subpage_and_excludes_others() {
    let mut subpage_filter = HashMap::new();
    subpage_filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    subpage_filter.insert(SettingsSection::Features, MatchData::Countable(0));
    subpage_filter.insert(SettingsSection::Privacy, MatchData::Countable(1));
    subpage_filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    // No page-level filter entries needed since all first-umbrella subpages have subpage_filter entries.
    let pages_filter: Vec<(SettingsSection, MatchData)> = vec![];

    assert!(!section_passes_nav_filter(
        SettingsSection::EditorAndCodeReview,
        &subpage_filter,
        &pages_filter
    ));
    assert!(!section_passes_nav_filter(
        SettingsSection::Features,
        &subpage_filter,
        &pages_filter
    ));
    assert!(section_passes_nav_filter(
        SettingsSection::Privacy,
        &subpage_filter,
        &pages_filter
    ));
    assert!(!section_passes_nav_filter(
        SettingsSection::Scripting,
        &subpage_filter,
        &pages_filter
    ));
}

#[test]
fn nav_filter_falls_back_to_pages_filter_for_top_level_pages() {
    // Top-level pages (Account, Appearance, etc.) have no subpage_filter entry.
    // They fall back to pages_filter using parent_page_section() == themselves.
    let subpage_filter: HashMap<SettingsSection, MatchData> = HashMap::new();
    let pages_filter = vec![
        (SettingsSection::Account, MatchData::Uncounted(true)),
        (SettingsSection::Appearance, MatchData::Countable(0)),
        (SettingsSection::Features, MatchData::Uncounted(true)),
    ];

    assert!(section_passes_nav_filter(
        SettingsSection::Account,
        &subpage_filter,
        &pages_filter
    ));
    assert!(!section_passes_nav_filter(
        SettingsSection::Appearance,
        &subpage_filter,
        &pages_filter
    ));
    assert!(section_passes_nav_filter(
        SettingsSection::Features,
        &subpage_filter,
        &pages_filter
    ));
}

#[test]
fn umbrella_visible_when_any_subpage_matches() {
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(1));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    assert!(umbrella_visible(&filter, FIRST_UMBRELLA));
}

// ── Search auto-select simulation ───────────────────────────────────────────
// These tests simulate the auto-select logic in handle_search_editor_event:
// when the current subpage is filtered out by search, the view should jump
// to the first visible subpage or page.

/// Simulates the "is current still visible" check from the search handler.
/// Returns true if `current` is still visible given the subpage_filter and
/// a list of (backing_section, is_truthy) pairs for pages_filter.
fn is_current_visible(
    current: SettingsSection,
    subpage_filter: &HashMap<SettingsSection, MatchData>,
    pages_visible: &[(SettingsSection, bool)],
) -> bool {
    if let Some(md) = subpage_filter.get(&current) {
        return md.is_truthy();
    }
    let backing = current.parent_page_section();
    pages_visible
        .iter()
        .any(|(section, visible)| *section == backing && *visible)
}

/// Simulates finding the first visible section from the nav_items order.
fn first_visible_section(
    nav_order: &[SettingsSection],
    subpage_filter: &HashMap<SettingsSection, MatchData>,
    pages_visible: &[(SettingsSection, bool)],
) -> Option<SettingsSection> {
    nav_order.iter().copied().find(|section| {
        if let Some(md) = subpage_filter.get(section) {
            md.is_truthy()
        } else {
            let backing = section.parent_page_section();
            pages_visible
                .iter()
                .any(|(s, visible)| *s == backing && *visible)
        }
    })
}

#[test]
fn auto_select_jumps_away_from_filtered_out_subpage() {
    // User is on Privacy, searches for something that matches Features but not Privacy.
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(2));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(0));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(1));

    let current = SettingsSection::Privacy;
    assert!(
        !is_current_visible(current, &filter, &[]),
        "Privacy should not be visible when it has 0 matches"
    );

    // The nav order: EditorAndCodeReview, Features, ..., Privacy, Scripting
    let nav_order = FIRST_UMBRELLA;
    let first = first_visible_section(nav_order, &filter, &[]);
    assert_eq!(
        first,
        Some(SettingsSection::Features),
        "Should auto-select Profiles as the first visible subpage"
    );
}

#[test]
fn auto_select_stays_on_current_when_it_matches() {
    // User is on Privacy, searches for something that matches Privacy.
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(1));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    let current = SettingsSection::Privacy;
    assert!(
        is_current_visible(current, &filter, &[]),
        "Privacy should remain visible when it has matches"
    );
}

#[test]
fn auto_select_falls_back_to_top_level_page_when_no_subpages_match() {
    // All first-umbrella subpages filtered out, but Account (top-level) is still visible.
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));
    filter.insert(SettingsSection::Privacy, MatchData::Countable(0));
    filter.insert(SettingsSection::Scripting, MatchData::Countable(0));

    let pages_visible = vec![
        (SettingsSection::Account, true),
        (SettingsSection::Code, false),
    ];

    // Nav order includes top-level Account before the first-umbrella subpages.
    let nav_order = vec![
        SettingsSection::Account,
        SettingsSection::EditorAndCodeReview,
        SettingsSection::Features,
        SettingsSection::Privacy,
        SettingsSection::Scripting,
    ];

    let first = first_visible_section(&nav_order, &filter, &pages_visible);
    assert_eq!(
        first,
        Some(SettingsSection::Account),
        "Should fall back to Account when no subpages match"
    );
}

#[test]
fn auto_select_with_no_matches_anywhere() {
    let mut filter = HashMap::new();
    filter.insert(
        SettingsSection::EditorAndCodeReview,
        MatchData::Countable(0),
    );
    filter.insert(SettingsSection::Features, MatchData::Countable(0));

    let pages_visible = vec![
        (SettingsSection::Account, false),
        (SettingsSection::Code, false),
    ];

    let nav_order = vec![
        SettingsSection::Account,
        SettingsSection::EditorAndCodeReview,
        SettingsSection::Features,
    ];

    let first = first_visible_section(&nav_order, &filter, &pages_visible);
    assert_eq!(
        first, None,
        "No section should be selected when nothing matches"
    );
}

// ── Collapsed umbrella nav-stop behavior ────────────────────────────────────
// Verify that arrow-key navigation lands on a collapsed umbrella as a single
// stop (and activates it by jumping to the first subpage, which auto-expands
// the umbrella) instead of silently skipping over it.

use nav::{SettingsNavItem, SettingsUmbrella};

/// Builds a nav-items layout with top-level pages and several multi-subpage umbrellas,
/// so tests exercise realistic nav orders.
fn realistic_nav_items() -> Vec<SettingsNavItem> {
    vec![
        SettingsNavItem::Page(SettingsSection::Account),
        SettingsNavItem::Umbrella(SettingsUmbrella::new("First", FIRST_UMBRELLA.to_vec())),
        SettingsNavItem::Page(SettingsSection::Referrals),
        SettingsNavItem::Umbrella(SettingsUmbrella::new("Second", SECOND_UMBRELLA.to_vec())),
        SettingsNavItem::Umbrella(SettingsUmbrella::new("Third", THIRD_UMBRELLA.to_vec())),
        SettingsNavItem::Page(SettingsSection::Teams),
    ]
}

/// Mutably flips an umbrella's `expanded` flag at `nav_index`.
fn set_expanded(nav_items: &mut [SettingsNavItem], nav_index: usize, expanded: bool) {
    if let Some(SettingsNavItem::Umbrella(u)) = nav_items.get_mut(nav_index) {
        u.expanded = expanded;
    } else {
        panic!("nav_items[{nav_index}] is not an Umbrella");
    }
}

#[test]
fn collapsed_umbrella_is_a_single_nav_stop() {
    let nav_items = realistic_nav_items();
    // All umbrellas default to collapsed.
    let stops = build_nav_stops(&nav_items, |_| true);

    // Expect: Account, <first umbrella>, Referrals, <second umbrella>,
    // <third umbrella>, Teams.
    assert_eq!(stops.len(), 6);
    assert!(matches!(
        stops[0],
        NavStop::Section(SettingsSection::Account)
    ));
    assert!(matches!(
        stops[1],
        NavStop::CollapsedUmbrella {
            nav_index: 1,
            first_subpage: SettingsSection::EditorAndCodeReview,
            last_subpage: SettingsSection::Scripting,
        }
    ));
    assert!(matches!(
        stops[2],
        NavStop::Section(SettingsSection::Referrals)
    ));
    assert!(matches!(
        stops[3],
        NavStop::CollapsedUmbrella {
            nav_index: 3,
            first_subpage: SettingsSection::SharedBlocks,
            last_subpage: SettingsSection::WarpDrive,
        }
    ));
    assert!(matches!(
        stops[4],
        NavStop::CollapsedUmbrella {
            nav_index: 4,
            first_subpage: SettingsSection::Warpify,
            last_subpage: SettingsSection::About,
        }
    ));
    assert!(matches!(stops[5], NavStop::Section(SettingsSection::Teams)));
}

#[test]
fn expanded_umbrella_produces_section_stop_per_subpage() {
    let mut nav_items = realistic_nav_items();
    // Expand the first umbrella so each of its subpages becomes a nav stop.
    set_expanded(&mut nav_items, 1, true);

    let stops = build_nav_stops(&nav_items, |_| true);

    // Expect: Account, EditorAndCodeReview, Features, Keybindings, Privacy,
    // Scripting, Referrals, <second umbrella>,
    // <third umbrella>, Teams.
    let sections: Vec<_> = stops
        .iter()
        .map(|s| match s {
            NavStop::Section(section) => format!("{section:?}"),
            NavStop::CollapsedUmbrella { nav_index, .. } => format!("Umbrella@{nav_index}"),
        })
        .collect();
    assert_eq!(
        sections,
        vec![
            "Account",
            "EditorAndCodeReview",
            "Features",
            "Keybindings",
            "Privacy",
            "Scripting",
            "Referrals",
            "Umbrella@3",
            "Umbrella@4",
            "Teams",
        ]
    );
}

#[test]
fn collapsed_umbrella_with_filtered_subpages_uses_first_visible_subpage() {
    // When a search filter hides the first subpage, activating the collapsed
    // umbrella should land on the *next* visible subpage (still auto-expanding).
    let nav_items = realistic_nav_items();

    let stops = build_nav_stops(&nav_items, |section| {
        // Hide EditorAndCodeReview (first first-umbrella subpage); keep the rest.
        section != SettingsSection::EditorAndCodeReview
    });

    let umbrella_stop = stops
        .iter()
        .find(|s| matches!(s, NavStop::CollapsedUmbrella { nav_index: 1, .. }))
        .expect("first umbrella should still be a collapsed stop");

    match umbrella_stop {
        NavStop::CollapsedUmbrella {
            first_subpage,
            last_subpage,
            ..
        } => {
            assert_eq!(
                *first_subpage,
                SettingsSection::Features,
                "EditorAndCodeReview is hidden by the filter, so the first visible subpage is Features"
            );
            assert_eq!(
                *last_subpage,
                SettingsSection::Scripting,
                "last_subpage is unaffected by hiding EditorAndCodeReview and should remain the last visible subpage"
            );
        }
        _ => unreachable!(),
    }
}

#[test]
fn umbrella_with_no_visible_subpages_is_skipped_entirely() {
    let nav_items = realistic_nav_items();

    let stops = build_nav_stops(&nav_items, |section| !FIRST_UMBRELLA.contains(&section));

    // The first umbrella's subpages are all first-umbrella subpages, so the entire
    // umbrella should be absent from the nav order.
    assert!(
        stops
            .iter()
            .all(|s| !matches!(s, NavStop::CollapsedUmbrella { nav_index: 1, .. })),
        "first umbrella should not appear when none of its subpages are visible"
    );
    // The still-visible Code / third umbrellas remain as stops.
    assert!(stops
        .iter()
        .any(|s| matches!(s, NavStop::CollapsedUmbrella { nav_index: 3, .. })));
    assert!(stops
        .iter()
        .any(|s| matches!(s, NavStop::CollapsedUmbrella { nav_index: 4, .. })));
}

#[test]
fn filtered_out_top_level_page_is_skipped() {
    let nav_items = realistic_nav_items();

    let stops = build_nav_stops(&nav_items, |section| section != SettingsSection::Teams);

    assert!(
        !stops
            .iter()
            .any(|s| matches!(s, NavStop::Section(SettingsSection::Teams))),
        "Teams should be filtered out entirely"
    );
    // But other pages remain.
    assert!(stops
        .iter()
        .any(|s| matches!(s, NavStop::Section(SettingsSection::Account))));
}

// ── current_stop_index ──────────────────────────────────────────────────────

#[test]
fn current_stop_index_matches_section_stop() {
    let nav_items = realistic_nav_items();
    let stops = build_nav_stops(&nav_items, |_| true);

    let idx = current_stop_index(&stops, &nav_items, SettingsSection::Referrals);
    assert_eq!(idx, Some(2));
}

#[test]
fn current_stop_index_maps_subpage_to_collapsed_umbrella() {
    // Edge case: the user manually collapsed the first umbrella while still
    // on one of its subpages. The collapsed umbrella should match as the
    // current stop so arrow-key cycling continues from the umbrella's position.
    let nav_items = realistic_nav_items();
    let stops = build_nav_stops(&nav_items, |_| true);

    let idx = current_stop_index(&stops, &nav_items, SettingsSection::Privacy);
    assert_eq!(
        idx,
        Some(1),
        "Privacy is under the collapsed first umbrella at nav_index 1"
    );
}

#[test]
fn current_stop_index_returns_none_when_section_is_not_present() {
    let nav_items = realistic_nav_items();
    // Filter out all first-umbrella subpages (and therefore the first umbrella) entirely.
    let stops = build_nav_stops(&nav_items, |section| !FIRST_UMBRELLA.contains(&section));

    // Privacy isn't directly in stops, and no remaining collapsed umbrella
    // contains it, so current_stop_index should return None.
    assert_eq!(
        current_stop_index(&stops, &nav_items, SettingsSection::Privacy),
        None
    );
}

// ── next_stop_index wrapping ────────────────────────────────────────────────

#[test]
fn next_stop_index_wraps_at_ends() {
    assert_eq!(next_stop_index(0, 3, CycleDirection::Up), 2);
    assert_eq!(next_stop_index(2, 3, CycleDirection::Down), 0);
    assert_eq!(next_stop_index(1, 3, CycleDirection::Up), 0);
    assert_eq!(next_stop_index(1, 3, CycleDirection::Down), 2);
}

#[test]
fn next_stop_index_handles_single_stop() {
    assert_eq!(next_stop_index(0, 1, CycleDirection::Up), 0);
    assert_eq!(next_stop_index(0, 1, CycleDirection::Down), 0);
}

// ── End-to-end cycling (no search) ──────────────────────────────────────────
// These tests simulate the sequence of nav-stop activations that would result
// from repeatedly pressing Down/Up, ensuring a collapsed umbrella is never
// skipped over.

/// Computes the section that would become active after applying the direction
/// once, starting from `current`. Mirrors the final target-resolution step in
/// `cycle_pages`.
fn simulate_cycle(
    nav_items: &[SettingsNavItem],
    stops: &[NavStop],
    current: SettingsSection,
    direction: CycleDirection,
) -> SettingsSection {
    let active = current_stop_index(stops, nav_items, current)
        .expect("current should exist in stops in these tests");
    let next = next_stop_index(active, stops.len(), direction);
    match stops[next] {
        NavStop::Section(section) => section,
        NavStop::CollapsedUmbrella {
            first_subpage,
            last_subpage,
            ..
        } => match direction {
            CycleDirection::Up => last_subpage,
            CycleDirection::Down => first_subpage,
        },
    }
}

#[test]
fn arrow_down_from_account_with_collapsed_umbrella_lands_on_first_subpage() {
    let nav_items = realistic_nav_items();
    let stops = build_nav_stops(&nav_items, |_| true);

    // Pressing Down from Account should auto-expand the first umbrella and select EditorAndCodeReview,
    // not skip over to Referrals.
    let next = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Account,
        CycleDirection::Down,
    );
    assert_eq!(next, SettingsSection::EditorAndCodeReview);
}

#[test]
fn arrow_up_from_next_page_with_collapsed_umbrella_lands_on_last_subpage() {
    let nav_items = realistic_nav_items();
    let stops = build_nav_stops(&nav_items, |_| true);

    // Pressing Up from Referrals should land on the collapsed first umbrella
    // umbrella, which resolves to Scripting (last visible subpage)
    // so the user continues moving in natural reading order rather than being
    // jumped back to the top of the umbrella.
    let next = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Referrals,
        CycleDirection::Up,
    );
    assert_eq!(next, SettingsSection::Scripting);
}

#[test]
fn arrow_up_into_collapsed_umbrella_respects_search_filter_for_last_subpage() {
    let nav_items = realistic_nav_items();
    // Hide the last two first-umbrella subpages; the last *visible* subpage of the
    // still-collapsed first umbrella should be Keybindings.
    let is_visible = |section: SettingsSection| {
        !matches!(
            section,
            SettingsSection::Privacy | SettingsSection::Scripting
        )
    };
    let stops = build_nav_stops(&nav_items, is_visible);

    // From Referrals, Up should land on the last *visible* first-umbrella subpage
    // (Keybindings), not on the filtered-out Privacy/Scripting
    // or on the first subpage EditorAndCodeReview.
    let next = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Referrals,
        CycleDirection::Up,
    );
    assert_eq!(next, SettingsSection::Keybindings);
}

#[test]
fn arrow_down_from_expanded_last_subpage_leaves_umbrella() {
    let mut nav_items = realistic_nav_items();
    set_expanded(&mut nav_items, 1, true); // expand the first umbrella
    let stops = build_nav_stops(&nav_items, |_| true);

    // Scripting is the last subpage of the first umbrella; Down should move to
    // Referrals (the next top-level page in the nav order).
    let next = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Scripting,
        CycleDirection::Down,
    );
    assert_eq!(next, SettingsSection::Referrals);
}

#[test]
fn arrow_down_across_adjacent_collapsed_umbrellas() {
    let nav_items = realistic_nav_items();
    // Both Code and third umbrellas are collapsed.
    let stops = build_nav_stops(&nav_items, |_| true);

    // From Referrals, Down should land on the first Code subpage
    // (second umbrella auto-expands).
    let next_after_billing = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Referrals,
        CycleDirection::Down,
    );
    assert_eq!(next_after_billing, SettingsSection::SharedBlocks);

    // From the second umbrella stop (i.e. the user is "on" SharedBlocks which
    // maps back to the collapsed umbrella), pressing Down again should land
    // on the third umbrella's first subpage.
    let next_after_code = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::SharedBlocks,
        CycleDirection::Down,
    );
    assert_eq!(next_after_code, SettingsSection::Warpify);
}

#[test]
fn arrow_down_collapsed_umbrella_respects_search_filter() {
    let nav_items = realistic_nav_items();
    // Search filter hides EditorAndCodeReview and Features so the first visible
    // subpage is Keybindings.
    let is_visible = |section: SettingsSection| {
        !matches!(
            section,
            SettingsSection::EditorAndCodeReview | SettingsSection::Features
        )
    };
    let stops = build_nav_stops(&nav_items, is_visible);

    // From Account, Down should land on Keybindings (first visible
    // subpage of the still-collapsed first umbrella), not on EditorAndCodeReview /
    // Features.
    let next = simulate_cycle(
        &nav_items,
        &stops,
        SettingsSection::Account,
        CycleDirection::Down,
    );
    assert_eq!(next, SettingsSection::Keybindings);
}
