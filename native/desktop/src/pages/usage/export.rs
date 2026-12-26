//! Export the active, uncollapsed report without quota or account metadata.
use std::{fmt::Write as _, io};

use gpui::Context;
use serde::Serialize;

use crate::{
    Workbench,
    usage_live::{TokenParts, UsageQuery, UsageSnapshot, format_local_date},
};

#[derive(Serialize)]
struct Row {
    section: &'static str,
    name: String,
    agent: String,
    tokens: f64,
    #[serde(flatten)]
    parts: TokenParts,
}

fn report_rows(snapshot: &UsageSnapshot, agent: Option<&str>) -> Vec<Row> {
    let summary = &snapshot.summary;
    let mut rows = Vec::new();
    let mut push = |section, name: &str, id: &str, parts: &TokenParts| {
        if agent.is_none_or(|filter| filter == id) {
            rows.push(Row {
                section,
                name: name.to_owned(),
                agent: id.to_owned(),
                tokens: parts.total_tokens(),
                parts: parts.clone(),
            });
        }
    };
    for day in &summary.days {
        if let Some(&start) = snapshot.starts.get(day.day)
            && (snapshot.range_from..snapshot.range_to).contains(&start)
        {
            push("day", &format_local_date(start), &day.agent_id, &day.parts);
        }
    }
    for model in &summary.models {
        push("model", &model.model, &model.agent_id, &model.parts);
    }
    for project in &summary.projects {
        push(
            "project",
            project.name.as_deref().unwrap_or_default(),
            &project.agent_id,
            &project.parts,
        );
    }
    rows
}

fn cell(value: &str) -> String {
    let prefix = if value.trim_start().starts_with(['=', '+', '-', '@'])
        || value.starts_with(['\t', '\r', '\n'])
    {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

fn csv(rows: &[Row]) -> String {
    let mut out = String::from(
        "\u{feff}section,name,agent,tokens,input,output,reasoning,cache_read,cache_write,requests,turns,cost_usd,cache_saved_usd,unpriced_tokens\r\n",
    );
    for row in rows {
        let p = &row.parts;
        write!(
            out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
            row.section,
            cell(&row.name),
            cell(&row.agent),
            row.tokens,
            p.input,
            p.output,
            p.reasoning,
            p.cache_read,
            p.cache_write,
            p.requests,
            p.turns,
            p.cost.map(|v| format!("{v:.6}")).unwrap_or_default(),
            p.cache_saved,
            p.unpriced_tokens,
        )
        .expect("writing to String");
    }
    out
}

impl Workbench {
    pub(super) fn export_usage(&mut self, json: bool, cx: &mut Context<Self>) {
        let t = self.theme;
        if !self.live_usage.can_export() {
            self.notice(
                t.tr(
                    "Wait for the report to finish loading.",
                    "请等待用量数据加载完成。",
                ),
                cx,
            );
            return;
        }
        let Some(snapshot) = self.live_usage.snapshot.as_ref() else {
            return;
        };
        let Some(home) = std::env::home_dir() else {
            self.notice(
                t.tr(
                    "No home folder is available for export.",
                    "无法获取导出的起始目录。",
                ),
                cx,
            );
            return;
        };
        let from = format_local_date(snapshot.range_from);
        let to = format_local_date(snapshot.range_to - 1);
        let ext = if json { "json" } else { "csv" };
        let name = format!("kettu-usage-{from}-{to}.{ext}");
        let UsageQuery { scope, model, .. } = self.live_usage.current_query();
        let agent = self.live_usage.agent_filter.clone();
        let prices = snapshot.summary.prices_as_of.clone();
        let rows = report_rows(snapshot, agent.as_deref());
        let dialog = cx.prompt_for_new_path(&home, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = match dialog.await {
                Ok(Ok(Some(path))) => cx
                    .background_executor()
                    .spawn(async move {
                        let text = if json {
                            let report = serde_json::json!({
                                "from": from, "to": to, "scope": scope.as_wire(), "agent": agent,
                                "model": model, "pricesAsOf": prices, "rows": rows,
                            });
                            serde_json::to_string_pretty(&report).map_err(io::Error::other)?
                        } else {
                            csv(&rows)
                        };
                        crate::export::save(&path, &text)
                    })
                    .await,
                Ok(Ok(None)) => return,
                _ => Err(io::Error::other("File dialog unavailable")),
            };
            let _ = this.update(cx, |app, cx| {
                let message = match result {
                    Ok(()) => t.tr("Usage exported.", "用量已导出。"),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        t.tr("Choose a new filename.", "文件已存在，请另存为新文件。")
                    }
                    Err(_) => t.tr("Could not export usage.", "导出用量失败。"),
                };
                app.notice(message, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_live::fixture::sample_snapshot_json;

    #[test]
    fn usage_export_excludes_comparison_dates_and_unselected_agents() {
        let mut snapshot: UsageSnapshot = serde_json::from_value(sample_snapshot_json()).unwrap();
        snapshot.range_from = snapshot.today;
        let rows = report_rows(&snapshot, Some("claude-code"));
        assert!(rows.iter().all(|r| r.agent == "claude-code"));
        assert_eq!(rows.iter().filter(|r| r.section == "day").count(), 1);
        assert!(
            report_rows(&snapshot, Some("codex"))
                .iter()
                .all(|r| r.section != "day")
        );
        assert!(csv(&rows).starts_with("\u{feff}section,name,agent"));
        assert_eq!(cell(" =x,\"a\""), "\"' =x,\"\"a\"\"\"");
        let json = serde_json::to_value(&rows).unwrap();
        assert_eq!(json[0]["cacheRead"], 4000.);
        assert!(json[0].get("limits").is_none());
    }
}
