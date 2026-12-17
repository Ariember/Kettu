#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChangeKind {
    Added,
    Modified,
    Renamed,
    Deleted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffLineKind {
    Context,
    Add,
    Del,
}

#[derive(Clone, Copy)]
pub(super) struct DiffLine {
    pub(super) kind: DiffLineKind,
    pub(super) old_line: Option<u32>,
    pub(super) new_line: Option<u32>,
    pub(super) text: &'static str,
    pub(super) emphasis: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) struct DiffHunk {
    pub(super) header: &'static str,
    pub(super) hidden_context: &'static [(u32, &'static str)],
    pub(super) lines: &'static [DiffLine],
}

#[derive(Clone)]
pub(super) struct SyntheticFile {
    pub(super) path: String,
    pub(super) language: &'static str,
    pub(super) saved_content: String,
    pub(super) current_content: String,
    pub(super) change: Option<ChangeKind>,
    pub(super) touched_this_turn: bool,
    pub(super) ignored: bool,
    pub(super) insertions: usize,
    pub(super) deletions: usize,
    pub(super) hunks: &'static [DiffHunk],
}

impl SyntheticFile {
    pub(super) fn is_dirty(&self) -> bool {
        self.current_content != self.saved_content
    }
}

#[derive(Clone)]
pub(super) struct GitBranchInfo {
    pub(super) name: String,
    pub(super) upstream: Option<String>,
    pub(super) ahead: usize,
    pub(super) behind: usize,
    pub(super) is_default: bool,
}

#[derive(Clone, Copy)]
pub(super) struct CommitFileChange {
    pub(super) path: &'static str,
    pub(super) status: ChangeKind,
    pub(super) insertions: usize,
    pub(super) deletions: usize,
    pub(super) hunks: &'static [DiffHunk],
}

#[derive(Clone, Copy)]
pub(super) struct CommitNode {
    pub(super) oid: &'static str,
    pub(super) short_oid: &'static str,
    pub(super) subject: &'static str,
    pub(super) body: &'static str,
    pub(super) author: &'static str,
    pub(super) initials: &'static str,
    pub(super) time_en: &'static str,
    pub(super) time_zh: &'static str,
    pub(super) pushed: bool,
    pub(super) lane: usize,
    pub(super) active_lanes: &'static [usize],
    pub(super) refs: &'static [&'static str],
    pub(super) files: &'static [CommitFileChange],
}

#[derive(Clone, Copy)]
pub(super) struct StashItem {
    pub(super) stash_ref: &'static str,
    pub(super) branch: &'static str,
    pub(super) message: &'static str,
    pub(super) age_en: &'static str,
    pub(super) age_zh: &'static str,
    pub(super) hunks: &'static [DiffHunk],
}

#[derive(Clone)]
pub(super) struct TerminalSeed {
    pub(super) name: String,
    pub(super) cwd: String,
    pub(super) linked_session: bool,
}

pub(super) struct ProjectData {
    pub(super) key: String,
    pub(super) local_root: Option<std::path::PathBuf>,
    pub(super) folders: Vec<String>,
    pub(super) files: Vec<SyntheticFile>,
    pub(super) branches: Vec<GitBranchInfo>,
    pub(super) active_branch: usize,
    pub(super) commits: &'static [CommitNode],
    pub(super) stashes: &'static [StashItem],
    pub(super) folder_choices: Vec<String>,
    pub(super) initial_terminals: Vec<TerminalSeed>,
}

impl ProjectData {
    pub(super) fn seed(key: &str, demo: bool) -> Self {
        match (demo, key) {
            (true, "habit-tracker") => seed_habit_tracker(key),
            (true, "notes-api") => seed_notes_api(key),
            _ => seed_empty(key),
        }
    }

