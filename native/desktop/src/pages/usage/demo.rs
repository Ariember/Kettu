//! An isolated example for --demo. Nothing here is installed into host state.
use crate::{
    sidebar::plan_ring::demo_plan_cards,
    ui::Theme,
    usage_live::{
        DayUsage, HourUsage, LiveRange, LiveScope, ModelUsage, ProjectUsage, TokenParts,
        UsageQuery, UsageSnapshot, UsageStatus, UsageSummary, format_local_date,
        format_tokens_unit, local_add_days_ms,
    },
};

const TODAY: [usize; 24] = [
    1, 6, 0, 0, 0, 0, 0, 0, 0, 0, 38, 64, 82, 35, 102, 36, 0, 0, 0, 0, 0, 0, 0, 0,
];
const TODAY_VOLUME: usize = 10;
const MODELS: [(&str, &str, &str, usize); 4] = [
    ("codex", "gpt-5.4", "Kettu", 84),
    ("codex", "gpt-5.4-mini", "Workbench", 6),
    ("claude-code", "claude-sonnet-4-6", "Docs", 7),
    ("claude-code", "claude-opus-4-6", "Kettu", 3),
];

impl crate::Workbench {
    pub(crate) fn demo_today_label(&self) -> String {
        let n =
            TODAY_VOLUME * TODAY.iter().sum::<usize>() * MODELS.iter().map(|m| m.3).sum::<usize>();
        format_tokens_unit(
            sample(n as u64).total_tokens(),
            self.theme.zh,
            self.settings.usage_token_unit,
        )
    }
}

pub(super) struct Preview {
    pub query: UsageQuery,
    pub zh: bool,
    pub snapshot: UsageSnapshot,
}

fn sample(n: u64) -> TokenParts {
    TokenParts {
        input: (n * 12) as f64,
        output: (n * 9) as f64,
        cache_read: (n * 979) as f64,
        requests: n.div_ceil(128),
        turns: n.div_ceil(900),
        cost: Some(n as f64 * 0.00053),
        cache_saved: n as f64 * 0.0069,
        ..Default::default()
    }
}

impl Preview {
    pub(super) fn new(query: UsageQuery, today: i64, t: Theme) -> Self {
        const HOUR: i64 = 3_600_000;
        let starts: Vec<_> = (-370..=1).map(|d| local_add_days_ms(today, d)).collect();
        let range_to = local_add_days_ms(query.custom_to.unwrap_or(today), 1);
        let count = match query.range {
            LiveRange::Today | LiveRange::Custom => 1,
            LiveRange::Days7 => 7,
            LiveRange::Days30 => 30,
            LiveRange::Days90 => 90,
            LiveRange::Year => 365,
            LiveRange::All => 60,
        };
        let range_from = query
            .custom_from
            .unwrap_or_else(|| local_add_days_ms(range_to, -count));
        let hourly = local_add_days_ms(range_from, 1) == range_to;
        let clock_from = if hourly {
            local_add_days_ms(range_to, -30)
        } else {
            range_from
        };
        let mut summary = UsageSummary {
            agents: vec!["claude-code".into(), "codex".into()],
            first: Some(starts[311]),
            prices_as_of: format_local_date(starts[369]),
            ..Default::default()
        };
        let mut hours = UsageSummary::default();
        let mut recent = Vec::new();
        let mut yesterday = UsageSummary::default();
        for (id, model, project, weight) in MODELS {
            let include = query.model.as_deref().is_none_or(|m| m == model)
                && query.project.as_deref().is_none_or(|p| p == project);
            let mut total = TokenParts::default();
            let mut clock = vec![TokenParts::default(); 24];
            for (day, &start) in starts.iter().enumerate().take(371).skip(311) {
                if day < 326 && day % 3 == 0 {
                    continue;
                }
                let volume = if day == 370 {
                    TODAY_VOLUME
                } else if day % 8 == 0 {
                    150
                } else {
                    4 + day % 23
                };
                let mut daily = TokenParts::default();
                let mut all = TokenParts::default();
                for (hour, slot) in clock.iter_mut().enumerate() {
                    let factor = if day == 370 {
                        TODAY[hour]
                    } else {
                        [
                            7, 11, 9, 5, 3, 2, 1, 3, 9, 14, 21, 34, 39, 35, 26, 28, 27, 23, 17, 14,
                            12, 11, 10, 8,
                        ][hour]
                    };
                    if factor == 0 {
                        continue;
                    }
                    let n = (volume * factor * weight) as u64;
                    all.add_assign(&sample(n));
                    if !include {
                        continue;
                    }
                    let parts = sample(if query.scope == LiveScope::Kettu {
                        n / 2
                    } else {
                        n
                    });
                    daily.add_assign(&parts);
                    if (clock_from..range_to).contains(&start) {
                        slot.add_assign(&parts);
                    }
                    if hourly && start == range_from {
                        hours.days.push(DayUsage {
                            day: hour,
                            agent_id: id.into(),
                            parts: parts.clone(),
                        });
                    }
                    if day == 369 && hour < 16 {
                        yesterday.days.push(DayUsage {
                            day: 0,
                            agent_id: id.into(),
                            parts,
                        });
                    }
                }
                if day >= 341 {
                    recent.push(DayUsage {
                        day: day - 341,
                        agent_id: id.into(),
                        parts: all,
                    });
                }
                if include {
                    if (range_from..range_to).contains(&start) {
                        total.add_assign(&daily);
                    }
                    summary.days.push(DayUsage {
                        day,
                        agent_id: id.into(),
                        parts: daily,
                    });
                }
            }
            if total.total_tokens() > 0.0 {
                summary.models.push(ModelUsage {
                    agent_id: id.into(),
                    model: model.into(),
                    parts: total.clone(),
                });
                summary.projects.push(ProjectUsage {
                    agent_id: id.into(),
                    project: Some(project.into()),
                    name: Some(project.into()),
                    scratch: false,
                    parts: total,
                });
            }
            if include {
                summary
                    .clock
                    .extend(
                        clock
                            .into_iter()
                            .enumerate()
                            .map(|(hour, parts)| HourUsage {
                                hour,
                                agent_id: id.into(),
                                parts,
                            }),
                    );
            }
        }
        let same_time = query.range == LiveRange::Today;
        let snapshot = UsageSnapshot {
            generated_at: today + 15 * HOUR + HOUR / 2,
            today,
            range_from,
            range_to,
            clock_from,
            clock_to: range_to,
            compare_kind: if same_time {
                "sameTime"
            } else if query.range == LiveRange::All
                || query.range == LiveRange::Custom
                || count > 90
            {
                "since"
            } else {
                "before"
            }
            .into(),
            compare_from: local_add_days_ms(range_from, -count),
            compare_to: range_from,
            starts,
            hour_starts: hourly.then(|| (0..=24).map(|h| range_from + h * HOUR).collect()),
            summary,
            recent_days: Some(recent),
            hours_summary: hourly.then_some(hours),
            same_time_summary: same_time.then_some(yesterday),
            status: UsageStatus {
                from_computer: true,
                ..Default::default()
            },
            limits: demo_plan_cards(t),
            external_quotas: Default::default(),
            quota_prefs: None,
            unreported_agents: Vec::new(),
            agent_names: Default::default(),
        };
        Self {
            query,
            zh: t.zh,
            snapshot,
        }
    }
}
