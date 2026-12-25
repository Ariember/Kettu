//! Pure DAG swimlane layout for the live Git branch graph.
use serde::Deserialize;

const LANE_COLOR_COUNT: usize = 6;

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum GraphRefKind {
    Head,
    Local,
    Remote,
    Tag,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphRef {
    pub name: String,
    pub kind: GraphRefKind,
    pub current: bool,
    #[serde(default)]
    pub covered_by_local: bool,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphCoAuthor {
    pub name: String,
    #[serde(default)]
    pub email: String,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphCommit {
    pub oid: String,
    pub short_oid: String,
    #[serde(default)]
    pub parents: Vec<String>,
    pub subject: String,
    pub author: String,
    #[serde(default)]
    pub author_initials: String,
    #[serde(default)]
    pub author_palette: usize,
    #[serde(default)]
    pub avatar_key: Option<String>,
    #[serde(default)]
    pub co_authors: Vec<GraphCoAuthor>,
    #[serde(default)]
    pub insertions: Option<usize>,
    #[serde(default)]
    pub deletions: Option<usize>,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub authored_at: u64,
    #[serde(default)]
    pub refs: Vec<GraphRef>,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GraphPage {
    pub commits: Vec<GraphCommit>,
    #[serde(default)]
    pub head_oid: Option<String>,
    #[serde(default)]
    pub current_branch: Option<String>,
    #[serde(default)]
    pub detached: bool,
    pub has_more: bool,
    pub next_skip: usize,
    #[serde(default)]
    pub omitted: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GraphLane {
    pub col: usize,
    pub color: usize,
}

#[derive(Clone)]
pub(crate) struct GraphRow {
    pub col: usize,
    pub color: usize,
    pub is_merge: bool,
    pub is_root: bool,
    pub active_lanes: Vec<GraphLane>,
}

#[derive(Default)]
pub(crate) struct GraphState {
    pub commits: Vec<GraphCommit>,
    pub rows: Vec<GraphRow>,
    pub max_lanes: usize,
    pub has_more: bool,
    pub next_skip: usize,
    pub omitted: usize,
    pub loading_more: bool,
}

impl GraphState {
    pub(crate) fn append_page(&mut self, page: GraphPage) {
        for commit in page.commits {
            if !self
                .commits
                .iter()
                .any(|existing| existing.oid == commit.oid)
            {
                self.commits.push(commit);
            }
        }
        self.has_more = page.has_more;
        self.next_skip = page.next_skip;
        self.omitted = self.omitted.saturating_add(page.omitted);
        self.loading_more = false;
        let (rows, max_lanes) = compute_rows(&self.commits);
        self.rows = rows;
        self.max_lanes = max_lanes;
    }
}

#[derive(Clone)]
struct ActiveSlot {
    expected_oid: String,
    color: usize,
}

fn find_free_col(slots: &[Option<ActiveSlot>], exclude: Option<usize>) -> usize {
    for (col, slot) in slots.iter().enumerate() {
        if slot.is_none() && exclude != Some(col) {
            return col;
        }
    }
    slots.len()
}

fn pick_color(slots: &[Option<ActiveSlot>], col: usize, next_color: &mut usize) -> usize {
    let left = col
        .checked_sub(1)
        .and_then(|c| slots.get(c))
        .and_then(Option::as_ref)
        .map(|s| s.color);
    let right = slots.get(col + 1).and_then(Option::as_ref).map(|s| s.color);
    for attempt in 0..LANE_COLOR_COUNT {
        let candidate = (*next_color + attempt) % LANE_COLOR_COUNT;
        if Some(candidate) != left && Some(candidate) != right {
            *next_color = (candidate + 1) % LANE_COLOR_COUNT;
            return candidate;
        }
    }
    let fallback = *next_color % LANE_COLOR_COUNT;
    *next_color = (fallback + 1) % LANE_COLOR_COUNT;
    fallback
}

fn set_slot(slots: &mut Vec<Option<ActiveSlot>>, col: usize, expected_oid: String, color: usize) {
    if col >= slots.len() {
        slots.resize(col + 1, None);
    }
    slots[col] = Some(ActiveSlot {
        expected_oid,
        color,
    });
}

fn trim_trailing_empty(slots: &mut Vec<Option<ActiveSlot>>) {
    while slots.last().is_some_and(Option::is_none) {
        slots.pop();
    }
}

pub(crate) fn compute_rows(commits: &[GraphCommit]) -> (Vec<GraphRow>, usize) {
    if commits.is_empty() {
        return (Vec::new(), 0);
    }
    let mut slots: Vec<Option<ActiveSlot>> = Vec::new();
    let mut next_color = 0usize;
    let mut rows = Vec::with_capacity(commits.len());
    let mut max_lanes = 1usize;

    for commit in commits {
        let matches: Vec<usize> = slots
            .iter()
            .enumerate()
            .filter_map(|(col, slot)| {
                slot.as_ref()
                    .is_some_and(|s| s.expected_oid == commit.oid)
                    .then_some(col)
            })
            .collect();

        let (commit_col, commit_color) = if let Some(&first_col) = matches.first() {
            let color = slots[first_col].as_ref().map_or(0, |s| s.color);
            for &extra in matches.iter().skip(1) {
                slots[extra] = None;
            }
            (first_col, color)
        } else {
            let col = find_free_col(&slots, None);
            let color = pick_color(&slots, col, &mut next_color);
            set_slot(&mut slots, col, commit.oid.clone(), color);
            (col, color)
        };

        let active_lanes: Vec<GraphLane> = slots
            .iter()
            .enumerate()
            .filter_map(|(col, slot)| {
                slot.as_ref().map(|s| GraphLane {
                    col,
                    color: s.color,
                })
            })
            .collect();

        let mut unique_parents: Vec<&str> = Vec::with_capacity(commit.parents.len());
        for parent in &commit.parents {
            if !unique_parents.contains(&parent.as_str()) {
                unique_parents.push(parent.as_str());
            }
        }

        if unique_parents.is_empty() {
            if let Some(slot) = slots.get_mut(commit_col) {
                *slot = None;
            }
        } else {
            let first_parent = unique_parents[0];
            let left_existing =
                slots
                    .iter()
                    .enumerate()
                    .take(commit_col)
                    .find_map(|(col, slot)| {
                        slot.as_ref()
                            .is_some_and(|s| s.expected_oid == first_parent)
                            .then_some(col)
                    });
            if left_existing.is_some() {
                if let Some(slot) = slots.get_mut(commit_col) {
                    *slot = None;
                }
            } else {
                set_slot(
                    &mut slots,
                    commit_col,
                    first_parent.to_owned(),
                    commit_color,
                );
            }

            for &parent_oid in unique_parents.iter().skip(1) {
                let already_tracked = slots.iter().enumerate().any(|(col, slot)| {
                    col != commit_col && slot.as_ref().is_some_and(|s| s.expected_oid == parent_oid)
                });
                if !already_tracked {
                    let branch_col = find_free_col(&slots, Some(commit_col));
                    let branch_color = pick_color(&slots, branch_col, &mut next_color);
                    set_slot(&mut slots, branch_col, parent_oid.to_owned(), branch_color);
                }
            }
        }

        trim_trailing_empty(&mut slots);
        let row_lanes = active_lanes
            .iter()
            .map(|lane| lane.col + 1)
            .max()
            .unwrap_or(1)
            .max(commit_col + 1);
        max_lanes = max_lanes.max(row_lanes).max(slots.len());

        rows.push(GraphRow {
            col: commit_col,
            color: commit_color,
            is_merge: unique_parents.len() >= 2,
            is_root: unique_parents.is_empty(),
            active_lanes,
        });
    }

    (rows, max_lanes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, parents: &[&str]) -> GraphCommit {
        GraphCommit {
            oid: oid.to_owned(),
            short_oid: oid.chars().take(7).collect(),
            parents: parents.iter().map(|p| (*p).to_owned()).collect(),
            subject: format!("commit {oid}"),
            author: "Dev".to_owned(),
            author_initials: "D".to_owned(),
            author_palette: 0,
            avatar_key: None,
            co_authors: Vec::new(),
            insertions: None,
            deletions: None,
            local_only: false,
            authored_at: 0,
            refs: Vec::new(),
        }
    }

    #[test]
    fn computes_linear_and_merge_swimlanes() {
        let commits = vec![
            commit("c4", &["c3", "c2"]),
            commit("c3", &["c1"]),
            commit("c2", &["c1"]),
            commit("c1", &[]),
        ];
        let (rows, max_lanes) = compute_rows(&commits);
        assert_eq!(rows.len(), 4);
        assert_eq!(max_lanes, 2);
        assert!(rows[0].is_merge);
        assert_eq!(rows[0].col, 0);
        assert_eq!(rows[1].col, 0);
        assert_eq!(rows[2].col, 1);
        assert_eq!(rows[3].col, 0);
        assert!(rows[3].is_root);
    }

    #[test]
    fn append_page_deduplicates_commits_and_tracks_pagination() {
        let mut state = GraphState::default();
        state.append_page(GraphPage {
            commits: vec![commit("c2", &["c1"])],
            head_oid: None,
            current_branch: None,
            detached: false,
            has_more: true,
            next_skip: 1,
            omitted: 0,
        });
        assert_eq!(state.commits.len(), 1);
        assert!(state.has_more);
        state.append_page(GraphPage {
            commits: vec![commit("c2", &["c1"]), commit("c1", &[])],
            head_oid: None,
            current_branch: None,
            detached: false,
            has_more: false,
            next_skip: 2,
            omitted: 0,
        });
        assert_eq!(state.commits.len(), 2);
        assert!(!state.has_more);
        assert_eq!(state.rows.len(), 2);
    }
}
