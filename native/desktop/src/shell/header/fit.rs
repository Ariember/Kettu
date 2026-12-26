//! Header density follows the room left after caption buttons and panel tools.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tier {
    #[default]
    Wide,
    Mid,
    Narrow,
    Tiny,
}

impl Tier {
    pub(super) fn compact(self) -> bool {
        matches!(self, Self::Narrow | Self::Tiny)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub priority: u8,
    pub widths: [f32; 4],
}

impl Size {
    pub(super) fn width(self, tier: Tier) -> f32 {
        self.widths[tier as usize]
    }
}

pub(super) struct Fit {
    pub tier: Tier,
    pub visible: Vec<bool>,
}

pub(super) fn fit(room: f32, crumb: bool, previous: Tier, sizes: &[Size]) -> Fit {
    let wide = sizes.iter().map(|s| s.width(Tier::Wide)).sum::<f32>()
        + 8. * sizes.len().saturating_sub(1) as f32;
    let tier = if room >= 580. && wide <= room - 88. - 168. - if crumb { 136. } else { 0. } {
        Tier::Wide
    } else if room >= if previous.compact() { 464. } else { 440. } {
        Tier::Mid
    } else if room >= if previous == Tier::Tiny { 314. } else { 290. } {
        Tier::Narrow
    } else {
        Tier::Tiny
    };
    let mut visible = vec![true; sizes.len()];
    if tier == Tier::Wide || sizes.is_empty() {
        return Fit { tier, visible };
    }
    let title = match tier {
        Tier::Wide | Tier::Mid => 156.,
        Tier::Narrow => 132.,
        Tier::Tiny => 100.,
    };
    let breadcrumb = if !crumb {
        0.
    } else if tier.compact() {
        44.
    } else {
        136.
    };
    let budget = (room - 68. - title - breadcrumb).max(0.);
    let total = sizes.iter().map(|s| s.width(tier)).sum::<f32>() + 4. * (sizes.len() - 1) as f32;
    if total <= budget || (sizes.len() == 1 && total <= (budget + 8.).max(36.)) {
        return Fit { tier, visible };
    }
    // Reserve +N before ranking. Keep the original order on screen, including ties.
    let mut ranked: Vec<_> = sizes.iter().enumerate().collect();
    ranked.sort_by_key(|(_, s)| s.priority);
    visible.fill(false);
    let mut used = 36.;
    for (index, size) in ranked {
        used += size.width(tier) + 4.;
        if used > budget {
            break;
        }
        visible[index] = true;
    }
    Fit { tier, visible }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_header_has_hysteresis_and_preserves_the_running_plan() {
        let plan = Size {
            priority: 25,
            widths: [236., 176., 56., 26.],
        };
        let pr = Size {
            priority: 35,
            widths: [64.; 4],
        };
        let worktree = Size {
            priority: 30,
            widths: [26.; 4],
        };
        let sizes = &[pr, plan, worktree];
        assert_eq!(fit(750., true, Tier::Narrow, sizes).tier, Tier::Wide);
        assert_eq!(fit(450., false, Tier::Mid, sizes).tier, Tier::Mid);
        assert_eq!(fit(450., false, Tier::Narrow, sizes).tier, Tier::Narrow);
        assert_eq!(fit(300., false, Tier::Tiny, sizes).tier, Tier::Tiny);
        assert_eq!(
            fit(300., false, Tier::Narrow, sizes).visible,
            [false, true, false]
        );
        assert_eq!(fit(225., false, Tier::Wide, &[plan]).visible, [true]);
        assert_eq!(fit(225., true, Tier::Wide, sizes).visible, [false; 3]);
    }
}
