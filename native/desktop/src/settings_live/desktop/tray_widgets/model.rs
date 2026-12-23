//! Pure data model for the 4-column customizable `tray.widget` panel.
//!
//! Mirrors `src/shared/tray-widgets.ts` and `src/shared/plugin-slot-key.ts`
//! so GPUI reads and writes the exact same `appearance.trayWidgets` schema as
//! Electron and mobile sync.
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum BuiltinKind {
    NewSession,
    OpenKettu,
    Pages,
    Remote,
    Island,
    Sound,
    PreventSleep,
    Theme,
    Usage,
    Limits,
    Routines,
}

impl BuiltinKind {
    pub(crate) const ALL: [Self; 11] = [
        Self::NewSession,
        Self::OpenKettu,
        Self::Pages,
        Self::Remote,
        Self::Island,
        Self::Sound,
        Self::PreventSleep,
        Self::Theme,
        Self::Usage,
        Self::Limits,
        Self::Routines,
    ];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::NewSession => "new-session",
            Self::OpenKettu => "open-kettu",
            Self::Pages => "pages",
            Self::Remote => "remote",
            Self::Island => "island",
            Self::Sound => "sound",
            Self::PreventSleep => "prevent-sleep",
            Self::Theme => "theme",
            Self::Usage => "usage",
            Self::Limits => "limits",
            Self::Routines => "routines",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "new-session" => Some(Self::NewSession),
            "open-kettu" => Some(Self::OpenKettu),
            "pages" => Some(Self::Pages),
            "remote" => Some(Self::Remote),
            "island" => Some(Self::Island),
            "sound" => Some(Self::Sound),
            "prevent-sleep" => Some(Self::PreventSleep),
            "theme" => Some(Self::Theme),
            "usage" => Some(Self::Usage),
            "limits" => Some(Self::Limits),
            "routines" => Some(Self::Routines),
            _ => None,
        }
    }

    pub(crate) fn allowed_sizes(self) -> &'static [WidgetSize] {
        match self {
            Self::NewSession => &[WidgetSize::S4x1, WidgetSize::S2x1, WidgetSize::S1x1],
            Self::OpenKettu => &[WidgetSize::S2x1, WidgetSize::S1x1],
            Self::Pages => &[WidgetSize::S4x1],
            Self::Remote => &[WidgetSize::S2x1, WidgetSize::S1x1],
            Self::Island => &[WidgetSize::S1x1, WidgetSize::S2x1],
            Self::Sound => &[WidgetSize::S1x1, WidgetSize::S2x1],
            Self::PreventSleep => &[WidgetSize::S2x1, WidgetSize::S1x1],
            Self::Theme => &[WidgetSize::S1x1, WidgetSize::S2x1],
            Self::Usage => &[WidgetSize::S4x2, WidgetSize::S2x2, WidgetSize::S4x1],
            Self::Limits => &[WidgetSize::S4x2, WidgetSize::S4x2Bars, WidgetSize::S4x1],
            Self::Routines => &[WidgetSize::S4x1, WidgetSize::S2x1],
        }
    }

    pub(crate) fn default_size(self) -> WidgetSize {
        self.allowed_sizes()[0]
    }

    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::NewSession => "PencilEdit02Icon",
            Self::OpenKettu => "ComputerIcon",
            Self::Pages => "Store01Icon",
            Self::Remote => "ComputerPhoneSyncIcon",
            Self::Island => "AlignBoxTopCenterIcon",
            Self::Sound => "VolumeHighIcon",
            Self::PreventSleep => "Coffee01Icon",
            Self::Theme => "DarkModeIcon",
            Self::Usage => "Coins01Icon",
            Self::Limits => "PieChartIcon",
            Self::Routines => "TimeScheduleIcon",
        }
    }

    pub(crate) fn name(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::NewSession, false) => "New session",
            (Self::NewSession, true) => "新建会话",
            (Self::OpenKettu, false) => "Open Kettu",
            (Self::OpenKettu, true) => "打开 Kettu",
            (Self::Pages, false) => "Quick pages",
            (Self::Pages, true) => "常用页面",
            (Self::Remote, false) => "Remote access",
            (Self::Remote, true) => "远程访问",
            (Self::Island, false) => "Dynamic Island",
            (Self::Island, true) => "灵动岛",
            (Self::Sound, false) => "Sound",
            (Self::Sound, true) => "提示音",
            (Self::PreventSleep, false) => "Keep awake",
            (Self::PreventSleep, true) => "防止休眠",
            (Self::Theme, false) => "Appearance",
            (Self::Theme, true) => "外观",
            (Self::Usage, false) => "Usage",
            (Self::Usage, true) => "用量明细",
            (Self::Limits, false) => "Plan limits",
            (Self::Limits, true) => "套餐限额",
            (Self::Routines, false) => "Routines",
            (Self::Routines, true) => "定时任务",
        }
    }

    pub(crate) fn description(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::NewSession, false) => "Start a new session",
            (Self::NewSession, true) => "打开主窗口并新建会话",
            (Self::OpenKettu, false) => "Bring the main window forward",
            (Self::OpenKettu, true) => "快速唤起主窗口",
            (Self::Pages, false) => "Usage, Routines, Artifacts & Market",
            (Self::Pages, true) => "用量、定时任务、产物与市场",
            (Self::Remote, false) => "Toggle remote access & online count",
            (Self::Remote, true) => "开关远程访问并显示在线设备数",
            (Self::Island, false) => "Toggle notification island",
            (Self::Island, true) => "开关通知岛提醒",
            (Self::Sound, false) => "Mute or unmute notification sounds",
            (Self::Sound, true) => "一键开启或静音通知提示音",
            (Self::PreventSleep, false) => "Prevent idle sleep (Off / AC / Always)",
            (Self::PreventSleep, true) => "切换不休眠模式（关 / 充电 / 始终）",
            (Self::Theme, false) => "Cycle System, Light and Dark",
            (Self::Theme, true) => "切换跟随系统、浅色或深色",
            (Self::Usage, false) => "Spend, tokens & agent summary",
            (Self::Usage, true) => "费用与 Token 汇总",
            (Self::Limits, false) => "Account windows as cards, bars or strip",
            (Self::Limits, true) => "支持卡片、条形与紧凑摘要",
            (Self::Routines, false) => "Running state, approvals & next run",
            (Self::Routines, true) => "运行态、待审批数与下次排程",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WidgetKind {
    Builtin(BuiltinKind),
    Plugin(String),
}

