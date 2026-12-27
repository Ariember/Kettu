//! Logical coordinates shared by the GPUI cards and their paths. Keep the band,
//! columns and center aligned with src/shared/remote/topology-layout.ts.
use std::collections::HashSet;

use super::{
    State,
    model::{EndKind, TopoEnd, Topology},
};

pub(super) struct Column<'a> {
    pub ends: Vec<&'a TopoEnd>,
    pub more: usize,
    pub offline: bool,
    pub expanded: bool,
}

impl Column<'_> {
    pub fn rows(&self) -> usize {
        self.ends.len() + usize::from(self.more > 0)
    }
}

pub(super) fn columns<'a>(topology: &'a Topology, state: &State, compact: bool) -> [Column<'a>; 2] {
    let linked: HashSet<_> = topology
        .links
        .iter()
        .flat_map(|link| [link.from.as_str(), link.to.as_str()])
        .collect();
    let connected = |end: &TopoEnd| linked.contains(end.id.as_str());
    let live = |end: &TopoEnd| end.online || connected(end);
    let selected = |end: &TopoEnd| !compact && state.selected.as_deref() == Some(end.id.as_str());
    let (mut devices, mut computers): (Vec<_>, Vec<_>) = topology
        .ends
        .iter()
        .filter(|end| !end.is_self)
        .partition(|end| end.kind == EndKind::Device);
    devices.sort_by(|a, b| (!live(a), &a.name, &a.id).cmp(&(!live(b), &b.name, &b.id)));
    computers.sort_by(|a, b| {
        (!connected(a), !a.online, &a.name, &a.id).cmp(&(!connected(b), !b.online, &b.name, &b.id))
    });

    let live_count = devices.iter().take_while(|end| live(end)).count();
    let offline = devices.len() - live_count;
    let left_open = !compact && state.unfolded_left;
    if compact {
        devices.truncate(live_count.min(4));
    } else if !left_open {
        devices.retain(|end| live(end) || selected(end));
    }
    let left = Column {
        more: if left_open {
            offline
        } else {
            live_count + offline - devices.len()
        },
        offline: devices.len() >= live_count,
        ends: devices,
        expanded: left_open,
    };

    let right_open = !compact && state.unfolded_right;
    let mut more = computers.len().saturating_sub(10);
    if compact {
        computers.retain(|end| connected(end));
        more = computers.len().saturating_sub(5);
        computers.truncate(5);
    } else if !right_open && more > 0 {
        let kept = computers[10..].iter().find(|end| selected(end)).copied();
        computers.truncate(10);
        if let Some(end) = kept {
            computers.push(end);
            more -= 1;
        }
    }
    [
        left,
        Column {
            ends: computers,
            more,
            offline: false,
            expanded: right_open,
        },
    ]
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn mid_x(self) -> f32 {
        self.x + self.w / 2.
    }
    pub fn mid_y(self) -> f32 {
        self.y + self.h / 2.
    }
    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
}

pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub pad: f32,
    pub band: Rect,
    pub pools: Vec<Rect>,
    pub band_header: f32,
    pub center: Rect,
    pub stacked: bool,
    pub side_width: f32,
    pub node_height: f32,
    pub top: [f32; 2],
    pub step: [f32; 2],
    pub gutters: [f32; 2],
}

