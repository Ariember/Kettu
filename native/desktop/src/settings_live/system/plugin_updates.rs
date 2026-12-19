//! One local plugin review at a time. A host-issued handle is never reused
//! across plugins, rows or page visits.
use crate::{
    Page, Workbench,
    catalog::widgets::{BtnSize, BtnVariant, button_base, card_surface},
    market_live::{LiveDetailTarget, LiveInstalledPlugin, market_error_label},
    ui::{Theme, row},
};
use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, prelude::*, px};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Update,
    Rollback,
}

impl Mode {
    fn wire(self) -> &'static str {
        match self {
            Self::Update => "update",
            Self::Rollback => "rollback",
        }
    }
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Update => t.tr("Update", "更新"),
            Self::Rollback => t.tr("Roll back", "回滚"),
        }
    }
}

#[derive(Deserialize)]
struct Permission {
    permission: String,
    risk: String,
}

#[derive(Deserialize)]
struct Server {
    name: String,
    host: String,
    change: String,
}

#[derive(Deserialize)]
struct Offer {
    mode: Mode,
    handle: String,
    current: String,
    next: String,
    blocked: bool,
    script: bool,
    permissions: Vec<Permission>,
    servers: Vec<Server>,
}
impl Offer {
    fn parse(value: &Value, mode: Mode) -> Option<Self> {
        let result: Self = serde_json::from_value(value.clone()).ok()?;
        let key = result.handle.strip_prefix("update_")?;
        let valid = |s: &str| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control);
        if key.len() != 32
            || !key.bytes().all(|c| c.is_ascii_hexdigit())
            || result.mode != mode
            || !valid(&result.current)
            || !valid(&result.next)
            || result.permissions.len() > 32
            || result.servers.len() > 16
            || result.permissions.iter().any(|p| {
                !valid(&p.permission) || !matches!(p.risk.as_str(), "normal" | "caution" | "high")
            })
            || result.servers.iter().any(|s| {
                !valid(&s.name)
                    || !valid(&s.host)
                    || s.host.contains(['@', '/', '?', '#'])
                    || !matches!(s.change.as_str(), "added" | "changed")
            })
        {
            return None;
        }
        Some(result)
    }
    fn allows(&self, decline: bool) -> bool {
        if decline {
            self.mode == Mode::Update
        } else {
            !self.blocked
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Check,
    Prepare(Mode),
    Apply(Mode),
    Decline,
    Cancel,
}
struct Pending {
    token: u32,
    row: usize,
    plugin: String,
    command: Command,
    detached: bool,
}
struct Review {
    row: usize,
    plugin: String,
    offer: Offer,
}

#[derive(Default)]
pub(crate) struct State {
    pending: Option<Pending>,
    review: Option<Review>,
}
impl State {
    fn busy(&self) -> bool {
        self.pending.is_some() || self.review.is_some()
    }
    pub(crate) fn blocks(&self, id: &str) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.plugin == id && !p.detached)
            || self.review.as_ref().is_some_and(|r| r.plugin == id)
    }
}

impl Workbench {
    fn viewing_plugin(&self, row: usize, id: &str) -> bool {
        self.active == row
            && self.live.is_some()
            && self.services_ready()
            && !self.is_remote_workspace()
            && self.overlay.is_none()
            && self.page == Page::Marketplace
            && matches!(&self.live_market.active_detail,Some(LiveDetailTarget::InstalledPlugin(plugin)) if plugin==id)
    }

    fn send_plugin_change(
        &mut self,
        row: usize,
        plugin: String,
        command: Command,
        data: Value,
        cx: &mut Context<Self>,
    ) {
        if self.is_remote_workspace()
            || self.live.is_none()
            || !self.services_ready()
            || self.live_settings.system.plugin_updates.pending.is_some()
        {
            return;
        }
        if let Some(token) = self.send_service("settings", row, data, cx) {
            self.live_settings.system.plugin_updates.pending = Some(Pending {
                token,
                row,
                plugin,
                command,
                detached: false,
            });
        } else if command != Command::Cancel {
            self.notice(market_error_label("request_failed", self.theme), cx);
        }
        cx.notify();
    }

