//! The device graph of the remote sessions settings: which devices can control which.
//!
//! Three groups, left to right:
//! * devices not signed in to the account that control the account's devices (not known yet:
//!   it takes the daemons recording who connects to them);
//! * the account's devices (the `devices` table), with arrows between those that reach each
//!   other;
//! * hosts outside the account that the account's devices reach (`device_links`), merged by
//!   the name the host gives for itself.
//!
//! An arrow from A to B means A can control B: solid when the last check could log in or one
//! did in the last 30 days, dashed otherwise. This module builds the graph and lays it out;
//! the arrows are drawn as an SVG image and the nodes as elements over it.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

/// A row of the `devices` table.
#[derive(Clone, Debug, Deserialize)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub last_seen: Option<DateTime<Utc>>,
}

/// A row of the `device_links` table.
#[derive(Clone, Debug, Deserialize)]
pub struct LinkRow {
    pub from_device: String,
    #[serde(default)]
    pub target_device: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub last_ok: Option<DateTime<Utc>>,
}

/// A device counts as online when it reported this recently (it reports every 5 minutes).
const ONLINE_WITHIN_MINUTES: i64 = 15;
/// An arrow is solid when a check logged in this recently.
const WORKED_WITHIN_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub group: Group,
    pub title: String,
    pub subtitle: String,
    /// Known to be up: an account device that reported recently, or a host some device could
    /// log in to at its last check.
    pub online: bool,
    /// This installation.
    pub is_this_device: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Logged in at the last check or within [`WORKED_WITHIN_DAYS`].
    pub works: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl Graph {
    pub fn build(
        devices: &[DeviceRow],
        links: &[LinkRow],
        this_device: &str,
        now: DateTime<Utc>,
    ) -> Self {
        let mut graph = Graph::default();
        let mut device_index = HashMap::new();
        let mut devices: Vec<&DeviceRow> = devices.iter().collect();
        devices.sort_by_key(|device| (device.id != this_device, device.name.to_lowercase()));
        for device in devices {
            let online = device.id == this_device
                || device
                    .last_seen
                    .is_some_and(|seen| now - seen < Duration::minutes(ONLINE_WITHIN_MINUTES));
            device_index.insert(device.id.clone(), graph.nodes.len());
            graph.nodes.push(Node {
                group: Group::Middle,
                title: device.name.clone(),
                subtitle: [device.os.as_str(), device.username.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                online,
                is_this_device: device.id == this_device,
            });
        }

        let mut host_index: HashMap<String, usize> = HashMap::new();
        let mut edges: HashMap<(usize, usize), bool> = HashMap::new();
        let mut links: Vec<&LinkRow> = links.iter().collect();
        links.sort_by_key(|link| link.name.to_lowercase());
        for link in links {
            let Some(&from) = device_index.get(&link.from_device) else {
                continue;
            };
            let works = link.reachable
                || link
                    .last_ok
                    .is_some_and(|ok| now - ok < Duration::days(WORKED_WITHIN_DAYS));
            let to = match link
                .target_device
                .as_ref()
                .and_then(|id| device_index.get(id))
            {
                Some(&to) => to,
                None => {
                    let key = host_key(link);
                    *host_index.entry(key).or_insert_with(|| {
                        graph.nodes.push(Node {
                            group: Group::Right,
                            title: if link.name.is_empty() {
                                link.hostname.clone()
                            } else {
                                link.name.clone()
                            },
                            subtitle: [link.os.as_str(), link.address.as_str()]
                                .into_iter()
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · "),
                            online: false,
                            is_this_device: false,
                        });
                        graph.nodes.len() - 1
                    })
                }
            };
            if from == to {
                continue;
            }
            if graph.nodes[to].group == Group::Right && link.reachable {
                graph.nodes[to].online = true;
            }
            let entry = edges.entry((from, to)).or_insert(false);
            *entry |= works;
        }
        let mut edges: Vec<Edge> = edges
            .into_iter()
            .map(|((from, to), works)| Edge { from, to, works })
            .collect();
        edges.sort_by_key(|edge| (edge.from, edge.to));
        graph.edges = edges;
        graph
    }

    pub fn has_links(&self) -> bool {
        !self.edges.is_empty()
    }
}

/// Hosts seen from several devices are one node: by the name the host gave for itself, else by
/// alias and address.
fn host_key(link: &LinkRow) -> String {
    if link.hostname.is_empty() {
        format!(
            "{}@{}",
            link.name.to_lowercase(),
            link.address.to_lowercase()
        )
    } else {
        link.hostname
            .split('.')
            .next()
            .unwrap_or(&link.hostname)
            .to_lowercase()
    }
}

/// Where everything goes, in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// The top-left corner of each node, by node index.
    pub positions: Vec<(f32, f32)>,
    /// The left edge of each group's column.
    pub columns: [f32; 3],
}