impl Layout {
    pub fn new(
        compact: bool,
        width: f32,
        height: f32,
        rows: [usize; 2],
        center_width: f32,
        pool_count: usize,
        hidden: bool,
    ) -> Self {
        let tight = compact || width < 520.;
        let pad = if tight { 14. } else { 34. };
        let side = if tight { 10. } else { 20. };
        let band_w = width - side * 2.;
        let gap = if tight { 8. } else { 12. };
        let pool_h = if compact {
            26.
        } else if tight {
            42.
        } else {
            50.
        };
        let inset = if tight { 8. } else { 14. };
        let base = pool_h + 2. * inset;
        let room = band_w - 2. * inset;
        let reserve = if hidden {
            132.
        } else if !compact {
            110.
        } else {
            0.
        };
        // The empty-state sentence is wider than a relay card in English.
        let content_w = if pool_count == 0 {
            232.
        } else {
            112. * pool_count as f32
        };
        let inline = room >= 2. * reserve + content_w;
        let header = if inline || (pool_count == 0 && !hidden) {
            0.
        } else {
            30.
        };
        let usable = room - if inline { 2. * reserve } else { 0. };
        let across = (((usable + gap) / 112.).floor() as usize)
            .max(1)
            .min(pool_count.max(1));
        let pool_w = ((usable + gap) / across as f32 - gap).min(if compact { 130. } else { 176. });
        let extra_rows = pool_count.div_ceil(across).saturating_sub(1);
        let band = Rect {
            x: side,
            y: if tight { 10. } else { 16. },
            w: band_w,
            h: base + header + extra_rows as f32 * (pool_h + gap),
        };
        let pools = (0..pool_count)
            .map(|i| {
                let row = i / across;
                let count = (pool_count - row * across).min(across);
                let start = (width - (pool_w + gap) * count as f32 + gap) / 2.;
                Rect {
                    x: start + (i % across) as f32 * (pool_w + gap),
                    y: band.y + inset + header + row as f32 * (pool_h + gap),
                    w: pool_w,
                    h: pool_h,
                }
            })
            .collect();

        let clear = if tight { 20. } else { 28. };
        let center_w = center_width.min(width - 2. * pad);
        let center_h = if compact {
            52.
        } else if tight {
            60.
        } else {
            70.
        };
        let room = (width - center_w) / 2. - pad - clear;
        let stacked = room < if compact { 132. } else { 190. };
        let side_width = if stacked {
            (width - 2. * pad - 2. * clear) / 2.
        } else {
            room
        }
        .min(if compact { 166. } else { 236. });
        let start = band.bottom() + if tight { 52. } else { 84. };
        let node_height = if compact {
            40.
        } else if tight {
            44.
        } else {
            52.
        };
        let least = if tight { node_height + 8. } else { 62. };
        let count = rows[0].max(rows[1]) as f32;
        let min_height = start + count * least + if stacked { clear + center_h + 16. } else { 12. };
        let height = height.max(min_height).max(start + center_h + 56.);
        let step = rows.map(|n| {
            if stacked || compact {
                least
            } else {
                ((height - start - 30.) / n.max(1) as f32).clamp(least, 112.)
            }
        });
        let top = std::array::from_fn(|i| {
            if stacked || compact {
                start
            } else {
                start + ((height - 30. - start - rows[i] as f32 * step[i]) / 2.).max(0.)
            }
        });
        let center_y = if stacked {
            start + count * least + clear
        } else {
            let extra = band.h - base;
            (extra + (height - extra) * 0.68).max(start + if compact { 30. } else { 80. })
                - center_h / 2.
        };
        let center = Rect {
            x: (width - center_w) / 2.,
            y: center_y,
            w: center_w,
            h: center_h,
        };
        let gutter = if stacked {
            width / 2. - clear * 0.6
        } else {
            (pad + side_width + center.x) / 2.
        };
        Self {
            width,
            height,
            pad,
            band,
            pools,
            band_header: header,
            center,
            stacked,
            side_width,
            node_height,
            top,
            step,
            gutters: [gutter, width - gutter],
        }
    }

    pub fn node(&self, side: usize, row: usize, width: f32) -> Rect {
        let w = width.min(self.side_width);
        Rect {
            x: if side == 0 {
                self.pad
            } else {
                self.width - self.pad - w
            },
            y: self.top[side] + row as f32 * self.step[side],
            w,
            h: self.node_height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_uses_the_whole_canvas_and_stacks_only_when_space_runs_out() {
        for width in [300., 380., 576., 680., 980., 1500.] {
            for compact in [true, false] {
                for pools in 0..=4 {
                    let layout = Layout::new(compact, width, 640., [5, 4], 230., pools, true);
                    assert_eq!(layout.center.mid_x(), width / 2.);
                    assert!(layout.center.bottom() <= layout.height);
                    for (idx, rect) in layout.pools.iter().enumerate() {
                        assert!(
                            rect.x >= layout.band.x
                                && rect.x + rect.w <= layout.band.x + layout.band.w
                        );
                        assert!(rect.bottom() < layout.band.bottom());
                        for prev in &layout.pools[..idx] {
                            assert!(prev.x + prev.w <= rect.x || prev.bottom() <= rect.y);
                        }
                    }
                    let left = layout.node(0, 4, 300.);
                    let right = layout.node(1, 3, 300.);
                    assert!(left.x + left.w < layout.gutters[0]);
                    assert!(right.x > layout.gutters[1]);
                    if layout.stacked {
                        assert!(left.bottom().max(right.bottom()) < layout.center.y);
                    } else {
                        assert!(layout.gutters[0] < layout.center.x);
                        assert!(layout.gutters[1] > layout.center.x + layout.center.w);
                    }
                }
            }
        }
        let preview = Layout::new(true, 576., 268., [1, 0], 222., 0, true);
        assert!(!preview.stacked);
        assert_eq!(preview.band.h, 42.);
        assert_eq!(preview.height, 268.);
        let narrow = Layout::new(true, 430., 268., [1, 0], 230., 0, true);
        assert!(narrow.band_header > 0.);
        let side = Layout::new(false, 350., 420., [3, 2], 256., 2, true);
        assert!(side.center.bottom() < 420.);
        let full = Layout::new(false, 1500., 840., [1, 2], 256., 0, true);
        assert_eq!(full.band.h, 78.);
        assert_eq!(full.center.mid_y(), 840. * 0.68);
        assert!(full.top[0] > full.top[1]);
    }
}