    fn inspect_plugin_update(
        &mut self,
        plugin: String,
        mode: Option<Mode>,
        cx: &mut Context<Self>,
    ) {
        if self.page != Page::Marketplace
            || self.overlay.is_some()
            || self.live.is_none()
            || !self.services_ready()
            || self.is_remote_workspace()
            || self.live_settings.system.plugin_updates.busy()
            || self.live_market.is_plugin_toggling(&plugin)
            || self.live_market.has_uninstall_pending()
            || self.live_market.uninstall_confirm.is_some()
        {
            return;
        }
        if !self.viewing_plugin(self.active, &plugin) {
            self.open_live_market_detail(LiveDetailTarget::InstalledPlugin(plugin.clone()), cx);
        }
        let (command, data) = if let Some(mode) = mode {
            (
                Command::Prepare(mode),
                json!({"action":"pluginUpdate","operation":"prepare","pluginId":plugin,"mode":mode.wire()}),
            )
        } else {
            (
                Command::Check,
                json!({"action":"pluginUpdate","operation":"check","pluginId":plugin}),
            )
        };
        self.send_plugin_change(self.active, plugin, command, data, cx);
    }

    pub(crate) fn dismiss_plugin_review(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &mut self.live_settings.system.plugin_updates;
        if let Some(review) = state.review.take() {
            self.send_plugin_change(
                review.row,
                review.plugin,
                Command::Cancel,
                json!({"action":"pluginUpdate","operation":"cancel","handle":review.offer.handle}),
                cx,
            );
            return true;
        }
        if let Some(pending) = state.pending.as_mut()
            && !pending.detached
            && matches!(pending.command, Command::Prepare(_))
        {
            pending.detached = true;
            return true;
        }
        false
    }

    fn finish_plugin_review(&mut self, handle: &str, decline: bool, cx: &mut Context<Self>) {
        let Some(review) = self.live_settings.system.plugin_updates.review.as_ref() else {
            return;
        };
        if review.offer.handle != handle
            || !review.offer.allows(decline)
            || !self.viewing_plugin(review.row, &review.plugin)
            || self.live_market.is_plugin_toggling(&review.plugin)
            || self.live_market.has_uninstall_pending()
            || self.live_market.uninstall_confirm.is_some()
        {
            return;
        }
        let Some(review) = self.live_settings.system.plugin_updates.review.take() else {
            return;
        };
        self.send_plugin_change(review.row,review.plugin,if decline{Command::Decline}else{Command::Apply(review.offer.mode)},
            json!({"action":"pluginUpdate","operation":if decline{"decline"}else{"apply"},"handle":handle,"confirmed":true}),cx);
    }