    pub(super) fn seed_local(key: &str, folder: std::path::PathBuf) -> Self {
        let choice = if key.trim().is_empty() {
            "~/workspace".to_string()
        } else {
            key.trim().to_string()
        };
        ProjectData {
            key: key.trim().to_string(),
            local_root: Some(folder),
            folders: Vec::new(),
            files: Vec::new(),
            branches: Vec::new(),
            active_branch: 0,
            commits: &[],
            stashes: &[],
            folder_choices: vec![choice],
            initial_terminals: Vec::new(),
        }
    }
}

fn seed_empty(key: &str) -> ProjectData {
    ProjectData {
        key: key.into(),
        local_root: None,
        folders: Vec::new(),
        files: Vec::new(),
        branches: Vec::new(),
        active_branch: 0,
        commits: &[],
        stashes: &[],
        folder_choices: vec!["~/workspace".to_string()],
        initial_terminals: Vec::new(),
    }
}

static CALENDAR_HUNKS: &[DiffHunk] = &[DiffHunk {
    header: "@@ -4,6 +4,11 @@ export function dayKey(epochMs, timeZone)",
    hidden_context: &[
        (
            1,
            "const FORMATTERS = new Map<string, Intl.DateTimeFormat>()",
        ),
        (
            2,
            "export const normalizeZone = (tz: string) => tz.trim() || 'UTC'",
        ),
    ],
    lines: &[
        DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(4),
            new_line: Some(4),
            text: "export function dayKey(epochMs: number, timeZone: string): string {",
            emphasis: None,
        },
        DiffLine {
            kind: DiffLineKind::Del,
            old_line: Some(5),
            new_line: None,
            text: "  return new Date(epochMs).toISOString().slice(0, 10)",
            emphasis: Some("toISOString()"),
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(5),
            text: "  const zone = normalizeZone(timeZone)",
            emphasis: Some("normalizeZone"),
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(6),
            text: "  return formatterFor(zone).format(new Date(epochMs))",
            emphasis: Some("formatterFor"),
        },
        DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(6),
            new_line: Some(7),
            text: "}",
            emphasis: None,
        },
    ],
}];

static STREAKS_HUNKS: &[DiffHunk] = &[
    DiffHunk {
        header: "@@ -8,7 +8,10 @@ export function computeStreak(checkIns, tz)",
        hidden_context: &[
            (1, "import { dayKey } from './calendar'"),
            (2, ""),
            (
                3,
                "export interface CheckIn { habitId: string; atMs: number }",
            ),
        ],
        lines: &[
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(8),
                new_line: Some(8),
                text: "export function computeStreak(checkIns: CheckIn[], tz: string): number {",
                emphasis: None,
            },
            DiffLine {
                kind: DiffLineKind::Del,
                old_line: Some(9),
                new_line: None,
                text: "  const days = [...new Set(checkIns.map((c) => Math.floor(c.atMs / 86_400_000)))]",
                emphasis: Some("86_400_000"),
            },
            DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(9),
                text: "  const days = [...new Set(checkIns.map((c) => dayKey(c.atMs, tz)))].sort().reverse()",
                emphasis: Some("dayKey"),
            },
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(10),
                new_line: Some(10),
                text: "  if (days.length === 0) return 0",
                emphasis: None,
            },
        ],
    },
    DiffHunk {
        header: "@@ -18,4 +21,8 @@ export function computeStreak(checkIns, tz)",
        hidden_context: &[
            (12, "  let count = 1"),
            (13, "  for (let i = 1; i < days.length; i++) {"),
            (
                14,
                "    if (isPreviousDay(days[i], days[i - 1])) count += 1",
            ),
            (15, "  }"),
        ],
        lines: &[
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(18),
                new_line: Some(21),
                text: "  return count",
                emphasis: None,
            },
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(19),
                new_line: Some(22),
                text: "}",
                emphasis: None,
            },
            DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(23),
                text: "export const weeklyRate = (hit: number, opportunities = 35) => hit / opportunities",
                emphasis: Some("weeklyRate"),
            },
        ],
    },
];

