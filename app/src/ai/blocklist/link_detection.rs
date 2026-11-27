//! Link detection state for AI blocks: detected URLs and file paths per text
//! location, hover tracking and mouse interactions.

use std::collections::HashMap;
use std::ops::Range;

use urlocator::{UrlLocation, UrlLocator};
use warpui::elements::{MouseStateHandle, PartialClickableElement};
use warpui::platform::Cursor;
use warpui::text::char_slice;
use warpui::Action;

use crate::ai::agent::{AIAgentActionType, AIAgentOutput, AIAgentTextSection, ReadFilesRequest};
use crate::ai::blocklist::block::view_impl::output::LinkActionConstructors;
use crate::ai::blocklist::block::TextLocation;
use crate::terminal::links::should_directly_open_link;
use crate::terminal::ShellLaunchData;
pub(crate) use crate::util::link_detection::*;

pub const RICH_CONTENT_LINK_FIRST_CHAR_POSITION_ID: &str =
    "ai_block:rich_content_link_first_char_position";

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct LinkLocation {
    pub(crate) link_range: Range<usize>,
    pub(crate) location: TextLocation,
}

#[derive(Debug, Default)]
pub(crate) struct DetectedLinksState {
    pub(crate) detected_links_by_location: HashMap<TextLocation, DetectedLinksInTextLocation>,
    // The link that the mouse is currently hovered over.
    pub(crate) currently_hovered_link_location: Option<LinkLocation>,
    // The link that a tooltip is currently open for.
    // This is separate from currently_hovered_link because after clicking
    // on a link to open the tooltip, this link should remain highlighted and the tooltip in place
    // even if we hover over other links.
    pub(crate) link_location_open_tooltip: Option<LinkLocation>,
}

impl DetectedLinksState {
    /// Given a text location and char range, returns the detected link there if any.
    pub fn link_at(
        &self,
        location: &TextLocation,
        range: &Range<usize>,
    ) -> Option<&DetectedLinkType> {
        Some(
            &self
                .detected_links_by_location
                .get(location)?
                .detected_links
                .get(range)?
                .link,
        )
    }

    pub fn update_hovered_link(
        &mut self,
        is_hovering: bool,
        is_selecting: bool,
        link_range: &Range<usize>,
        location: &TextLocation,
    ) {
        if is_hovering && !is_selecting {
            self.currently_hovered_link_location = Some(LinkLocation {
                link_range: link_range.clone(),
                location: *location,
            });
        } else if self.currently_hovered_link_location.as_ref().is_some_and(
            |currently_hovered_link| {
                currently_hovered_link.link_range == *link_range
                    && currently_hovered_link.location == *location
            },
        ) {
            self.currently_hovered_link_location = None;
        }
    }