    pub(super) fn receive_plugin_change(
        &mut self,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(p) = self
            .live_settings
            .system
            .plugin_updates
            .pending
            .take_if(|p| p.token == token)
        else {
            return false;
        };
        let here = !p.detached && self.viewing_plugin(p.row, &p.plugin);
        let t = self.theme;
        let error = result
            .as_ref()
            .err()
            .map(|code| market_error_label(code, t));
        let data = result.as_ref().ok();
        if let Command::Prepare(mode) = p.command {
            if let Some(offer) = data.and_then(|v| Offer::parse(v, mode)) {
                self.live_settings.system.plugin_updates.review = Some(Review {
                    row: p.row,
                    plugin: p.plugin,
                    offer,
                });
                if !here {
                    self.dismiss_plugin_review(cx);
                }
            } else if here {
                self.notice(
                    error.unwrap_or_else(|| market_error_label("request_failed", t)),
                    cx,
                );
            }
        } else if p.command != Command::Cancel {
            self.live_settings.system.extensions.invalidate();
            if self.page == Page::Marketplace && !self.is_remote_workspace() {
                self.request_live_market_overview(cx);
            }
            if here {
                self.request_live_market_detail(LiveDetailTarget::InstalledPlugin(p.plugin), cx);
                let success = data.and_then(|d| match p.command {
                    Command::Check if d["checked"] == true => Some(if d["updated"] == true {
                        t.tr("Plugin updated.", "插件已更新。")
                    } else if d["available"] == true {
                        t.tr("Update available", "有可用更新")
                    } else {
                        t.tr("Up to date", "已是最新版本")
                    }),
                    Command::Apply(Mode::Update) if d["completed"] == "update" => {
                        Some(t.tr("Plugin updated.", "插件已更新。"))
                    }
                    Command::Apply(Mode::Rollback) if d["completed"] == "rollback" => {
                        Some(t.tr("Restored the previous version.", "已恢复到上一版本。"))
                    }
                    Command::Decline if d["completed"] == "decline" => {
                        Some(t.tr("Kept the current version.", "已保留当前版本。"))
                    }
                    _ => None,
                });
                self.notice(
                    error
                        .or(success)
                        .unwrap_or_else(|| market_error_label("request_failed", t)),
                    cx,
                );
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn plugin_update_actions(
        &self,
        plugin: &LiveInstalledPlugin,
        detail: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.is_remote_workspace()
            || plugin.development
            || plugin.native
            || !matches!(plugin.source_kind.as_str(), "github" | "kettu")
        {
            return None;
        }
        let state = &self.live_settings.system.plugin_updates;
        let t = self.theme;
        let pending = state
            .pending
            .as_ref()
            .filter(|p| p.plugin == plugin.id && !p.detached);
        if let Some(p) = pending {
            return Some(
                row()
                    .text_size(px(12.))
                    .text_color(t.c("shell-muted"))
                    .child(if p.command == Command::Check {
                        t.tr("Checking…", "正在检查…")
                    } else {
                        t.tr("Updating…", "更新中…")
                    }),
            );
        }
        if let Some(review) = state
            .review
            .as_ref()
            .filter(|r| r.plugin == plugin.id && r.row == self.active)
        {
            return detail.then(|| self.plugin_review_card(plugin, &review.offer, cx));
        }
        let available = plugin.has_update || plugin.has_held_update;
        if !detail && !available {
            return None;
        }
        let blocked = state.busy()
            || self.live_market.is_plugin_toggling(&plugin.id)
            || self.live_market.has_uninstall_pending()
            || self.live_market.uninstall_confirm.is_some();
        let mut group = row().flex_wrap().gap(px(6.));
        if available {
            group = group.child(self.plugin_action(plugin, Some(Mode::Update), blocked, cx));
        }
        if detail {
            if plugin.has_previous {
                group = group.child(self.plugin_action(plugin, Some(Mode::Rollback), blocked, cx));
            }
            group = group.child(self.plugin_action(plugin, None, blocked, cx));
        }
        Some(group)
    }

    fn plugin_action(
        &self,
        plugin: &LiveInstalledPlugin,
        mode: Option<Mode>,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let id = plugin.id.clone();
        let label = match mode {
            Some(Mode::Update) if plugin.has_held_update => t.tr("Review update", "审阅更新"),
            Some(m) => m.label(t),
            None => t.tr("Check for updates", "检查更新"),
        };
        let key = mode.map_or("check", Mode::wire);
        button_base(
            SharedString::from(format!("market-plugin-{key}-{id}")),
            label,
            None,
            if mode == Some(Mode::Update) {
                BtnVariant::Primary
            } else {
                BtnVariant::Secondary
            },
            BtnSize::Sm,
            t,
        )
        .when(blocked, |el| {
            el.tab_stop(false).opacity(0.5).cursor_default()
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if !blocked {
                this.inspect_plugin_update(id.clone(), mode, cx);
            }
        }))
    }

    fn plugin_review_card(
        &self,
        plugin: &LiveInstalledPlugin,
        offer: &Offer,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let versions = format!("{} → {}", offer.current, offer.next);
        let title = match (offer.mode, t.zh) {
            (Mode::Update, true) => format!("把 {} 更新到 {}", plugin.title, offer.next),
            (Mode::Update, false) => format!("Update {} to {}", plugin.title, offer.next),
            (Mode::Rollback, true) => format!("将 {} 回滚到 {}", plugin.title, offer.next),
            (Mode::Rollback, false) => format!("Roll back {} to {}", plugin.title, offer.next),
        };
        let mut body = card_surface(t)
            .p(px(14.))
            .gap(px(8.))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(t.c("shell-text"))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-ink"))
                    .child(title),
            )
            .child(div().text_color(t.c("shell-muted")).child(versions));
        if offer.script {
            body = body.child(
                div()
                    .text_color(t.c("warning"))
                    .child(t.tr("Now runs a script", "现在会运行脚本")),
            );
        }
        for p in &offer.permissions {
            let risk = match p.risk.as_str() {
                "high" => t.tr("High", "高风险"),
                "caution" => t.tr("Caution", "需谨慎"),
                _ => t.tr("Normal", "常规"),
            };
            body = body.child(
                div()
                    .when(p.risk != "normal", |e| e.text_color(t.c("warning")))
                    .child(format!("{} · {risk}", p.permission)),
            );
        }
        for server in &offer.servers {
            let change = if server.change == "added" {
                t.tr("Adds MCP server", "新增 MCP 服务器")
            } else {
                t.tr("Changes MCP server", "更改 MCP 服务器")
            };
            body = body.child(div().child(format!("{change} {} · {}", server.name, server.host)));
        }
        if offer.blocked {
            body=body.child(div().text_color(t.c("warning")).child(t.tr("This desktop cannot approve the requested access. The installed version will stay in place.","此客户端无法批准所请求的权限，将保留已安装的版本。")));
        }
        let mut actions = row().flex_wrap().gap(px(8.)).mt(px(4.)).child(
            button_base(
                "plugin-update-cancel",
                t.tr("Cancel", "取消"),
                None,
                BtnVariant::Ghost,
                BtnSize::Sm,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.dismiss_plugin_review(cx);
            })),
        );
        if offer.mode == Mode::Update {
            let handle = offer.handle.clone();
            actions = actions.child(
                button_base(
                    "plugin-update-stay",
                    t.tr("Stay on current version", "留在当前版本"),
                    None,
                    BtnVariant::Secondary,
                    BtnSize::Sm,
                    t,
                )
                .on_click(
                    cx.listener(move |this, _, _, cx| this.finish_plugin_review(&handle, true, cx)),
                ),
            );
        }
        if !offer.blocked {
            let handle = offer.handle.clone();
            actions =
                actions.child(
                    button_base(
                        "plugin-update-confirm",
                        offer.mode.label(t),
                        None,
                        BtnVariant::Primary,
                        BtnSize::Sm,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.finish_plugin_review(&handle, false, cx)
                    })),
                );
        }
        body.child(actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugin_review_binding_and_refusal() {
        let mut data = json!({"mode":"update","handle":format!("update_{}","a".repeat(32)),"current":"1","next":"2","blocked":true,"script":true,"permissions":[],"servers":[]});
        let offer = Offer::parse(&data, Mode::Update).unwrap();
        assert!(!offer.allows(false));
        assert!(offer.allows(true));
        assert!(Offer::parse(&data, Mode::Rollback).is_none());
        data["mode"] = json!("rollback");
        data["blocked"] = json!(false);
        let offer = Offer::parse(&data, Mode::Rollback).unwrap();
        assert!(offer.allows(false));
        assert!(!offer.allows(true));
        data["servers"] =
            json!([{"name":"tasks","host":"example.invalid?token=malformed","change":"added"}]);
        assert!(Offer::parse(&data, Mode::Rollback).is_none());
    }
}