static REPORT_HUNKS: &[DiffHunk] = &[DiffHunk {
    header: "@@ -0,0 +1,8 @@ new file src/report.ts",
    hidden_context: &[],
    lines: &[
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(1),
            text: "import { computeStreak, weeklyRate, type CheckIn } from './streaks'",
            emphasis: None,
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(2),
            text: "export function retentionSummary(events: CheckIn[], hit: number, tz: string) {",
            emphasis: Some("retentionSummary"),
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(3),
            text: "  return { retention: weeklyRate(hit), longestStreak: computeStreak(events, tz) }",
            emphasis: None,
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(4),
            text: "}",
            emphasis: None,
        },
    ],
}];

static LEGACY_UTC_HUNKS: &[DiffHunk] = &[DiffHunk {
    header: "@@ -1,2 +0,0 @@ deleted src/utc_day.ts",
    hidden_context: &[],
    lines: &[DiffLine {
        kind: DiffLineKind::Del,
        old_line: Some(1),
        new_line: None,
        text: "export const utcDay = (ms: number) => Math.floor(ms / 86_400_000)",
        emphasis: Some("utcDay"),
    }],
}];

static HABIT_COMMITS: &[CommitNode] = &[
    CommitNode {
        oid: "9f4c2a18e7b310d45c8a2901f6b4e8d12a77c3e1",
        short_oid: "9f4c2a1",
        subject: "fix(calendar): convert check-in timestamps to local IANA date",
        body: "Replaces UTC ISO slicing with Intl.DateTimeFormat so late check-ins stay on the local day.",
        author: "Alex Chen",
        initials: "AC",
        time_en: "12m ago",
        time_zh: "12 分钟前",
        pushed: false,
        lane: 0,
        active_lanes: &[0, 1],
        refs: &["HEAD -> feat/local-streaks"],
        files: &[
            CommitFileChange {
                path: "src/calendar.ts",
                status: ChangeKind::Modified,
                insertions: 2,
                deletions: 1,
                hunks: CALENDAR_HUNKS,
            },
            CommitFileChange {
                path: "src/utc_day.ts",
                status: ChangeKind::Deleted,
                insertions: 0,
                deletions: 1,
                hunks: LEGACY_UTC_HUNKS,
            },
        ],
    },
    CommitNode {
        oid: "5b81d0f4c2a917e640b38d22a11c9e450f318b04",
        short_oid: "5b81d0f",
        subject: "feat(report): add Q4 retention summary helper",
        body: "Aggregates weekly check-in ratios and longest active streak count.",
        author: "Alex Chen",
        initials: "AC",
        time_en: "1h ago",
        time_zh: "1 小时前",
        pushed: true,
        lane: 0,
        active_lanes: &[0, 1],
        refs: &["origin/feat/local-streaks"],
        files: &[CommitFileChange {
            path: "src/report.ts",
            status: ChangeKind::Added,
            insertions: 4,
            deletions: 0,
            hunks: REPORT_HUNKS,
        }],
    },
    CommitNode {
        oid: "c018f3b7a4d2910e6f85c31b7d2049e8a1b5c772",
        short_oid: "c018f3b",
        subject: "chore: baseline habit-tracker workspace",
        body: "Initial streak calendar and test harness configuration.",
        author: "Maya Lin",
        initials: "ML",
        time_en: "yesterday",
        time_zh: "昨天",
        pushed: true,
        lane: 1,
        active_lanes: &[0],
        refs: &["main", "origin/main"],
        files: &[],
    },
];

static HABIT_STASHES: &[StashItem] = &[StashItem {
    stash_ref: "stash@{0}",
    branch: "feat/local-streaks",
    message: "WIP: CSV export column headers",
    age_en: "35m ago",
    age_zh: "35 分钟前",
    hunks: REPORT_HUNKS,
}];