impl WidgetKind {
    pub(crate) fn as_wire(&self) -> &str {
        match self {
            Self::Builtin(kind) => kind.as_wire(),
            Self::Plugin(key) => key.as_str(),
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        if let Some(kind) = BuiltinKind::from_wire(raw) {
            return Some(Self::Builtin(kind));
        }
        is_plugin_slot_key(raw).then(|| Self::Plugin(raw.to_owned()))
    }

    pub(crate) fn allowed_sizes(&self) -> &'static [WidgetSize] {
        match self {
            Self::Builtin(kind) => kind.allowed_sizes(),
            Self::Plugin(_) => &[WidgetSize::S2x1, WidgetSize::S4x1],
        }
    }

    pub(crate) fn default_size(&self) -> WidgetSize {
        match self {
            Self::Builtin(kind) => kind.default_size(),
            Self::Plugin(_) => WidgetSize::S2x1,
        }
    }

    pub(crate) fn next_size(&self, current: WidgetSize) -> WidgetSize {
        let allowed = self.allowed_sizes();
        let idx = allowed.iter().position(|s| *s == current).unwrap_or(0);
        allowed[(idx + 1) % allowed.len()]
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WidgetSize {
    S1x1,
    S2x1,
    S4x1,
    S2x2,
    S4x2,
    S4x2Bars,
}

impl WidgetSize {
    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::S1x1 => "1x1",
            Self::S2x1 => "2x1",
            Self::S4x1 => "4x1",
            Self::S2x2 => "2x2",
            Self::S4x2 => "4x2",
            Self::S4x2Bars => "4x2-bars",
        }
    }

    pub(crate) fn from_wire(raw: &str) -> Option<Self> {
        match raw {
            "1x1" => Some(Self::S1x1),
            "2x1" => Some(Self::S2x1),
            "4x1" => Some(Self::S4x1),
            "2x2" => Some(Self::S2x2),
            "4x2" => Some(Self::S4x2),
            "4x2-bars" => Some(Self::S4x2Bars),
            _ => None,
        }
    }

    pub(crate) fn cols(self) -> usize {
        match self {
            Self::S1x1 => 1,
            Self::S2x1 | Self::S2x2 => 2,
            Self::S4x1 | Self::S4x2 | Self::S4x2Bars => 4,
        }
    }

