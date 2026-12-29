use super::{ProjectChoice, Theme};
use gpui::{Div, ParentElement, Styled, div, px};
use std::collections::HashMap;

pub(super) fn missing_label(t: Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(11.5 * t.ui_scale()))
        .text_color(t.c("danger"))
        .child(t.tr("Missing", "目录不存在"))
}

pub(super) fn matches_no_project(query: &str, label: &str) -> bool {
    let label = label.to_lowercase();
    query
        .split_whitespace()
        .all(|word| label.contains(&word.to_lowercase()))
}

// Keep indices in the displayed list so the virtualized scroll target includes disabled rows.
pub(super) fn step(
    projects: &[ProjectChoice],
    highlighted: Option<&str>,
    searching: bool,
    down: bool,
) -> Option<usize> {
    let current = highlighted
        .and_then(|key| {
            projects
                .iter()
                .position(|project| !project.missing && project.key == key)
        })
        .or_else(|| {
            searching
                .then(|| projects.iter().position(|p| !p.missing))
                .flatten()
        });
    let start = current.unwrap_or_else(|| {
        if down {
            projects.len().saturating_sub(1)
        } else {
            0
        }
    });
    (1..=projects.len())
        .map(|offset| {
            if down {
                (start + offset) % projects.len()
            } else {
                (start + projects.len() - offset) % projects.len()
            }
        })
        .find(|&index| !projects[index].missing)
}

/// Keep the host's recency order outside the pinned section, including while searching.
pub(super) fn order(projects: &mut [ProjectChoice], pinned_order: &[String]) {
    if !projects.iter().any(|project| project.pinned_at.is_some()) {
        return;
    }
    let mut rank = HashMap::with_capacity(pinned_order.len());
    for (i, key) in pinned_order.iter().enumerate() {
        rank.entry(key.as_str()).or_insert(i);
    }
    let position = |project: &ProjectChoice| {
        rank.get(project.key.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    };
    projects.sort_by(|a, b| match (a.pinned_at, b.pinned_at) {
        (Some(first), Some(second)) => position(a)
            .cmp(&position(b))
            .then_with(|| first.cmp(&second))
            .then_with(|| a.key.cmp(&b.key)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
}

/// Limit hints to the trailing parents that tell same-name folders apart. Compute them
/// before filtering so typing a path never removes the part the user was looking for.
pub(super) fn name_hints(projects: &[ProjectChoice]) -> HashMap<String, String> {
    let mut groups = HashMap::<&str, Vec<&str>>::new();
    for project in projects {
        groups.entry(&project.label).or_default().push(&project.key);
    }
    let mut hints = HashMap::new();
    for paths in groups.into_values().filter(|paths| paths.len() > 1) {
        let mut parents: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let parts: Vec<_> = path
                    .rsplit(['/', '\\'])
                    .filter(|part| !part.is_empty())
                    .skip(1)
                    .collect();
                (parts, path)
            })
            .collect();
        parents.sort_unstable();
        // The longest common prefix of reversed parents is between adjacent entries.
        let depth = parents
            .windows(2)
            .map(|pair| {
                pair[0]
                    .0
                    .iter()
                    .zip(&pair[1].0)
                    .take_while(|(a, b)| a == b)
                    .count()
            })
            .max()
            .unwrap_or(0)
            + 1;
        for (mut parts, path) in parents {
            parts.truncate(depth);
            parts.reverse();
            if !parts.is_empty() {
                hints.insert(path.to_owned(), parts.join("/"));
            }
        }
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(path: &str, pinned_at: Option<u64>) -> ProjectChoice {
        ProjectChoice {
            key: path.into(),
            label: path.rsplit(['/', '\\']).next().unwrap().to_owned(),
            git: true,
            missing: false,
            pinned_at,
        }
    }

    #[test]
    fn project_picker_skips_missing_folders_in_both_directions() {
        let mut items = [choice("a", Some(1)), choice("b", None), choice("c", None)];
        items[0].missing = true;
        assert_eq!(step(&items, None, false, true), Some(1));
        assert_eq!(step(&items, None, true, true), Some(2));
        assert_eq!(step(&items, Some("b"), false, false), Some(2));
        assert_eq!(step(&items, Some("c"), false, true), Some(1));
        assert_eq!(step(&items[..1], None, true, true), None);
        assert_eq!(step(&[], None, false, true), None);
        assert!(matches_no_project("no pro", "No project"));
        assert!(!matches_no_project("kettu", "No project"));
    }

    #[test]
    fn project_menu_preserves_sidebar_pin_order_and_disambiguates_across_groups() {
        let mut projects = [
            choice("/root/z", None),
            choice("/root/work/src/app", Some(1)),
            choice("/root/a", None),
            choice(r"D:\home\src\app", None),
            choice("/root/pinned", Some(4)),
            choice("/root/b", Some(3)),
        ];
        order(&mut projects, &["/root/pinned".into(), "/root/z".into()]);
        assert_eq!(
            projects.each_ref().map(|project| project.label.as_str()),
            ["pinned", "app", "b", "z", "a", "app"]
        );
        let hints = name_hints(&projects);
        assert_eq!(hints.len(), 2);
        assert_eq!(hints["/root/work/src/app"], "work/src");
        assert_eq!(hints[r"D:\home\src\app"], "home/src");
    }
}
