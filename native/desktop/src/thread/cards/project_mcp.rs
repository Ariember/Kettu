//! Project config and project MCP approval card aligned with upstream ProjectMcpEntry.
use std::borrow::Cow;

use gpui::{Context, Div, StyledText};

use super::{
    CardContext,
    access::{self, PendingCard, PreviewItem, SettledCard, SettledKind},
};
use crate::{
    Workbench,
    review_live::{
        ProjectMcpAnswer, ProjectMcpConfig, ProjectMcpItem, ProjectMcpItemKind, ProjectMcpMode,
        Review, ReviewDecision, ReviewStatus, ReviewUnsupported, State, error_text,
    },
    ui::Theme,
};

pub(super) struct SessionMeta<'a> {
    pub agent_mark: &'static str,
    pub agent_name: &'a str,
    pub folder: &'a str,
}

fn folder_basename(path: &str) -> &str {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed).trim()
}

fn item_kind_label(kind: ProjectMcpItemKind, t: Theme) -> &'static str {
    match kind {
        ProjectMcpItemKind::Server => t.tr("MCP server", "MCP 服务器"),
        ProjectMcpItemKind::Hook => "Hook",
        ProjectMcpItemKind::Plugin => t.tr("Plugin", "插件"),
        ProjectMcpItemKind::Command => t.tr("Command", "命令"),
        ProjectMcpItemKind::Env => t.tr("Environment variable", "环境变量"),
        ProjectMcpItemKind::Provider => t.tr("Address", "地址"),
        ProjectMcpItemKind::Setting => t.tr("Setting", "设置"),
    }
}

fn parse_item_kind(raw: &str) -> ProjectMcpItemKind {
    match raw {
        "server" => ProjectMcpItemKind::Server,
        "hook" => ProjectMcpItemKind::Hook,
        "plugin" => ProjectMcpItemKind::Plugin,
        "command" => ProjectMcpItemKind::Command,
        "env" => ProjectMcpItemKind::Env,
        "provider" => ProjectMcpItemKind::Provider,
        _ => ProjectMcpItemKind::Setting,
    }
}