pub const NODE_WIDTH: f32 = 150.;
pub const NODE_HEIGHT: f32 = 48.;
const ROW_GAP: f32 = 22.;
pub const GROUP_TITLE_HEIGHT: f32 = 34.;
const COLUMN_GAP: f32 = 80.;
const PADDING: f32 = 14.;

impl Layout {
    pub fn of(graph: &Graph) -> Self {
        let columns = [
            PADDING,
            PADDING + NODE_WIDTH + COLUMN_GAP,
            PADDING + 2. * (NODE_WIDTH + COLUMN_GAP),
        ];
        let mut rows = [0usize; 3];
        let mut positions = Vec::with_capacity(graph.nodes.len());
        for node in &graph.nodes {
            let column = match node.group {
                Group::Left => 0,
                Group::Middle => 1,
                Group::Right => 2,
            };
            let y = GROUP_TITLE_HEIGHT + PADDING + rows[column] as f32 * (NODE_HEIGHT + ROW_GAP);
            rows[column] += 1;
            positions.push((columns[column], y));
        }
        let most_rows = rows.into_iter().max().unwrap_or(0).max(1);
        Self {
            width: columns[2] + NODE_WIDTH + PADDING,
            height: GROUP_TITLE_HEIGHT + 2. * PADDING + most_rows as f32 * (NODE_HEIGHT + ROW_GAP)
                - ROW_GAP,
            positions,
            columns,
        }
    }
}

/// The arrows as an SVG image of the layout's size, drawn in `color` (`#rrggbb`).
pub fn edges_svg(graph: &Graph, layout: &Layout, color: &str, muted: &str) -> String {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="{color}"/></marker><marker id="m" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="{muted}"/></marker></defs>"#,
        w = layout.width,
        h = layout.height,
    );
    // Arrows between the account's devices are arcs on the left of their column, nested by
    // how far apart their ends are so that they do not cover each other.
    for edge in &graph.edges {
        let (fx, fy) = layout.positions[edge.from];
        let (tx, ty) = layout.positions[edge.to];
        let from_group = graph.nodes[edge.from].group;
        let to_group = graph.nodes[edge.to].group;
        let (stroke, marker, dash) = if edge.works {
            (color, "a", "")
        } else {
            (muted, "m", r#" stroke-dasharray="5 4""#)
        };
        let path = if from_group == to_group {
            // Downward arrows leave and arrive a little lower than upward ones, and bulge less,
            // so that the two arrows of a pair of devices that reach each other stay apart.
            let down = ty > fy;
            let start_y = fy + NODE_HEIGHT / 2. + if down { 8. } else { -8. };
            let end_y = ty + NODE_HEIGHT / 2. + if down { -8. } else { 8. };
            let reach = 34. + (ty - fy).abs() * 0.3 + if down { 0. } else { 30. };
            format!(
                "M{fx} {start_y} C{c} {start_y} {c} {end_y} {tx} {end_y}",
                c = fx - reach,
            )
        } else {
            let start = (fx + NODE_WIDTH, fy + NODE_HEIGHT / 2.);
            let end = (tx, ty + NODE_HEIGHT / 2.);
            let middle = (start.0 + end.0) / 2.;
            format!(
                "M{} {} C{middle} {} {middle} {} {} {}",
                start.0, start.1, start.1, end.1, end.0, end.1
            )
        };
        svg.push_str(&format!(
            r#"<path d="{path}" fill="none" stroke="{stroke}" stroke-width="1.6"{dash} marker-end="url(#{marker})"/>"#
        ));
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
#[path = "device_graph_tests.rs"]
mod tests;
