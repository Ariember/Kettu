//! Harness-specific configuration rows inside Settings > Agents > <Agent> > Configuration:
//! Claude Code prompt cache duration (`agents.claudeSettings`) and Codebuddy Code deployment site
//! (`agents.codebuddySettings`).
use super::*;
use crate::settings_live::{LiveClaudeSettingsLoad, LiveCodebuddySettingsLoad};

pub(super) fn claude_settings_row(
    this: &Workbench,
    agent_id: &str,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = this.theme;
    let controls = &this.live_settings.agents_extra.controls;
    let load = controls.claude_settings.get(agent_id)?;
    if matches!(load, LiveClaudeSettingsLoad::Unsupported) {
        return None;
    }
    let saving = controls
        .claude_saving
        .as_ref()
        .is_some_and(|(_, id)| id == agent_id);
    let err = controls.claude_error.get(agent_id).cloned().or_else(|| {
        if let LiveClaudeSettingsLoad::Failed(msg) = load {
            Some(msg.clone())
        } else {
            None
        }
    });
    let current: &'static str = match load {
        LiveClaudeSettingsLoad::Ready(cfg) => match cfg.prompt_cache_ttl.as_deref() {
            Some("5m") => "5m",
            Some("1h") => "1h",
            _ => "auto",
        },
        _ => "auto",
    };
    let current_label = match current {
        "5m" => t.setting("agents.claudeSettings.cache.5m"),
        "1h" => t.setting("agents.claudeSettings.cache.1h"),
        _ => t.setting("agents.claudeSettings.auto"),
    };
    let open_menu = this.settings.open_menu;
    let trigger_el: AnyElement = match load {
        LiveClaudeSettingsLoad::Loading => div()
            .text_size(px(t.ui - 0.5))
            .text_color(t.c("shell-faint"))
            .child(t.tr("Loading…", "读取中…"))
            .into_any_element(),
        _ => select_trigger(
            t,
            "menu-claude-prompt-cache",
            open_menu,
            None,
            current_label,
            cx,
        )
        .when(
            saving || !matches!(load, LiveClaudeSettingsLoad::Ready(_)),
            |el| el.opacity(0.5),
        )
        .into_any_element(),
    };
    let id_for_menu = agent_id.to_owned();
    let opts: [(&str, &str, Option<&str>); 3] = [
        ("auto", t.setting("agents.claudeSettings.auto"), None),
        ("5m", t.setting("agents.claudeSettings.cache.5m"), None),
        ("1h", t.setting("agents.claudeSettings.cache.1h"), None),
    ];
    let mut wrap = col().child(setting_row(
        t,
        "agent-detail-claude-cache",
        flashed,
        false,
        t.setting("agents.claudeSettings.cache.name"),
        Some(t.setting("agents.claudeSettings.cache.description")),
        trigger_el,
    ));
    if open_menu == Some("menu-claude-prompt-cache")
        && matches!(load, LiveClaudeSettingsLoad::Ready(_))
        && !saving
    {
        wrap = wrap.child(inline_select_menu(
            t,
            "menu-claude-prompt-cache-opt",
            current,
            &opts,
            cx,
            move |this, choice, _, cx| {
                let val = if choice == "auto" { None } else { Some(choice) };
                this.save_live_claude_prompt_cache(&id_for_menu, val, cx);
            },
        ));
    }
    if let Some(note) = err {
        wrap = wrap.child(
            div()
                .px(px(16.))
                .pb(px(10.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(SharedString::from(note)),
        );
    }
    Some(wrap)
}

pub(super) fn codebuddy_settings_row(
    this: &Workbench,
    agent_id: &str,
    flashed: super::super::controls::RowState<'_>,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let t = this.theme;
    let controls = &this.live_settings.agents_extra.controls;
    let load = controls.codebuddy_settings.get(agent_id)?;
    if matches!(load, LiveCodebuddySettingsLoad::Unsupported) {
        return None;
    }
    let saving = controls
        .codebuddy_saving
        .as_ref()
        .is_some_and(|(_, id)| id == agent_id);
    let err = controls.codebuddy_error.get(agent_id).cloned().or_else(|| {
        if let LiveCodebuddySettingsLoad::Failed(msg) = load {
            Some(msg.clone())
        } else {
            None
        }
    });
    let (site, other_site, overrides, key_only): (&'static str, Option<&str>, &[String], bool) =
        match load {
            LiveCodebuddySettingsLoad::Ready(cfg) => {
                let canonical = match cfg.site.as_str() {
                    "international" => "international",
                    "china" => "china",
                    "other" => "other",
                    _ => "automatic",
                };
                (
                    canonical,
                    cfg.other_site.as_deref(),
                    cfg.shell_overrides.as_slice(),
                    cfg.key_only,
                )
            }
            _ => ("automatic", None, &[][..], false),
        };
    let current_label: String = match site {
        "international" => t.setting("agents.codebuddy.site.international").to_owned(),
        "china" => t.setting("agents.codebuddy.site.china").to_owned(),
        "other" => t
            .setting("agents.codebuddy.site.other")
            .replace("{{value}}", other_site.unwrap_or_default()),
        _ => t.setting("agents.codebuddy.site.automatic").to_owned(),
    };
    let desc = t.setting(if key_only {
        "agents.codebuddy.site.descriptionKey"
    } else {
        "agents.codebuddy.site.description"
    });
    let open_menu = this.settings.open_menu;
    let trigger_el: AnyElement = match load {
        LiveCodebuddySettingsLoad::Loading => div()
            .text_size(px(t.ui - 0.5))
            .text_color(t.c("shell-faint"))
            .child(t.tr("Loading…", "读取中…"))
            .into_any_element(),
        _ => select_trigger(
            t,
            "menu-codebuddy-site",
            open_menu,
            None,
            &current_label,
            cx,
        )
        .when(
            saving || !matches!(load, LiveCodebuddySettingsLoad::Ready(_)),
            |el| el.opacity(0.5),
        )
        .into_any_element(),
    };
    let mut wrap = col().child(setting_row(
        t,
        "agent-detail-codebuddy-site",
        flashed,
        false,
        t.setting("agents.codebuddy.site.name"),
        Some(desc),
        trigger_el,
    ));
    if open_menu == Some("menu-codebuddy-site")
        && matches!(load, LiveCodebuddySettingsLoad::Ready(_))
        && !saving
    {
        let mut choices: Vec<(&'static str, &str, Option<&str>)> = Vec::new();
        if !key_only || site == "automatic" {
            choices.push((
                "automatic",
                t.setting("agents.codebuddy.site.automatic"),
                None,
            ));
        }
        choices.push((
            "international",
            t.setting("agents.codebuddy.site.international"),
            None,
        ));
        choices.push(("china", t.setting("agents.codebuddy.site.china"), None));
        let id_for_menu = agent_id.to_owned();
        wrap = wrap.child(inline_select_menu(
            t,
            "menu-codebuddy-site-opt",
            site,
            &choices,
            cx,
            move |this, choice, _, cx| {
                if choice != "other" {
                    this.save_live_codebuddy_site(&id_for_menu, choice, cx);
                }
            },
        ));
    }
    for var in overrides {
        let note = if t.zh {
            format!("环境变量 {var} 正在覆盖此处站点设置。")
        } else {
            format!("Environment variable {var} currently overrides this site setting.")
        };
        wrap = wrap.child(
            div()
                .px(px(16.))
                .pb(px(8.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-muted"))
                .child(SharedString::from(note)),
        );
    }
    if let Some(note) = err {
        wrap = wrap.child(
            div()
                .px(px(16.))
                .pb(px(10.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("danger"))
                .child(SharedString::from(note)),
        );
    }
    Some(wrap)
}