    /// Replaces all detected links with the given background detection results.
    pub(crate) fn replace_all_links(
        &mut self,
        all_links: HashMap<TextLocation, HashMap<Range<usize>, DetectedLinkType>>,
    ) {
        self.detected_links_by_location.clear();
        self.currently_hovered_link_location = None;
        self.link_location_open_tooltip = None;
        for (location, links) in all_links {
            let entry = self.detected_links_by_location.entry(location).or_default();
            for (range, link) in links {
                entry.detected_links.insert(
                    range,
                    HoverableDetectedLink {
                        link,
                        mouse_state: Default::default(),
                    },
                );
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct HoverableDetectedLink {
    pub(crate) link: DetectedLinkType,
    pub(crate) mouse_state: MouseStateHandle,
}

#[derive(Debug, Default)]
pub(crate) struct DetectedLinksInTextLocation {
    pub(crate) detected_links: HashMap<Range<usize>, HoverableDetectedLink>,
}

pub(crate) fn add_link_detection_mouse_interactions<T: PartialClickableElement, A: Action>(
    mut element: T,
    detected_links_state: &DetectedLinksState,
    link_action_constructors: LinkActionConstructors<A>,
    location: TextLocation,
) -> T {
    if let Some(detected_links) = detected_links_state
        .detected_links_by_location
        .get(&location)
    {
        for (detected_link_range, hoverable_link) in &detected_links.detected_links {
            let detected_link_range_clone = detected_link_range.clone();
            element = element.with_clickable_char_range(
                detected_link_range_clone.clone(),
                move |modifiers, ctx, _app| {
                    if should_directly_open_link(modifiers) {
                        let action = (link_action_constructors.construct_open_link_action)(
                            detected_link_range_clone.clone(),
                            location,
                        );
                        ctx.dispatch_typed_action(action);
                    } else {
                        let action = (link_action_constructors.construct_open_link_tooltip_action)(
                            detected_link_range_clone.clone(),
                            location,
                        );
                        ctx.dispatch_typed_action(action);
                    }
                },
            );
            let detected_link_range_clone = detected_link_range.clone();
            element = element.with_hoverable_char_range(
                detected_link_range_clone.clone(),
                hoverable_link.mouse_state.clone(),
                Some(Cursor::PointingHand),
                move |is_hovering, ctx, _app| {
                    let action = (link_action_constructors.construct_changed_hover_on_link_action)(
                        detected_link_range_clone.clone(),
                        location,
                        is_hovering,
                    );
                    ctx.dispatch_typed_action(action);
                },
            );
        }
    }
    element
}

/// Returns the char ranges of detected URLs in the given text.
fn detect_urls(text: &str) -> Vec<Range<usize>> {
    let mut locator = UrlLocator::new();
    let mut url_ranges = vec![];
    let (mut start, mut end) = (None, None);
    for (i, c) in text.chars().enumerate() {
        // Reference to https://docs.rs/urlocator/latest/urlocator/#example-url-boundaries
        // We know we have fully parsed an url when the locator advances from the `UrlLocation::Url`
        // to the `UrlLocation::Reset` stage.
        match locator.advance(c) {
            UrlLocation::Url(length, end_offset) => {
                end = Some(1 + i - end_offset as usize);
                start = Some(end.unwrap() - length as usize);
            }
            UrlLocation::Reset => {
                if let Some((start, end)) = start.zip(end) {
                    url_ranges.push(start..end)
                }
                start = None;
                end = None;
            }
            _ => (),
        }
    }
    // If the last character completes a valid URL, add it.
    if let Some((start, end)) = start.zip(end) {
        url_ranges.push(start..end)
    }
    url_ranges
}

/// Pre-extracted hyperlinks keyed by text location. Each entry contains the char ranges
/// and URL strings for markdown hyperlinks (e.g. `[text](url)`) found in that location.
type HyperlinksByLocation = Vec<(TextLocation, Vec<(Range<usize>, String)>)>;

/// Collects all text/location pairs and markdown hyperlinks from an AI output.
/// Only reads in-memory data (no filesystem I/O), safe to call on the main thread.
/// The returned data is designed to be fed into `detect_all_links` on a background thread.
/// Returns raw text (no MD formatting) with location to run link detection on, and markdown hyperlinks.
pub(crate) fn collect_output_data_for_link_detection(
    output: &AIAgentOutput,
    current_working_directory: Option<&String>,
    shell_launch_data: Option<&ShellLaunchData>,
) -> (Vec<(String, TextLocation)>, HyperlinksByLocation) {
    let mut texts = Vec::new();
    let mut hyperlinks = Vec::new();

    // Collect action texts (ReadFiles requests)
    for (action_index, action) in output.actions().enumerate() {
        if let AIAgentActionType::ReadFiles(ReadFilesRequest { locations }) = &action.action {
            for (line_index, file_location) in locations.iter().enumerate() {
                texts.push((
                    file_location.to_user_message(
                        shell_launch_data,
                        current_working_directory,
                        None,
                    ),
                    TextLocation::Action {
                        action_index,
                        line_index,
                    },
                ));
            }
        }
    }

    // Collect output text sections and extract hyperlinks from formatted lines
    for (section_index, section) in output
        .all_text()
        .flat_map(|text| text.sections.iter())
        .enumerate()
    {
        match section {
            AIAgentTextSection::PlainText { text } => match &text.formatted_lines {
                Some(formatted_lines) => {
                    for (line_index, line) in formatted_lines.lines().iter().enumerate() {
                        let location = TextLocation::Output {
                            section_index,
                            line_index,
                        };
                        texts.push((line.raw_text().to_owned(), location));

                        let url_hyperlinks = line.hyperlinks();
                        if !url_hyperlinks.is_empty() {
                            hyperlinks.push((location, url_hyperlinks));
                        }
                    }
                }
                _ => {
                    texts.push((
                        text.text().to_owned(),
                        TextLocation::Output {
                            section_index,
                            line_index: 0,
                        },
                    ));
                }
            },
            AIAgentTextSection::Image { image } => {
                texts.push((
                    image.markdown_source.clone(),
                    TextLocation::Output {
                        section_index,
                        line_index: 0,
                    },
                ));
                texts.push((
                    image.source.clone(),
                    TextLocation::Output {
                        section_index,
                        line_index: 1,
                    },
                ));
            }
            AIAgentTextSection::MermaidDiagram { diagram } => {
                texts.push((
                    diagram.markdown_source.clone(),
                    TextLocation::Output {
                        section_index,
                        line_index: 0,
                    },
                ));
            }
            AIAgentTextSection::Code { .. } | AIAgentTextSection::Table { .. } => {}
        }
    }

    (texts, hyperlinks)
}

/// Runs URL and file path detection on the given texts and combines with pre-extracted markdown hyperlinks.
/// Designed to run on a background thread (file path detection does filesystem I/O).
pub(crate) fn detect_all_links(
    texts: &[(String, TextLocation)],
    md_hyperlinks: HyperlinksByLocation,
    #[cfg_attr(not(feature = "local_fs"), allow(unused_variables))]
    current_working_directory: Option<&String>,
    #[cfg_attr(not(feature = "local_fs"), allow(unused_variables))] shell_launch_data: Option<
        &ShellLaunchData,
    >,
) -> HashMap<TextLocation, HashMap<Range<usize>, DetectedLinkType>> {
    let mut all_links: HashMap<TextLocation, HashMap<Range<usize>, DetectedLinkType>> =
        HashMap::new();

    for (text, location) in texts {
        let url_ranges = detect_urls(text);
        let mut links = HashMap::new();

        // Detect URLs via regex
        for url_range in &url_ranges {
            if let Some(link_text) = char_slice(text, url_range.start, url_range.end) {
                links.insert(
                    url_range.clone(),
                    DetectedLinkType::Url(link_text.to_owned()),
                );
            }
        }

        // Detect file path links, skipping any that overlap with URLs
        #[cfg(feature = "local_fs")]
        if let Some(cwd) = current_working_directory {
            let file_paths = detect_file_paths(cwd, text, shell_launch_data);
            for (range, link) in file_paths {
                if !url_ranges
                    .iter()
                    .any(|ur| ur.start < range.end && range.start < ur.end)
                {
                    links.insert(range, link);
                }
            }
        }

        if !links.is_empty() {
            all_links.insert(*location, links);
        }
    }

    // Add hyperlinks extracted from formatted markdown text
    for (location, line_hyperlinks) in md_hyperlinks {
        let entry = all_links.entry(location).or_default();
        for (range, url) in line_hyperlinks {
            entry.insert(range, DetectedLinkType::Url(url));
        }
    }

    all_links
}

/// Given some text and its location
/// the detected_links_state.
pub(crate) fn detect_links(
    detected_links_state: &mut DetectedLinksState,
    text: &str,
    text_location: TextLocation,
    #[cfg_attr(not(feature = "local_fs"), allow(unused_variables))]
    current_working_directory: Option<&String>,
    #[cfg_attr(not(feature = "local_fs"), allow(unused_variables))] shell_launch_data: Option<
        &ShellLaunchData,
    >,
) {
    let url_ranges = detect_urls(text);
    for url_range in &url_ranges {
        let Some(link) = char_slice(text, url_range.start, url_range.end) else {
            continue;
        };
        detected_links_state
            .detected_links_by_location
            .entry(text_location)
            .or_default()
            .detected_links
            .insert(
                url_range.clone(),
                HoverableDetectedLink {
                    link: DetectedLinkType::Url(link.to_owned()),
                    mouse_state: Default::default(),
                },
            );
    }
    #[cfg(feature = "local_fs")]
    if let Some(current_working_directory) = current_working_directory {
        let file_paths = detect_file_paths(current_working_directory, text, shell_launch_data);
        for (range, link) in file_paths {
            // If this file path range overlaps with a URL range, don't add it.
            if url_ranges
                .iter()
                .any(|url_range| url_range.start < range.end && range.start < url_range.end)
            {
                continue;
            }
            detected_links_state
                .detected_links_by_location
                .entry(text_location)
                .or_default()
                .detected_links
                .insert(
                    range,
                    HoverableDetectedLink {
                        link,
                        mouse_state: Default::default(),
                    },
                );
        }
    }
}