fn seed_habit_tracker(key: &str) -> ProjectData {
    let folders = vec!["src".to_string(), "tests".to_string(), "dist".to_string()];

    let calendar_ts = "const FORMATTERS = new Map<string, Intl.DateTimeFormat>()\n\nexport const normalizeZone = (tz: string) => tz.trim() || 'UTC'\n\nfunction formatterFor(zone: string): Intl.DateTimeFormat {\n  let fmt = FORMATTERS.get(zone)\n  if (!fmt) {\n    fmt = new Intl.DateTimeFormat('en-CA', { timeZone: zone })\n    FORMATTERS.set(zone, fmt)\n  }\n  return fmt\n}\n\nexport function dayKey(epochMs: number, timeZone: string): string {\n  const zone = normalizeZone(timeZone)\n  return formatterFor(zone).format(new Date(epochMs))\n}\n".to_string();

    let streaks_ts = "import { dayKey } from './calendar'\n\nexport interface CheckIn {\n  habitId: string\n  atMs: number\n}\n\nexport function computeStreak(checkIns: CheckIn[], tz: string): number {\n  const days = [...new Set(checkIns.map((c) => dayKey(c.atMs, tz)))].sort().reverse()\n  if (days.length === 0) return 0\n  let count = 1\n  for (let i = 1; i < days.length; i++) {\n    const prev = Date.parse(`${days[i - 1]}T00:00:00Z`)\n    const curr = Date.parse(`${days[i]}T00:00:00Z`)\n    if (prev - curr === 86_400_000) count += 1\n    else break\n  }\n  return count\n}\n\nexport const weeklyRate = (hit: number, opportunities = 35) =>\n  opportunities <= 0 ? 0 : Math.min(1, hit / opportunities)\n".to_string();

    let report_ts = "import { computeStreak, weeklyRate, type CheckIn } from './streaks'\n\nexport function retentionSummary(events: CheckIn[], checkIns: number, tz: string) {\n  const retention = weeklyRate(checkIns, 35)\n  return {\n    checkIns,\n    retention,\n    longestStreak: computeStreak(events, tz),\n  }\n}\n".to_string();

    let test_ts = "import { describe, expect, it } from 'vitest'\nimport { computeStreak } from '../src/streaks'\n\ndescribe('computeStreak', () => {\n  it('keeps late-evening check-ins on the local calendar date', () => {\n    const events = [\n      { habitId: 'read', atMs: Date.parse('2026-12-15T16:30:00Z') },\n      { habitId: 'read', atMs: Date.parse('2026-12-16T16:45:00Z') },\n    ]\n    expect(computeStreak(events, 'Asia/Shanghai')).toBe(2)\n  })\n})\n".to_string();

    let readme = format!(
        "# {key}\n\nLocal habit streak & retention workspace.\n\n- `src/calendar.ts` — IANA timezone calendar day keys\n- `src/streaks.ts` — consecutive day counter & weekly completion ratio\n- `src/report.ts` — Q4 retention summary builder\n\n> Isolated synthetic tree: edits stay in memory and never touch local disk.\n"
    );

    let pkg_json = format!(
        "{{\n  \"name\": \"{key}\",\n  \"version\": \"0.4.2\",\n  \"private\": true,\n  \"type\": \"module\"\n}}\n"
    );

    let files = vec![
        SyntheticFile {
            path: "src/streaks.ts".to_string(),
            language: "typescript",
            saved_content: streaks_ts.clone(),
            current_content: streaks_ts,
            change: Some(ChangeKind::Modified),
            touched_this_turn: true,
            ignored: false,
            insertions: 2,
            deletions: 1,
            hunks: STREAKS_HUNKS,
        },
        SyntheticFile {
            path: "src/calendar.ts".to_string(),
            language: "typescript",
            saved_content: calendar_ts.clone(),
            current_content: calendar_ts,
            change: Some(ChangeKind::Modified),
            touched_this_turn: true,
            ignored: false,
            insertions: 2,
            deletions: 1,
            hunks: CALENDAR_HUNKS,
        },
        SyntheticFile {
            path: "src/report.ts".to_string(),
            language: "typescript",
            saved_content: report_ts.clone(),
            current_content: report_ts,
            change: Some(ChangeKind::Added),
            touched_this_turn: true,
            ignored: false,
            insertions: 4,
            deletions: 0,
            hunks: REPORT_HUNKS,
        },
        SyntheticFile {
            path: "tests/streaks.test.ts".to_string(),
            language: "typescript",
            saved_content: test_ts.clone(),
            current_content: test_ts,
            change: None,
            touched_this_turn: true,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
        SyntheticFile {
            path: "README.md".to_string(),
            language: "markdown",
            saved_content: readme.clone(),
            current_content: readme,
            change: None,
            touched_this_turn: false,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
        SyntheticFile {
            path: "package.json".to_string(),
            language: "json",
            saved_content: pkg_json.clone(),
            current_content: pkg_json,
            change: None,
            touched_this_turn: false,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
        SyntheticFile {
            path: "dist/bundle.js".to_string(),
            language: "javascript",
            saved_content: "// gitignored build output\nexport const VERSION = '0.4.2'\n"
                .to_string(),
            current_content: "// gitignored build output\nexport const VERSION = '0.4.2'\n"
                .to_string(),
            change: None,
            touched_this_turn: false,
            ignored: true,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
    ];

    let branches = vec![
        GitBranchInfo {
            name: "feat/local-streaks".to_string(),
            upstream: Some("origin/feat/local-streaks".to_string()),
            ahead: 1,
            behind: 0,
            is_default: false,
        },
        GitBranchInfo {
            name: "main".to_string(),
            upstream: Some("origin/main".to_string()),
            ahead: 0,
            behind: 0,
            is_default: true,
        },
    ];

    ProjectData {
        key: key.to_string(),
        local_root: None,
        folders,
        files,
        branches,
        active_branch: 0,
        commits: HABIT_COMMITS,
        stashes: HABIT_STASHES,
        folder_choices: vec![
            format!("~/workspace/{key}"),
            format!("~/workspace/{key}/src"),
            format!("~/workspace/{key}/tests"),
        ],
        initial_terminals: vec![TerminalSeed {
            name: key.to_string(),
            cwd: format!("~/workspace/{key}"),
            linked_session: true,
        }],
    }
}

static LIMITER_HUNKS: &[DiffHunk] = &[DiffHunk {
    header: "@@ -5,5 +5,7 @@ export function activeRequests(requests, now, interval)",
    hidden_context: &[(
        1,
        "export interface RateWindow { limit: number; intervalMs: number }",
    )],
    lines: &[
        DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(5),
            new_line: Some(5),
            text: "export function activeRequests(requests: number[], now: number, interval: number) {",
            emphasis: None,
        },
        DiffLine {
            kind: DiffLineKind::Del,
            old_line: Some(6),
            new_line: None,
            text: "  return requests.filter((time) => time >= now - interval)",
            emphasis: Some(">="),
        },
        DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(6),
            text: "  return requests.filter((time) => time > now - interval)",
            emphasis: Some(">"),
        },
        DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(7),
            new_line: Some(7),
            text: "}",
            emphasis: None,
        },
    ],
}];

static NOTES_COMMITS: &[CommitNode] = &[
    CommitNode {
        oid: "7d3e91a2c4f8015b6e29c3a7d104b8e29f51a6c0",
        short_oid: "7d3e91a",
        subject: "fix(limiter): exclude exact boundary timestamp from active window",
        body: "Matches strict sliding-window cutoff so expired boundary slots release immediately.",
        author: "Alex Chen",
        initials: "AC",
        time_en: "18m ago",
        time_zh: "18 分钟前",
        pushed: false,
        lane: 0,
        active_lanes: &[0],
        refs: &["HEAD -> feat/sliding-limiter"],
        files: &[CommitFileChange {
            path: "src/limiter.ts",
            status: ChangeKind::Modified,
            insertions: 1,
            deletions: 1,
            hunks: LIMITER_HUNKS,
        }],
    },
    CommitNode {
        oid: "1f05b8d3e9a4721c60d38f19b4a2c7e83d109a44",
        short_oid: "1f05b8d",
        subject: "chore: initialize notes-api service",
        body: "Adds POST /notes payload validation and tests.",
        author: "Alex Chen",
        initials: "AC",
        time_en: "2d ago",
        time_zh: "2 天前",
        pushed: true,
        lane: 0,
        active_lanes: &[0],
        refs: &["main", "origin/main"],
        files: &[],
    },
];

static NOTES_STASHES: &[StashItem] = &[StashItem {
    stash_ref: "stash@{0}",
    branch: "feat/sliding-limiter",
    message: "WIP: Retry-After header rounding",
    age_en: "1h ago",
    age_zh: "1 小时前",
    hunks: LIMITER_HUNKS,
}];

fn seed_notes_api(key: &str) -> ProjectData {
    let folders = vec!["src".to_string(), "tests".to_string(), "dist".to_string()];

    let limiter_ts = "export interface RateWindow {\n  limit: number\n  intervalMs: number\n}\n\nexport function activeRequests(requests: number[], now: number, interval: number): number[] {\n  return requests.filter((time) => time > now - interval)\n}\n".to_string();

    let notes_ts = "export const MAX_TITLE = 140\n\nexport function validateNote(title: string, body: string): string | null {\n  if (!title.trim()) return 'title is required'\n  if (title.length > MAX_TITLE) return 'title exceeds 140 chars'\n  if (body.length > 32_768) return 'body exceeds 32 KiB'\n  return null\n}\n".to_string();

    let test_ts = "import { describe, expect, it } from 'vitest'\nimport { validateNote } from '../src/notes'\n\ndescribe('POST /notes validation', () => {\n  it('rejects blank title with 400 error message', () => {\n    expect(validateNote('   ', 'hello')).toBe('title is required')\n  })\n})\n".to_string();

    let readme = format!(
        "# {key}\n\nNotes HTTP service with sliding-window rate limiter.\n\n> Isolated synthetic tree: edits stay in memory.\n"
    );

    let files = vec![
        SyntheticFile {
            path: "src/limiter.ts".to_string(),
            language: "typescript",
            saved_content: limiter_ts.clone(),
            current_content: limiter_ts,
            change: Some(ChangeKind::Modified),
            touched_this_turn: true,
            ignored: false,
            insertions: 1,
            deletions: 1,
            hunks: LIMITER_HUNKS,
        },
        SyntheticFile {
            path: "src/notes.ts".to_string(),
            language: "typescript",
            saved_content: notes_ts.clone(),
            current_content: notes_ts,
            change: None,
            touched_this_turn: true,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
        SyntheticFile {
            path: "tests/notes.test.ts".to_string(),
            language: "typescript",
            saved_content: test_ts.clone(),
            current_content: test_ts,
            change: None,
            touched_this_turn: true,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
        SyntheticFile {
            path: "README.md".to_string(),
            language: "markdown",
            saved_content: readme.clone(),
            current_content: readme,
            change: None,
            touched_this_turn: false,
            ignored: false,
            insertions: 0,
            deletions: 0,
            hunks: &[],
        },
    ];

    ProjectData {
        key: key.to_string(),
        local_root: None,
        folders,
        files,
        branches: vec![
            GitBranchInfo {
                name: "feat/sliding-limiter".to_string(),
                upstream: Some("origin/feat/sliding-limiter".to_string()),
                ahead: 1,
                behind: 0,
                is_default: false,
            },
            GitBranchInfo {
                name: "main".to_string(),
                upstream: Some("origin/main".to_string()),
                ahead: 0,
                behind: 0,
                is_default: true,
            },
        ],
        active_branch: 0,
        commits: NOTES_COMMITS,
        stashes: NOTES_STASHES,
        folder_choices: vec![
            format!("~/workspace/{key}"),
            format!("~/workspace/{key}/src"),
            format!("~/workspace/{key}/tests"),
        ],
        initial_terminals: vec![TerminalSeed {
            name: key.to_string(),
            cwd: format!("~/workspace/{key}"),
            linked_session: true,
        }],
    }
}