fn fallback_config(review: &Review) -> ProjectMcpConfig {
    let mode = if review.status == ReviewStatus::Info && review.actions.is_empty() {
        ProjectMcpMode::Notice
    } else if review.op.as_deref() == Some("project_mcp") {
        ProjectMcpMode::Mcp
    } else {
        ProjectMcpMode::Settings
    };

    let decision = if mode == ProjectMcpMode::Notice {
        None
    } else {
        match review
            .summary
            .as_deref()
            .and_then(|s| s.strip_prefix("Decision: "))
        {
            Some("use") => Some(ProjectMcpAnswer::Use),
            Some("all") => Some(ProjectMcpAnswer::All),
            Some("skip") => Some(ProjectMcpAnswer::Skip),
            Some("timeout") => Some(ProjectMcpAnswer::Timeout),
            _ => match review.status {
                ReviewStatus::Pending => None,
                ReviewStatus::Applied => Some(ProjectMcpAnswer::Use),
                ReviewStatus::Declined => Some(ProjectMcpAnswer::Skip),
                ReviewStatus::Expired => Some(ProjectMcpAnswer::Timeout),
                _ => None,
            },
        }
    };

    let mut files = Vec::new();
    let mut items = Vec::new();
    let mut self_run = Vec::new();
    for row in &review.rows {
        if row.label == "Config files" {
            files.extend(
                row.value
                    .split(", ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        } else if row.label == "Harness-managed" {
            self_run.extend(
                row.value
                    .split(", ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        } else if let Some(name) = row.label.strip_prefix("MCP · ") {
            let target = (row.value != name && !row.value.is_empty()).then(|| row.value.clone());
            items.push(ProjectMcpItem {
                kind: ProjectMcpItemKind::Server,
                name: name.to_owned(),
                target,
            });
        } else {
            items.push(ProjectMcpItem {
                kind: parse_item_kind(&row.label),
                name: row.value.clone(),
                target: None,
            });
        }
    }

    ProjectMcpConfig {
        mode,
        decision,
        files,
        items,
        self_run,
        device_name: None,
    }
}

fn mode_action(mode: ProjectMcpMode, t: Theme) -> &'static str {
    match mode {
        ProjectMcpMode::Mcp => t.tr("start MCP servers", "启动 MCP 服务器"),
        ProjectMcpMode::Instructions => {
            t.tr("load this folder’s instructions", "加载这个文件夹的指令")
        }
        ProjectMcpMode::FolderTrust => "",
        ProjectMcpMode::Settings | ProjectMcpMode::Notice | ProjectMcpMode::Unknown => {
            t.tr("use this project’s own settings", "用这个项目自己的设置")
        }
    }
}

fn answer_headline(mode: ProjectMcpMode, answer: ProjectMcpAnswer, t: Theme) -> &'static str {
    match mode {
        ProjectMcpMode::FolderTrust => match answer {
            ProjectMcpAnswer::Use | ProjectMcpAnswer::All => t.tr("Folder trusted", "已信任文件夹"),
            ProjectMcpAnswer::Timeout => {
                t.tr("Not answered, folder not trusted", "未回答，文件夹未受信任")
            }
            ProjectMcpAnswer::Skip | ProjectMcpAnswer::Unknown => {
                t.tr("Folder not trusted", "未信任文件夹")
            }
        },
        ProjectMcpMode::Instructions => match answer {
            ProjectMcpAnswer::Use | ProjectMcpAnswer::All => t.tr("Folder trusted", "已信任文件夹"),
            ProjectMcpAnswer::Timeout => t.tr(
                "Not answered, project instructions not loaded. The session asks again when it next starts",
                "未回答，项目指令没有加载；会话下次启动时会再问",
            ),
            ProjectMcpAnswer::Skip | ProjectMcpAnswer::Unknown => t.tr(
                "Not trusted, project instructions not loaded",
                "未信任，项目指令没有加载",
            ),
        },
        _ => match answer {
            ProjectMcpAnswer::Use => t.tr("Used", "已使用"),
            ProjectMcpAnswer::All => t.tr("All of this project’s used", "已使用这个项目的全部"),
            ProjectMcpAnswer::Timeout => t.tr("Not answered", "未回答"),
            ProjectMcpAnswer::Skip | ProjectMcpAnswer::Unknown => t.tr("Not used", "未使用"),
        },
    }
}

fn settled_kind(answer: ProjectMcpAnswer) -> SettledKind {
    match answer {
        ProjectMcpAnswer::Use | ProjectMcpAnswer::All => SettledKind::Allowed,
        ProjectMcpAnswer::Timeout => SettledKind::Expired,
        ProjectMcpAnswer::Skip | ProjectMcpAnswer::Unknown => SettledKind::Denied,
    }
}

fn build_notice_text(agent: &str, names: &str, files: &str, t: Theme) -> StyledText {
    if t.zh {
        let text = format!(
            "{agent} 会在第一条消息时运行这个项目的 {names}，没有开关能拦住。来自 {files}。"
        );
        access::styled_with_bold(text, &[(0, agent.len())], t)
    } else {
        let text = format!(
            "{agent} runs this project’s {names} with its first message; nothing holds them back. From {files}."
        );
        access::styled_with_bold(text, &[(0, agent.len())], t)
    }
}

fn build_title(mode: ProjectMcpMode, agent: &str, action: &str, t: Theme) -> StyledText {
    if mode == ProjectMcpMode::FolderTrust {
        if t.zh {
            let prefix = "让 ";
            let text = format!("{prefix}{agent} 信任这个文件夹？");
            let start = prefix.len();
            access::styled_with_bold(text, &[(start, start + agent.len())], t)
        } else {
            let prefix = "Trust this folder for ";
            let text = format!("{prefix}{agent}?");
            let start = prefix.len();
            access::styled_with_bold(text, &[(start, start + agent.len())], t)
        }
    } else if t.zh {
        let connector = " 想要";
        let text = format!("{agent}{connector}{action}");
        let action_start = agent.len() + connector.len();
        access::styled_with_bold(
            text,
            &[
                (0, agent.len()),
                (action_start, action_start + action.len()),
            ],
            t,
        )
    } else {
        let connector = " wants to ";
        let text = format!("{agent}{connector}{action}");
        let action_start = agent.len() + connector.len();
        access::styled_with_bold(
            text,
            &[
                (0, agent.len()),
                (action_start, action_start + action.len()),
            ],
            t,
        )
    }
}

fn build_reason(cfg: &ProjectMcpConfig, agent: &str, named: &str, t: Theme) -> String {
    match cfg.mode {
        ProjectMcpMode::FolderTrust => {
            if t.zh {
                format!(
                    "信任后，{agent} 在这里按你自己的权限设置执行，并加载这个文件夹的设置、Hook 和服务器。在那之前，它每条命令都会询问，也不加载这些内容。这个文件夹的 {agent} 配置变化时会再次询问。"
                )
            } else {
                format!(
                    "Once trusted, {agent} follows your own permission settings here and loads this folder’s settings, hooks and servers. Until then it asks before every command and loads none of them. You are asked again when this folder’s {agent} config changes."
                )
            }
        }
        ProjectMcpMode::Instructions => {
            let files = if !named.is_empty() {
                Cow::Borrowed(named)
            } else {
                Cow::Owned(cfg.files.join(", "))
            };
            if t.zh {
                format!(
                    "{files} 没有加载。信任这个文件夹后，这里的新会话会自动加载它的指令；在那之前这个会话照常工作，不用这些指令。"
                )
            } else {
                format!(
                    "{files} is not loaded. Trust this folder and new sessions here load its instructions by themselves; until then this session works without them."
                )
            }
        }
        ProjectMcpMode::Mcp => t
            .tr(
                "Declared in the project’s .mcp.json. Once used, they run on this computer as you.",
                "来自项目的 .mcp.json；使用后它们在这台电脑上以你的权限运行。",
            )
            .to_owned(),
        ProjectMcpMode::Settings | ProjectMcpMode::Notice | ProjectMcpMode::Unknown => {
            let files = cfg.files.join(", ");
            let mut reason = if t.zh {
                format!(
                    "来自项目的 {files}；使用后它们在这台电脑上以你的权限运行，在那之前这个会话照常工作，不用它们。"
                )
            } else {
                format!(
                    "From the project’s {files}. Once used, they run on this computer as you; until then this session works without them."
                )
            };
            if !cfg.self_run.is_empty() {
                let names = cfg.self_run.join(", ");
                reason.push(' ');
                if t.zh {
                    reason.push_str(&format!(
                        "使用后 {names} 由 {agent} 自己运行，Kettu 看不到它的调用和工具变化。"
                    ));
                } else if cfg.self_run.len() == 1 {
                    reason.push_str(&format!(
                        "{agent} runs {names} itself once used, so Kettu shows no calls or tool changes for it."
                    ));
                } else {
                    reason.push_str(&format!(
                        "{agent} runs {names} itself once used, so Kettu shows no calls or tool changes for them."
                    ));
                }
            }
            reason
        }
    }
}

fn preview_items(cfg: &ProjectMcpConfig, t: Theme) -> Vec<PreviewItem> {
    if cfg.mode == ProjectMcpMode::Instructions {
        return Vec::new();
    }
    let whole = cfg.mode != ProjectMcpMode::Mcp;
    cfg.items
        .iter()
        .map(|item| match item.kind {
            ProjectMcpItemKind::Server => PreviewItem {
                label: match item.target.as_deref().filter(|s| !s.is_empty()) {
                    Some(target) => format!("{} · {target}", item.name),
                    None => item.name.clone(),
                },
                meta: whole.then(|| item_kind_label(ProjectMcpItemKind::Server, t).to_owned()),
            },
            kind => PreviewItem {
                label: item.name.clone(),
                meta: Some(item_kind_label(kind, t).to_owned()),
            },
        })
        .collect()
}

pub(super) fn render(
    review: &Review,
    state: &State,
    live: (Option<&str>, bool),
    session: SessionMeta<'_>,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = card.t;
    let cfg: Cow<'_, ProjectMcpConfig> = match review.project_mcp.as_ref() {
        Some(cfg) => Cow::Borrowed(cfg),
        None => Cow::Owned(fallback_config(review)),
    };

    let named = cfg
        .items
        .iter()
        .map(|item| item.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");

    if cfg.mode == ProjectMcpMode::Notice {
        let files = cfg.files.join(", ");
        return access::render_separator_marker(
            build_notice_text(session.agent_name, &named, &files, t),
            t,
        );
    }

    let action = mode_action(cfg.mode, t);
    let target = if cfg.mode == ProjectMcpMode::FolderTrust {
        folder_basename(session.folder).to_owned()
    } else if !named.is_empty() {
        named.clone()
    } else {
        cfg.files.join(", ")
    };

    if let Some(answer) = cfg.decision {
        let note = match cfg.device_name.as_deref().filter(|s| !s.is_empty()) {
            Some(device) if !target.is_empty() => format!("{target} · {device}"),
            Some(device) => device.to_owned(),
            None => target,
        };
        return access::render_settled(
            SettledCard {
                kind: settled_kind(answer),
                headline: answer_headline(cfg.mode, answer, t).to_owned(),
                action: action.to_owned(),
                note,
            },
            card.msg_ix,
            card.focused,
            t,
        );
    }

    let (anchor, live_ready) = live;
    let in_flight = anchor.is_some_and(|a| state.is_in_flight(card.session_ix, a, &review.digest));
    let awaiting = anchor.and_then(|a| state.awaiting_for(card.session_ix, a, &review.digest));
    let card_error = anchor
        .and_then(|a| state.error_for(card.session_ix, a, &review.digest))
        .map(|err| error_text(&err.code, t));

    let glyph = match cfg.mode {
        ProjectMcpMode::FolderTrust => "Folder01Icon",
        ProjectMcpMode::Instructions => "File02Icon",
        _ => "PlugSocketIcon",
    };

    let (allow_label, deny_label, always_label) = match cfg.mode {
        ProjectMcpMode::FolderTrust | ProjectMcpMode::Instructions => (
            t.tr("Trust folder", "信任文件夹"),
            t.tr("Don’t trust", "不信任"),
            None,
        ),
        _ => (
            t.tr("Use", "使用"),
            t.tr("Don’t use", "不使用"),
            Some(t.tr("Use all", "全部使用")),
        ),
    };

    let preview = preview_items(&cfg, t);
    let preview_title = match cfg.mode {
        ProjectMcpMode::FolderTrust => {
            t.tr("What this folder loads or runs", "这个文件夹会加载或运行的")
        }
        ProjectMcpMode::Mcp => t.tr("Servers", "服务器"),
        _ => t.tr(
            "What this project runs or changes",
            "这个项目会运行或改动的",
        ),
    }
    .to_owned();

    let incomplete_scope = review.unsupported == Some(ReviewUnsupported::IncompleteScope);
    let can_allow = review.actions.iter().any(|a| a.id == ReviewDecision::Use);
    let can_always = review.actions.iter().any(|a| a.id == ReviewDecision::All);
    let can_deny = review.actions.iter().any(|a| a.id == ReviewDecision::Skip);
    let aria_label = if cfg.mode == ProjectMcpMode::FolderTrust {
        if t.zh {
            format!("让 {} 信任这个文件夹？", session.agent_name)
        } else {
            format!("Trust this folder for {}?", session.agent_name)
        }
    } else if t.zh {
        format!("{} 想要{}", session.agent_name, action)
    } else {
        format!("{} wants to {}", session.agent_name, action)
    };

    access::render_pending(
        PendingCard {
            agent_mark: session.agent_mark,
            aria_label,
            title: build_title(cfg.mode, session.agent_name, action, t),
            glyph,
            target,
            reason: build_reason(&cfg, session.agent_name, &named, t),
            preview_title,
            preview,
            deny_label,
            allow_label,
            always_label,
            incomplete_scope,
            error: card_error,
            disabled: !live_ready || in_flight || awaiting.is_some(),
            digest: review.digest.clone(),
            anchor: anchor.map(str::to_owned),
            can_allow,
            can_always,
            can_deny,
        },
        card,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.0,
            prose: 14.0,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn folder_basename_handles_windows_and_posix_paths() {
        assert_eq!(folder_basename(r"E:\code\Kettu\"), "Kettu");
        assert_eq!(folder_basename("/Users/dev/my-app/"), "my-app");
        assert_eq!(folder_basename("Kettu"), "Kettu");
        assert_eq!(folder_basename(""), "");
    }

    #[test]
    fn fallback_reconstructs_legacy_settled_project_config_review() {
        let review: Review = serde_json::from_value(serde_json::json!({
            "kind": "project_mcp",
            "status": "applied",
            "digest": "a".repeat(64),
            "op": "project_config",
            "summary": "Decision: all",
            "rows": [
                { "label": "Config files", "value": "AGENTS.md", "mono": true },
                { "label": "setting", "value": "AGENTS.md", "mono": true }
            ],
            "actions": []
        }))
        .unwrap();
        let cfg = fallback_config(&review);
        assert_eq!(cfg.mode, ProjectMcpMode::Settings);
        assert_eq!(cfg.decision, Some(ProjectMcpAnswer::All));
        assert_eq!(cfg.files, vec!["AGENTS.md"]);
        assert_eq!(cfg.items.len(), 1);
        assert_eq!(cfg.items[0].kind, ProjectMcpItemKind::Setting);
        assert_eq!(cfg.items[0].name, "AGENTS.md");
    }

    #[test]
    fn localized_headlines_and_reasons_match_upstream_copy() {
        let zh = theme(true);
        let en = theme(false);
        assert_eq!(
            answer_headline(ProjectMcpMode::Settings, ProjectMcpAnswer::All, zh),
            "已使用这个项目的全部"
        );
        assert_eq!(
            answer_headline(ProjectMcpMode::Settings, ProjectMcpAnswer::All, en),
            "All of this project’s used"
        );
        assert_eq!(
            mode_action(ProjectMcpMode::Settings, zh),
            "用这个项目自己的设置"
        );
        assert_eq!(
            answer_headline(ProjectMcpMode::Instructions, ProjectMcpAnswer::Skip, zh),
            "未信任，项目指令没有加载"
        );
        assert_eq!(
            answer_headline(ProjectMcpMode::FolderTrust, ProjectMcpAnswer::Use, en),
            "Folder trusted"
        );

        let cfg = ProjectMcpConfig {
            mode: ProjectMcpMode::Settings,
            decision: None,
            files: vec![".mcp.json".into(), "AGENTS.md".into()],
            items: vec![
                ProjectMcpItem {
                    kind: ProjectMcpItemKind::Server,
                    name: "local".into(),
                    target: Some("npx mcp".into()),
                },
                ProjectMcpItem {
                    kind: ProjectMcpItemKind::Setting,
                    name: "AGENTS.md".into(),
                    target: None,
                },
            ],
            self_run: vec!["local".into()],
            device_name: None,
        };
        let reason_zh = build_reason(&cfg, "Codex", "local, AGENTS.md", zh);
        assert!(reason_zh.contains("来自项目的 .mcp.json, AGENTS.md"));
        assert!(reason_zh.contains("由 Codex 自己运行"));
        let reason_en = build_reason(&cfg, "Codex", "local, AGENTS.md", en);
        assert!(reason_en.contains("From the project’s .mcp.json, AGENTS.md"));
        assert!(reason_en.contains("Codex runs local itself once used"));

        let items_zh = preview_items(&cfg, zh);
        assert_eq!(items_zh.len(), 2);
        assert_eq!(items_zh[0].label, "local · npx mcp");
        assert_eq!(items_zh[0].meta.as_deref(), Some("MCP 服务器"));
        assert_eq!(items_zh[1].label, "AGENTS.md");
        assert_eq!(items_zh[1].meta.as_deref(), Some("设置"));
    }
}