    pub(crate) fn chip_label(self, zh: bool) -> &'static str {
        match self {
            Self::S1x1 => "1×1",
            Self::S2x1 => "2×1",
            Self::S4x1 => "4×1",
            Self::S2x2 => "2×2",
            Self::S4x2 => "4×2",
            Self::S4x2Bars => {
                if zh {
                    "条形"
                } else {
                    "Bars"
                }
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WidgetItem {
    pub(crate) kind: WidgetKind,
    pub(crate) size: WidgetSize,
}

impl WidgetItem {
    pub(crate) fn builtin(kind: BuiltinKind, size: WidgetSize) -> Self {
        Self {
            kind: WidgetKind::Builtin(kind),
            size,
        }
    }

    pub(crate) fn to_wire(&self) -> Value {
        json!({
            "kind": self.kind.as_wire(),
            "size": self.size.as_wire(),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PresetId {
    Balanced,
    Compact,
    Power,
}

impl PresetId {
    pub(crate) const ALL: [Self; 3] = [Self::Balanced, Self::Compact, Self::Power];

    pub(crate) fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Balanced, false) => "Balanced",
            (Self::Balanced, true) => "标准",
            (Self::Compact, false) => "Compact",
            (Self::Compact, true) => "极简",
            (Self::Power, false) => "Power",
            (Self::Power, true) => "重度",
        }
    }

    pub(crate) fn items(self) -> Vec<WidgetItem> {
        match self {
            Self::Balanced => vec![
                WidgetItem::builtin(BuiltinKind::NewSession, WidgetSize::S4x1),
                WidgetItem::builtin(BuiltinKind::Remote, WidgetSize::S2x1),
                WidgetItem::builtin(BuiltinKind::Island, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::Sound, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::Usage, WidgetSize::S4x2),
                WidgetItem::builtin(BuiltinKind::Limits, WidgetSize::S4x2),
            ],
            Self::Compact => vec![
                WidgetItem::builtin(BuiltinKind::NewSession, WidgetSize::S4x1),
                WidgetItem::builtin(BuiltinKind::Remote, WidgetSize::S2x1),
                WidgetItem::builtin(BuiltinKind::Usage, WidgetSize::S2x2),
                WidgetItem::builtin(BuiltinKind::Island, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::Sound, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::Limits, WidgetSize::S4x1),
            ],
            Self::Power => vec![
                WidgetItem::builtin(BuiltinKind::NewSession, WidgetSize::S2x1),
                WidgetItem::builtin(BuiltinKind::Remote, WidgetSize::S2x1),
                WidgetItem::builtin(BuiltinKind::Island, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::Sound, WidgetSize::S1x1),
                WidgetItem::builtin(BuiltinKind::PreventSleep, WidgetSize::S2x1),
                WidgetItem::builtin(BuiltinKind::Routines, WidgetSize::S4x1),
                WidgetItem::builtin(BuiltinKind::Usage, WidgetSize::S4x1),
                WidgetItem::builtin(BuiltinKind::Limits, WidgetSize::S4x2Bars),
            ],
        }
    }
}

/// Validates `^p[0-9a-f]{12}/[a-z][a-z0-9-]{0,39}$` matching `src/shared/plugin-slot-key.ts`.
pub(crate) fn is_plugin_slot_key(raw: &str) -> bool {
    let Some((plugin_id, entry_id)) = raw.split_once('/') else {
        return false;
    };
    if entry_id.contains('/') {
        return false;
    }
    let valid_plugin = plugin_id.len() == 13
        && plugin_id.starts_with('p')
        && plugin_id.as_bytes()[1..]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !valid_plugin {
        return false;
    }
    let bytes = entry_id.as_bytes();
    if bytes.is_empty() || bytes.len() > 40 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Lenient reader mirroring `readTrayWidgets` in `src/shared/tray-widgets.ts`.
pub(crate) fn read_widgets(raw: &[Value], fallback_on_empty: bool) -> Vec<WidgetItem> {
    if raw.is_empty() {
        return if fallback_on_empty {
            PresetId::Balanced.items()
        } else {
            Vec::new()
        };
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(kind_str) = obj.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let Some(kind) = WidgetKind::from_wire(kind_str) else {
            continue;
        };
        if !seen.insert(kind.clone()) {
            continue;
        }
        let allowed = kind.allowed_sizes();
        let size = obj
            .get("size")
            .and_then(Value::as_str)
            .and_then(WidgetSize::from_wire)
            .filter(|size| allowed.contains(size))
            .unwrap_or_else(|| kind.default_size());
        out.push(WidgetItem { kind, size });
    }
    out
}

pub(crate) fn write_widgets(items: &[WidgetItem]) -> Vec<Value> {
    items.iter().map(WidgetItem::to_wire).collect()
}

pub(crate) fn matching_preset(items: &[WidgetItem]) -> Option<PresetId> {
    PresetId::ALL
        .into_iter()
        .find(|preset| preset.items() == items)
}

pub(crate) fn add_widget(items: &[WidgetItem], kind: WidgetKind) -> Vec<WidgetItem> {
    let mut next = items.to_vec();
    if next.iter().any(|existing| existing.kind == kind) {
        return next;
    }
    let size = kind.default_size();
    next.push(WidgetItem { kind, size });
    next
}

pub(crate) fn remove_widget(items: &[WidgetItem], kind: &WidgetKind) -> Vec<WidgetItem> {
    items
        .iter()
        .filter(|existing| &existing.kind != kind)
        .cloned()
        .collect()
}

pub(crate) fn cycle_widget_size(items: &[WidgetItem], kind: &WidgetKind) -> Vec<WidgetItem> {
    items
        .iter()
        .map(|existing| {
            if &existing.kind == kind {
                WidgetItem {
                    kind: existing.kind.clone(),
                    size: existing.kind.next_size(existing.size),
                }
            } else {
                existing.clone()
            }
        })
        .collect()
}

pub(crate) fn move_widget(items: &[WidgetItem], index: usize, delta: isize) -> Vec<WidgetItem> {
    if items.len() < 2 || index >= items.len() {
        return items.to_vec();
    }
    let target = (index as isize + delta).clamp(0, (items.len() - 1) as isize) as usize;
    if target == index {
        return items.to_vec();
    }
    let mut next = items.to_vec();
    next.swap(index, target);
    next
}

/// Packs widget indices into 4-column rows while preserving exact item order.
pub(crate) fn pack_rows(items: &[WidgetItem]) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut used = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let cols = item.size.cols();
        if used + cols > 4 && !current.is_empty() {
            rows.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push(idx);
        used += cols;
        if used >= 4 {
            rows.push(std::mem::take(&mut current));
            used = 0;
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_plugin_slot_keys_matching_shared_contract() {
        assert!(is_plugin_slot_key("p0123456789ab/tile"));
        assert!(is_plugin_slot_key("pabcdef012345/status-bar-1"));
        assert!(!is_plugin_slot_key("p0123456789a/tile"));
        assert!(!is_plugin_slot_key("p0123456789AB/tile"));
        assert!(!is_plugin_slot_key("p0123456789ab/1tile"));
        assert!(!is_plugin_slot_key("p0123456789ab/tile/extra"));
        assert!(!is_plugin_slot_key("not-a-key"));
    }

    #[test]
    fn lenient_reader_dedupes_coerces_invalid_sizes_and_preserves_plugin_tiles() {
        let raw = vec![
            json!({ "kind": "new-session", "size": "4x2" }),
            json!({ "kind": "new-session", "size": "2x1" }),
            json!({ "kind": "unknown-future", "size": "2x1" }),
            json!({ "kind": "p0123456789ab/ci-tile", "size": "4x1" }),
            json!({ "kind": "p0123456789ab/bad-size", "size": "1x1" }),
        ];
        let items = read_widgets(&raw, true);
        assert_eq!(
            items,
            vec![
                WidgetItem::builtin(BuiltinKind::NewSession, WidgetSize::S4x1),
                WidgetItem {
                    kind: WidgetKind::Plugin("p0123456789ab/ci-tile".into()),
                    size: WidgetSize::S4x1,
                },
                WidgetItem {
                    kind: WidgetKind::Plugin("p0123456789ab/bad-size".into()),
                    size: WidgetSize::S2x1,
                },
            ]
        );
        assert_eq!(read_widgets(&[], true), PresetId::Balanced.items());
        assert!(read_widgets(&[], false).is_empty());
    }

    #[test]
    fn presets_mutations_and_four_column_row_packing_work_consistently() {
        let balanced = PresetId::Balanced.items();
        assert_eq!(matching_preset(&balanced), Some(PresetId::Balanced));
        let wire = write_widgets(&balanced);
        assert_eq!(read_widgets(&wire, false), balanced);

        let plugin = WidgetKind::Plugin("p0123456789ab/tile".into());
        let with_plugin = add_widget(&balanced, plugin.clone());
        assert_eq!(with_plugin.len(), balanced.len() + 1);
        assert_eq!(matching_preset(&with_plugin), None);
        // Adding same widget again is a no-op.
        assert_eq!(add_widget(&with_plugin, plugin.clone()), with_plugin);

        let resized = cycle_widget_size(&with_plugin, &plugin);
        assert_eq!(resized.last().unwrap().size, WidgetSize::S4x1);
        let cycled_back = cycle_widget_size(&resized, &plugin);
        assert_eq!(cycled_back.last().unwrap().size, WidgetSize::S2x1);

        let moved = move_widget(&with_plugin, with_plugin.len() - 1, -1);
        assert_eq!(moved[moved.len() - 2].kind, plugin);

        let removed = remove_widget(&moved, &plugin);
        assert_eq!(matching_preset(&removed), Some(PresetId::Balanced));

        let rows = pack_rows(&balanced);
        // Balanced: 4x1 | 2x1 + 1x1 + 1x1 | 4x2 | 4x2
        assert_eq!(rows, vec![vec![0], vec![1, 2, 3], vec![4], vec![5]]);
    }
}
