//! Geometry follows renderer/features/split/layout.ts. Session indexes are
//! stable for this window, including unsent drafts. A drop builds a candidate
//! before modifying the tree so a rejected move cannot remove its source.
use super::super::layout::GAP;
use std::cell::RefCell;

#[cfg(test)]
mod tests;

const MAX_PANES: usize = 9;
const MAX_DEPTH: usize = 9;
const MIN_W: f32 = 360.;
const MIN_H: f32 = 240.;
const EDGE: f32 = 24.;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TreeNode<T> {
    Pane {
        item: T,
        share: f32,
    },
    Split {
        row: bool,
        share: f32,
        children: Vec<TreeNode<T>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

#[derive(Clone)]
enum Content {
    Pane(usize),
    Split { row: bool, children: Vec<Node> },
}
#[derive(Clone)]
struct Node {
    share: f32,
    content: Content,
}

#[derive(Clone)]
pub(crate) struct Model {
    root: Node,
    active: usize,
    visible: RefCell<Vec<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Leaf {
    pub session: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone)]
pub(super) struct Divider {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub vertical: bool,
    path: Vec<usize>,
    sizes: Vec<(usize, f32)>,
    index: usize,
    min_delta: f32,
    max_delta: f32,
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn slice(self, row: bool, start: f32, length: f32) -> Self {
        if row {
            Self {
                x: self.x + start,
                w: length,
                ..self
            }
        } else {
            Self {
                y: self.y + start,
                h: length,
                ..self
            }
        }
    }
}

impl Node {
    fn to_tree(&self) -> TreeNode<usize> {
        match &self.content {
            Content::Pane(id) => TreeNode::Pane {
                item: *id,
                share: self.share,
            },
            Content::Split { row, children } => TreeNode::Split {
                row: *row,
                share: self.share,
                children: children.iter().map(Self::to_tree).collect(),
            },
        }
    }

    fn from_tree(node: TreeNode<usize>, depth: usize, seen: &mut Vec<usize>) -> Option<Self> {
        if depth > MAX_DEPTH {
            return None;
        }
        match node {
            TreeNode::Pane { item, share } => {
                if !share.is_finite()
                    || share <= 0.
                    || share > 1.
                    || seen.len() >= MAX_PANES
                    || seen.contains(&item)
                {
                    return None;
                }
                seen.push(item);
                Some(Self {
                    share,
                    content: Content::Pane(item),
                })
            }
            TreeNode::Split {
                row,
                share,
                children,
            } => {
                if !share.is_finite()
                    || share <= 0.
                    || share > 1.
                    || children.len() < 2
                    || children.len() > MAX_PANES
                {
                    return None;
                }
                let mut converted = Vec::with_capacity(children.len());
                for child in children {
                    converted.push(Self::from_tree(child, depth + 1, seen)?);
                }
                Some(Self {
                    share,
                    content: Content::Split {
                        row,
                        children: converted,
                    },
                })
            }
        }
    }

    fn pane(id: usize) -> Self {
        Self {
            share: 1.,
            content: Content::Pane(id),
        }
    }

    fn contains(&self, id: usize) -> bool {
        match &self.content {
            Content::Pane(session) => *session == id,
            Content::Split { children, .. } => children.iter().any(|child| child.contains(id)),
        }
    }

    fn order(&self, ids: &mut Vec<usize>) {
        match &self.content {
            Content::Pane(id) => ids.push(*id),
            Content::Split { children, .. } => children.iter().for_each(|child| child.order(ids)),
        }
    }

    fn substitute(&mut self, old: usize, new: usize) {
        match &mut self.content {
            Content::Pane(session) if *session == old => *session = new,
            Content::Pane(session) if *session == new => *session = old,
            Content::Pane(_) => {}
            Content::Split { children, .. } => children
                .iter_mut()
                .for_each(|child| child.substitute(old, new)),
        }
    }

    fn spans(&self, id: usize, row: bool) -> bool {
        match &self.content {
            Content::Pane(session) => *session == id,
            Content::Split {
                row: axis,
                children,
            } => *axis == row && children.iter().any(|child| child.spans(id, row)),
        }
    }

    fn normalize(&mut self) {
        let Content::Split { row, children } = &mut self.content else {
            return;
        };
        let mut flat = Vec::with_capacity(children.len());
        for mut child in std::mem::take(children) {
            child.normalize();
            if let Content::Split {
                row: axis,
                children: grandchildren,
            } = &mut child.content
                && axis == row
            {
                for mut descendant in std::mem::take(grandchildren) {
                    descendant.share *= child.share;
                    flat.push(descendant);
                }
            } else {
                flat.push(child);
            }
        }
        if flat.len() == 1 {
            self.content = flat.pop().unwrap().content;
        } else {
            let total = flat.iter().map(|c| c.share).sum::<f32>();
            flat.iter_mut().for_each(|c| c.share /= total);
            *children = flat;
        }
    }

    fn remove(&mut self, id: usize) {
        if let Content::Split { children, .. } = &mut self.content {
            children.retain(|c| !matches!(c.content,Content::Pane(session) if session==id));
            for child in children {
                child.remove(id);
            }
        }
    }

    fn insert(&mut self, target: Option<usize>, session: usize, side: Side) {
        if let Some(id) = target
            && let Content::Split { children, .. } = &mut self.content
        {
            if let Some(child) = children.iter_mut().find(|c| c.contains(id)) {
                child.insert(target, session, side);
            }
            return;
        }
        let row = matches!(side, Side::Left | Side::Right);
        let count = match &self.content {
            Content::Split {
                row: axis,
                children,
            } if row == *axis => children.len(),
            _ => 1,
        };
        let added = Node {
            share: 1. / (count + 1) as f32,
            ..Self::pane(session)
        };
        let prior = Node {
            share: 1. - added.share,
            content: self.content.clone(),
        };
        let children = if matches!(side, Side::Left | Side::Top) {
            vec![added, prior]
        } else {
            vec![prior, added]
        };
        self.content = Content::Split { row, children };
    }

    fn minimum(&self, keep: &[usize]) -> Option<(f32, f32)> {
        match &self.content {
            Content::Pane(id) => keep.contains(id).then_some((MIN_W, MIN_H)),
            Content::Split { row, children } => children
                .iter()
                .filter_map(|c| c.minimum(keep))
                .reduce(|(w, h), (ow, oh)| {
                    if *row {
                        (w + GAP + ow, h.max(oh))
                    } else {
                        (w.max(ow), h + GAP + oh)
                    }
                }),
        }
    }

    fn centers(&self, rect: Rect, out: &mut Vec<(usize, f32, f32)>) {
        match &self.content {
            Content::Pane(id) => out.push((*id, rect.x + rect.w / 2., rect.y + rect.h / 2.)),
            Content::Split { row, children } => {
                let mut start = 0.;
                for child in children {
                    let len = child.share * if *row { rect.w } else { rect.h };
                    child.centers(rect.slice(*row, start, len), out);
                    start += len;
                }
            }
        }
    }

    fn layout(
        &self,
        area: Rect,
        keep: &[usize],
        path: &mut Vec<usize>,
        leaves: &mut Vec<Leaf>,
        bars: &mut Vec<Divider>,
    ) {
        let (row, children) = match &self.content {
            Content::Pane(id) => {
                leaves.push(Leaf {
                    session: *id,
                    x: area.x,
                    y: area.y,
                    w: area.w,
                    h: area.h,
                });
                return;
            }
            Content::Split { row, children } => (*row, children),
        };
        let parts: Vec<_> = children
            .iter()
            .enumerate()
            .filter_map(|(ix, c)| {
                let (w, h) = c.minimum(keep)?;
                Some((ix, if row { w } else { h }))
            })
            .collect();
        let span = if row { area.w } else { area.h };
        let mut room = span - (parts.len() - 1) as f32 * GAP;
        let mut sizes: Vec<_> = parts.iter().map(|&(slot, _)| (slot, 0.)).collect();
        // Reserve the minimum size of cramped siblings first. Only the
        // remaining siblings share the rest of the row proportionally.
        loop {
            let weight = sizes
                .iter()
                .filter(|(_, v)| *v == 0.)
                .map(|(i, _)| children[*i].share)
                .sum::<f32>();
            if weight <= 0. {
                break;
            }
            let scale = room / weight;
            let mut reserved = false;
            for (slot, (_, value)) in sizes.iter_mut().enumerate() {
                let (i, min) = parts[slot];
                if *value == 0. && children[i].share * scale < min {
                    *value = min;
                    room -= min;
                    reserved = true;
                }
            }
            if !reserved {
                for (i, v) in &mut sizes {
                    if *v == 0. {
                        *v = children[*i].share * scale;
                    }
                }
                break;
            }
        }
        // Shares round-trip through f32. Keep a divider at an exact
        // minimum pinned there after resizing instead of creeping a ULP.
        let mut remaining = span - (parts.len() - 1) as f32 * GAP;
        for (index, (_, length)) in sizes.iter_mut().enumerate() {
            let min = parts[index].1;
            if index + 1 == parts.len() {
                *length = remaining;
            } else if (*length - min).abs() <= f32::EPSILON * span {
                *length = min;
            }
            remaining -= *length;
        }
        let mut start = 0.;
        for (slot, &(index, length)) in sizes.iter().enumerate() {
            let len = if slot + 1 == sizes.len() {
                span - start
            } else {
                length
            };
            path.push(index);
            children[index].layout(area.slice(row, start, len), keep, path, leaves, bars);
            path.pop();
            start += len;
            if slot + 1 < sizes.len() {
                let rect = area.slice(row, start, GAP);
                bars.push(Divider {
                    x: rect.x,
                    y: rect.y,
                    w: rect.w,
                    h: rect.h,
                    vertical: row,
                    path: path.clone(),
                    sizes: sizes.clone(),
                    index: slot,
                    min_delta: (parts[slot].1 - len).min(0.),
                    max_delta: (sizes[slot + 1].1 - parts[slot + 1].1).max(0.),
                });
                start += GAP;
            }
        }
    }
}

impl Model {
    pub(super) fn new(session: usize) -> Self {
        Self {
            active: session,
            root: Node::pane(session),
            visible: RefCell::default(),
        }
    }
    pub(crate) fn active(&self) -> usize {
        self.active
    }

    pub(crate) fn export_tree(&self) -> (TreeNode<usize>, usize) {
        (self.root.to_tree(), self.active)
    }

    pub(crate) fn from_tree(root: TreeNode<usize>, active: usize) -> Option<Self> {
        let mut seen = Vec::new();
        let mut node = Node::from_tree(root, 0, &mut seen)?;
        if seen.len() < 2 || seen.len() > MAX_PANES || !seen.contains(&active) {
            return None;
        }
        node.normalize();
        node.share = 1.;
        if !matches!(node.content, Content::Split { .. }) {
            return None;
        }
        Some(Self {
            root: node,
            active,
            visible: RefCell::default(),
        })
    }
    pub(super) fn contains(&self, id: usize) -> bool {
        self.root.contains(id)
    }
    pub(super) fn focus(&mut self, id: usize) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.active = id;
        true
    }
    pub(super) fn order(&self) -> Vec<usize> {
        let mut ids = Vec::new();
        self.root.order(&mut ids);
        ids
    }
    pub(super) fn len(&self) -> usize {
        self.order().len()
    }

    pub(super) fn replace(&mut self, old: usize, new: usize) -> bool {
        if !self.contains(old) || self.contains(new) {
            return false;
        }
        self.root.substitute(old, new);
        if self.active == old {
            self.active = new;
        }
        true
    }

    pub(super) fn close(&mut self, id: usize) -> bool {
        let order = self.order();
        if order.len() == 1 {
            return false;
        }
        let Some(pos) = order.iter().position(|item| *item == id) else {
            return false;
        };
        self.root.remove(id);
        self.root.normalize();
        if self.active == id {
            self.active = order[if pos == 0 { 1 } else { pos - 1 }];
        }
        true
    }

    pub(super) fn drop_session(
        &mut self,
        id: usize,
        target: Option<usize>,
        side: Side,
        w: f32,
        h: f32,
    ) -> bool {
        if target.is_some_and(|t| t == id || !self.contains(t)) {
            return false;
        }
        if side == Side::Center {
            let Some(target) = target else { return false };
            self.root.substitute(target, id);
        } else {
            let mut next = self.clone();
            if next.contains(id) && !next.close(id) {
                return false;
            }
            if next.len() >= MAX_PANES {
                return false;
            }
            next.root.insert(target, id, side);
            next.root.normalize();
            let order = next.order();
            if !next.fits(&order, w, h) {
                return false;
            }
            self.root = next.root;
        }
        self.active = id;
        true
    }

    pub(super) fn hit(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        from: usize,
    ) -> Option<(Option<usize>, Side)> {
        use Side::*;
        let pane = self
            .layout(w, h)
            .0
            .into_iter()
            .find(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h)?;
        let edge = if x < EDGE {
            Some(Left)
        } else if x >= w - EDGE {
            Some(Right)
        } else if y < EDGE {
            Some(Top)
        } else if y >= h - EDGE {
            Some(Bottom)
        } else {
            None
        };
        let own = from == pane.session;
        let mut base = self.clone();
        if !own {
            base.close(from);
        }
        if let Some(side) = edge
            && !base.root.spans(pane.session, matches!(side, Left | Right))
            && self.clone().drop_session(from, None, side, w, h)
        {
            return Some((None, side));
        }
        if own {
            return None;
        }
        let target = Some(pane.session);
        for (inside, side) in [
            (x < pane.x + pane.w / 3., Left),
            (x >= pane.x + pane.w * 2. / 3., Right),
            (y < pane.y + pane.h / 4., Top),
            (y >= pane.y + pane.h * 3. / 4., Bottom),
        ] {
            if inside && self.clone().drop_session(from, target, side, w, h) {
                return Some((target, side));
            }
        }
        Some((target, Center))
    }

    fn fits(&self, ids: &[usize], w: f32, h: f32) -> bool {
        self.root
            .minimum(ids)
            .is_some_and(|(width, height)| width <= w && height <= h)
    }

    fn visible(&self, rect: Rect) -> Vec<usize> {
        let order = self.order();
        if order.len() == 1 || self.fits(&order, rect.w, rect.h) {
            return order;
        }
        let mut centers = Vec::with_capacity(order.len());
        self.root.centers(rect, &mut centers);
        let (_, x, y) = *centers.iter().find(|c| c.0 == self.active).unwrap();
        centers.retain(|c| c.0 != self.active);
        let before = self.visible.borrow();
        // At most eight other panes. Prefer the largest set, then retain
        // the panes the user saw, then choose the nearest to the focus.
        let mut best = vec![self.active];
        let mut retained = 0;
        let mut nearest = f32::INFINITY;
        let mut picked = Vec::with_capacity(order.len());
        for mask in 1usize..1usize << centers.len() {
            if mask.count_ones() as usize + 1 < best.len() {
                continue;
            }
            picked.clear();
            picked.push(self.active);
            let mut count = 0;
            let mut distance = 0.;
            for (i, &(id, cx, cy)) in centers.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    picked.push(id);
                    count += usize::from(before.contains(&id));
                    distance += (x - cx).hypot(y - cy);
                }
            }
            if picked.len() == best.len()
                && (count < retained || count == retained && distance >= nearest)
            {
                continue;
            }
            if self.fits(&picked, rect.w, rect.h) {
                best.clone_from(&picked);
                retained = count;
                nearest = distance;
            }
        }
        best
    }

    pub(super) fn layout(&self, w: f32, h: f32) -> (Vec<Leaf>, Vec<Divider>) {
        let area = Rect { x: 0., y: 0., w, h };
        let keep = self.visible(area);
        let (mut leaves, mut bars) = (Vec::new(), Vec::new());
        self.root
            .layout(area, &keep, &mut Vec::new(), &mut leaves, &mut bars);
        *self.visible.borrow_mut() = keep;
        (leaves, bars)
    }

    #[cfg(test)]
    pub(crate) fn layout_summary(&self, w: f32, h: f32) -> (Vec<(usize, f32, f32)>, usize) {
        let (leaves, bars) = self.layout(w, h);
        (
            leaves
                .into_iter()
                .map(|leaf| (leaf.session, leaf.w, leaf.h))
                .collect(),
            bars.len(),
        )
    }

    pub(super) fn resize(&mut self, bar: &Divider, delta: f32) -> bool {
        if !delta.is_finite() {
            return false;
        }
        let delta = delta.clamp(bar.min_delta, bar.max_delta);
        if delta.abs() < f32::EPSILON {
            return false;
        }
        let mut node = &mut self.root;
        for &i in &bar.path {
            let Content::Split { children, .. } = &mut node.content else {
                return false;
            };
            let Some(child) = children.get_mut(i) else {
                return false;
            };
            node = child;
        }
        let Content::Split { children, row } = &mut node.content else {
            return false;
        };
        if *row != bar.vertical || bar.sizes.iter().any(|(idx, _)| *idx >= children.len()) {
            return false;
        }
        let total = bar
            .sizes
            .iter()
            .map(|(idx, _)| children[*idx].share)
            .sum::<f32>();
        let length = bar.sizes.iter().map(|(_, length)| *length).sum::<f32>();
        for (slot, &(idx, value)) in bar.sizes.iter().enumerate() {
            let change = if slot == bar.index {
                delta
            } else if slot == bar.index + 1 {
                -delta
            } else {
                0.
            };
            children[idx].share = total * (value + change) / length;
        }
        true
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;

    #[test]
    fn from_tree_validates_and_lays_out_wide_and_narrow_views() {
        let tree = TreeNode::Split {
            row: true,
            share: 1.0,
            children: vec![
                TreeNode::Pane {
                    item: 1,
                    share: 0.3,
                },
                TreeNode::Split {
                    row: false,
                    share: 0.7,
                    children: vec![
                        TreeNode::Pane {
                            item: 2,
                            share: 0.4,
                        },
                        TreeNode::Pane {
                            item: 3,
                            share: 0.6,
                        },
                    ],
                },
            ],
        };
        let model = Model::from_tree(tree, 2).expect("valid tree");
        let (wide, wide_bars) = model.layout(1400., 800.);
        assert_eq!(wide.len(), 3);
        assert_eq!(wide_bars.len(), 2);
        assert!((wide[0].w / (1400. - GAP) - 0.3).abs() < 0.002);

        // 640x600 fits the vertically stacked column [2, 3] (360x488 <= 640x600)
        // with focus 2 preserved and one horizontal divider.
        let (stacked, stacked_bars) = model.layout(640., 600.);
        assert_eq!(
            stacked.iter().map(|leaf| leaf.session).collect::<Vec<_>>(),
            [2, 3]
        );
        assert_eq!(model.active(), 2);
        assert_eq!(stacked_bars.len(), 1);
        assert!(!stacked_bars[0].vertical);

        // 640x400 cannot fit two stacked panes (488 > 400) or two side-by-side
        // panes (728 > 640), so it folds to the single focused pane with no divider.
        let (narrow, narrow_bars) = model.layout(640., 400.);
        assert_eq!(narrow.len(), 1);
        assert!(narrow_bars.is_empty());
        assert_eq!(narrow[0].session, 2);

        // Reject duplicate panes and missing focus.
        let dup = TreeNode::Split {
            row: true,
            share: 1.0,
            children: vec![
                TreeNode::Pane {
                    item: 1,
                    share: 0.5,
                },
                TreeNode::Pane {
                    item: 1,
                    share: 0.5,
                },
            ],
        };
        assert!(Model::from_tree(dup, 1).is_none());
        let (exported, _) = model.export_tree();
        assert!(Model::from_tree(exported, 99).is_none());
    }
}
