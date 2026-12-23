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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PaneItem {
    Session(usize),
    NewChat(usize),
}

impl PaneItem {
    pub(crate) fn session_index(self) -> usize {
        match self {
            Self::Session(id) | Self::NewChat(id) => id,
        }
    }

    pub(crate) fn is_new_chat(self) -> bool {
        matches!(self, Self::NewChat(_))
    }

    pub(crate) fn promote(self) -> Self {
        Self::Session(self.session_index())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepDirection {
    Left,
    Right,
    Up,
    Down,
}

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
pub(crate) enum SplitReason {
    MaxPanes,
    NoRoom,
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
    Pane(PaneItem),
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
    active: PaneItem,
    visible: RefCell<Vec<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Leaf {
    pub item: PaneItem,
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
    #[cfg(test)]
    fn to_tree(&self) -> TreeNode<usize> {
        match &self.content {
            Content::Pane(item) => TreeNode::Pane {
                item: item.session_index(),
                share: self.share,
            },
            Content::Split { row, children } => TreeNode::Split {
                row: *row,
                share: self.share,
                children: children.iter().map(Self::to_tree).collect(),
            },
        }
    }

    fn to_typed_tree(&self) -> TreeNode<PaneItem> {
        match &self.content {
            Content::Pane(item) => TreeNode::Pane {
                item: *item,
                share: self.share,
            },
            Content::Split { row, children } => TreeNode::Split {
                row: *row,
                share: self.share,
                children: children.iter().map(Self::to_typed_tree).collect(),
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
                    content: Content::Pane(PaneItem::Session(item)),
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

    fn pane(item: PaneItem) -> Self {
        Self {
            share: 1.,
            content: Content::Pane(item),
        }
    }

    fn find_item(&self, id: usize) -> Option<PaneItem> {
        match &self.content {
            Content::Pane(item) => (item.session_index() == id).then_some(*item),
            Content::Split { children, .. } => {
                children.iter().find_map(|child| child.find_item(id))
            }
        }
    }

    fn contains(&self, id: usize) -> bool {
        self.find_item(id).is_some()
    }

    fn order_items(&self, items: &mut Vec<PaneItem>) {
        match &self.content {
            Content::Pane(item) => items.push(*item),
            Content::Split { children, .. } => {
                children.iter().for_each(|child| child.order_items(items))
            }
        }
    }

    fn replace_leaf(&mut self, old: usize, new: PaneItem) {
        match &mut self.content {
            Content::Pane(item) if item.session_index() == old => *item = new,
            Content::Pane(_) => {}
            Content::Split { children, .. } => children
                .iter_mut()
                .for_each(|child| child.replace_leaf(old, new)),
        }
    }

    fn swap_leaves(&mut self, a: usize, a_item: PaneItem, b: usize, b_item: PaneItem) {
        match &mut self.content {
            Content::Pane(item) if item.session_index() == a => *item = b_item,
            Content::Pane(item) if item.session_index() == b => *item = a_item,
            Content::Pane(_) => {}
            Content::Split { children, .. } => children
                .iter_mut()
                .for_each(|child| child.swap_leaves(a, a_item, b, b_item)),
        }
    }

    fn promote(&mut self, id: usize) -> bool {
        match &mut self.content {
            Content::Pane(item) if item.session_index() == id && item.is_new_chat() => {
                *item = item.promote();
                true
            }
            Content::Pane(_) => false,
            Content::Split { children, .. } => children.iter_mut().any(|child| child.promote(id)),
        }
    }

    fn spans(&self, id: usize, row: bool) -> bool {
        match &self.content {
            Content::Pane(item) => item.session_index() == id,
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
            children.retain(
                |c| !matches!(c.content, Content::Pane(item) if item.session_index() == id),
            );
            for child in children {
                child.remove(id);
            }
        }
    }

    fn insert(&mut self, target: Option<usize>, item: PaneItem, side: Side) {
        if let Some(id) = target
            && let Content::Split { children, .. } = &mut self.content
        {
            if let Some(child) = children.iter_mut().find(|c| c.contains(id)) {
                child.insert(target, item, side);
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
            ..Self::pane(item)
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
            Content::Pane(item) => keep
                .contains(&item.session_index())
                .then_some((MIN_W, MIN_H)),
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
            Content::Pane(item) => out.push((
                item.session_index(),
                rect.x + rect.w / 2.,
                rect.y + rect.h / 2.,
            )),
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
            Content::Pane(item) => {
                leaves.push(Leaf {
                    item: *item,
                    session: item.session_index(),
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
    #[cfg(test)]
    pub(super) fn new(session: usize) -> Self {
        Self::new_item(PaneItem::Session(session))
    }

    pub(super) fn new_item(item: PaneItem) -> Self {
        Self {
            active: item,
            root: Node::pane(item),
            visible: RefCell::default(),
        }
    }

    pub(crate) fn active(&self) -> usize {
        self.active.session_index()
    }

    #[cfg(test)]
    pub(crate) fn export_tree(&self) -> (TreeNode<usize>, usize) {
        (self.root.to_tree(), self.active())
    }

    pub(crate) fn export_typed_tree(&self) -> (TreeNode<PaneItem>, PaneItem) {
        (self.root.to_typed_tree(), self.active)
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
            active: PaneItem::Session(active),
            visible: RefCell::default(),
        })
    }

    pub(super) fn item_for(&self, id: usize) -> Option<PaneItem> {
        self.root.find_item(id)
    }

    pub(super) fn contains(&self, id: usize) -> bool {
        self.root.contains(id)
    }

    pub(super) fn new_chat_pane(&self) -> Option<usize> {
        self.order_items()
            .into_iter()
            .find(|item| item.is_new_chat())
            .map(PaneItem::session_index)
    }

    pub(super) fn promote_session(&mut self, id: usize) -> bool {
        let promoted = self.root.promote(id);
        if promoted && self.active.session_index() == id {
            self.active = self.active.promote();
        }
        promoted
    }

    pub(super) fn focus(&mut self, id: usize) -> bool {
        let Some(item) = self.item_for(id) else {
            return false;
        };
        self.active = item;
        true
    }

    pub(super) fn order_items(&self) -> Vec<PaneItem> {
        let mut items = Vec::new();
        self.root.order_items(&mut items);
        items
    }

    pub(super) fn order(&self) -> Vec<usize> {
        self.order_items()
            .into_iter()
            .map(PaneItem::session_index)
            .collect()
    }

    pub(super) fn len(&self) -> usize {
        self.order_items().len()
    }

    pub(super) fn step_pane(&self, delta: isize) -> Option<PaneItem> {
        let items = self.order_items();
        if items.len() <= 1 {
            return None;
        }
        let pos = items
            .iter()
            .position(|item| item.session_index() == self.active())
            .unwrap_or(0);
        let next_pos = (pos as isize + delta).rem_euclid(items.len() as isize) as usize;
        let target = items[next_pos];
        (target.session_index() != self.active()).then_some(target)
    }

    pub(super) fn neighbor_pane(&self, dir: StepDirection, w: f32, h: f32) -> Option<PaneItem> {
        let (leaves, _) = self.layout(w, h);
        if leaves.len() <= 1 {
            return None;
        }
        let current = leaves.iter().find(|leaf| leaf.session == self.active())?;
        let cx = current.x + current.w / 2.;
        let cy = current.y + current.h / 2.;
        leaves
            .iter()
            .filter(|leaf| leaf.session != current.session)
            .filter_map(|leaf| {
                let lx = leaf.x + leaf.w / 2.;
                let ly = leaf.y + leaf.h / 2.;
                let (primary, cross) = match dir {
                    StepDirection::Left => (cx - lx, (cy - ly).abs()),
                    StepDirection::Right => (lx - cx, (cy - ly).abs()),
                    StepDirection::Up => (cy - ly, (cx - lx).abs()),
                    StepDirection::Down => (ly - cy, (cx - lx).abs()),
                };
                if primary <= 1. {
                    return None;
                }
                // Strongly favor aligned panes along the travel axis, breaking ties by distance.
                let score = primary + cross * 2.5;
                Some((leaf.item, score))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(item, _)| item)
    }

    pub(super) fn replace_item(&mut self, old: usize, new: PaneItem) -> bool {
        let new_id = new.session_index();
        if !self.contains(old) || (old != new_id && self.contains(new_id)) {
            return false;
        }
        self.root.replace_leaf(old, new);
        if self.active() == old {
            self.active = new;
        }
        true
    }

    pub(super) fn replace(&mut self, old: usize, new: usize) -> bool {
        self.replace_item(old, PaneItem::Session(new))
    }

    pub(super) fn close(&mut self, id: usize) -> bool {
        let items = self.order_items();
        if items.len() == 1 {
            return false;
        }
        let Some(pos) = items.iter().position(|item| item.session_index() == id) else {
            return false;
        };
        self.root.remove(id);
        self.root.normalize();
        if self.active() == id {
            self.active = items[if pos == 0 { 1 } else { pos - 1 }];
        }
        true
    }

    pub(super) fn swap(&mut self, a: usize, b: usize) -> bool {
        if a == b {
            return false;
        }
        let (Some(a_item), Some(b_item)) = (self.item_for(a), self.item_for(b)) else {
            return false;
        };
        self.root.swap_leaves(a, a_item, b, b_item);
        true
    }

    pub(super) fn try_drop_item(
        &mut self,
        item: PaneItem,
        target: Option<usize>,
        side: Side,
        w: f32,
        h: f32,
    ) -> Result<(), SplitReason> {
        let id = item.session_index();
        if target.is_some_and(|t| t == id || !self.contains(t)) {
            return Err(SplitReason::NoRoom);
        }
        let effective = self.item_for(id).unwrap_or(item);
        if side == Side::Center {
            let Some(target) = target else {
                return Err(SplitReason::NoRoom);
            };
            if let Some(existing_source) = self.item_for(id)
                && let Some(target_item) = self.item_for(target)
            {
                self.root
                    .swap_leaves(id, existing_source, target, target_item);
            } else {
                self.root.replace_leaf(target, effective);
            }
        } else {
            let mut next = self.clone();
            if next.contains(id) && !next.close(id) {
                return Err(SplitReason::NoRoom);
            }
            if next.len() >= MAX_PANES {
                return Err(SplitReason::MaxPanes);
            }
            next.root.insert(target, effective, side);
            next.root.normalize();
            let order = next.order();
            if !next.fits(&order, w, h) {
                return Err(SplitReason::NoRoom);
            }
            self.root = next.root;
        }
        self.active = effective;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn try_drop_session(
        &mut self,
        id: usize,
        target: Option<usize>,
        side: Side,
        w: f32,
        h: f32,
    ) -> Result<(), SplitReason> {
        let item = self.item_for(id).unwrap_or(PaneItem::Session(id));
        self.try_drop_item(item, target, side, w, h)
    }

    #[cfg(test)]
    pub(super) fn drop_session(
        &mut self,
        id: usize,
        target: Option<usize>,
        side: Side,
        w: f32,
        h: f32,
    ) -> bool {
        self.try_drop_session(id, target, side, w, h).is_ok()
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
        let dragged = self.item_for(from).unwrap_or(PaneItem::Session(from));
        if let Some(side) = edge
            && !base.root.spans(pane.session, matches!(side, Left | Right))
            && self
                .clone()
                .try_drop_item(dragged, None, side, w, h)
                .is_ok()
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
            if inside
                && self
                    .clone()
                    .try_drop_item(dragged, target, side, w, h)
                    .is_ok()
            {
                return Some((target, side));
            }
        }
        Some((target, Center))
    }

    fn fits(&self, ids: &[usize], w: f32, h: f32) -> bool {
        // Half-pixel tolerance matches upstream layout.ts so HiDPI fractional bounds fit cleanly.
        self.root
            .minimum(ids)
            .is_some_and(|(width, height)| width <= w + 0.5 && height <= h + 0.5)
    }

    fn visible(&self, rect: Rect) -> Vec<usize> {
        let order = self.order();
        if order.len() == 1 || self.fits(&order, rect.w, rect.h) {
            return order;
        }
        let mut centers = Vec::with_capacity(order.len());
        self.root.centers(rect, &mut centers);
        let active_id = self.active();
        let (_, x, y) = *centers.iter().find(|c| c.0 == active_id).unwrap();
        centers.retain(|c| c.0 != active_id);
        let before = self.visible.borrow();
        // At most eight other panes. Prefer the largest set, then retain
        // the panes the user saw, then choose the nearest to the focus.
        let mut best = vec![active_id];
        let mut retained = 0;
        let mut nearest = f32::INFINITY;
        let mut picked = Vec::with_capacity(order.len());
        for mask in 1usize..1usize << centers.len() {
            if mask.count_ones() as usize + 1 < best.len() {
                continue;
            }
            picked.clear();
            picked.push(active_id);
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

    /// Resets the two adjacent slots around `bar` to an equal 50/50 split,
    /// clamped by their minimum pane sizes so cramped layouts stay valid.
    pub(super) fn reset_divider(&mut self, bar: &Divider) -> bool {
        let (Some(&(_, left)), Some(&(_, right))) =
            (bar.sizes.get(bar.index), bar.sizes.get(bar.index + 1))
        else {
            return false;
        };
        let target = (left + right) / 2.;
        let delta = target - left;
        if delta.abs() < 0.5 {
            return false;
        }
        self.resize(bar, delta)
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

    #[test]
    fn fractional_tolerance_split_reasons_and_swap_match_upstream() {
        // Two side-by-side panes need 360 + 8 + 360 = 728px; 727.6px fits within 0.5px tolerance.
        let mut model = Model::new(0);
        assert_eq!(
            model.try_drop_session(1, Some(0), Side::Right, 727.6, 400.),
            Ok(())
        );
        assert!(model.swap(0, 1));
        assert_eq!(model.order(), [1, 0]);
        assert!(!model.swap(0, 99));

        // Filling up to MAX_PANES (9) reports SplitReason::MaxPanes on the 10th pane.
        let mut full = Model::new(0);
        for next in 1..MAX_PANES {
            assert_eq!(
                full.try_drop_session(next, Some(0), Side::Right, 5000., 2000.),
                Ok(())
            );
        }
        assert_eq!(
            full.try_drop_session(MAX_PANES, Some(0), Side::Right, 5000., 2000.),
            Err(SplitReason::MaxPanes)
        );
        assert_eq!(
            model.try_drop_session(2, Some(0), Side::Right, 728., 400.),
            Err(SplitReason::NoRoom)
        );
    }
}
