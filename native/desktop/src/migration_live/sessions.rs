//! Session Import 2.0 modal (`import-sessions.tsx`):
//! - Unified CLI discovery (`sessions.discoverImportable`) with search, scope & harness chips
//! - Unregistered isolated CLI config dir registration (`sessions.registerImportConfigDir`)
//! - Split ephemeral preview (`sessions.previewImportable`) with `Import & open`, `Fork copy`,
//!   and Tier C `Continue with another Agent…`
//! - Bounded-concurrency batch import (`sessions.importBatch`) with `Stop remaining` & `overrideCwd`

use std::collections::{BTreeMap, HashMap};

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, SharedString, Window, div, px};

use crate::Workbench;
use crate::catalog::widgets::{kettu_input, text_medium};
use crate::settings::controls::{
    PillTone, card, disabled_secondary_btn_small, ghost_btn_small, primary_btn_small,
    secondary_btn, secondary_btn_small, status_pill,
};
use crate::ui::{SCROLLBAR_WIDTH, Theme, col, dialog_shadow, icon, row, scrollbar, sheet};

use super::view::{modal_backdrop, notice_banner};
use super::{BatchRowStatus, SessionScope, WireDiscoveredSession, migration_error_label};

fn harness_label(id: &str) -> &str {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "zcode" => "ZCode",
        "gemini" => "Gemini CLI",
        "copilot" => "Copilot",
        "cline" => "Cline",
        "cursor" => "Cursor",
        "pi" => "Pi",
        "antigravity" => "Antigravity",
        other => other,
    }
}

fn path_basename(raw: &str) -> &str {
    raw.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw)
}

fn session_title(s: &WireDiscoveredSession, t: Theme) -> String {
    s.title
        .as_deref()
        .or(s.first_prompt.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| t.tr("Untitled session", "未命名会话").to_owned())
}

fn is_pickable(s: &WireDiscoveredSession) -> bool {
    !s.imported && !s.unregistered_config_dir && s.held != Some(true)
}

fn matches_local_query(s: &WireDiscoveredSession, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let needle = q.to_lowercase();
    s.title
        .as_deref()
        .is_some_and(|v| v.to_lowercase().contains(&needle))
        || s.first_prompt
            .as_deref()
            .is_some_and(|v| v.to_lowercase().contains(&needle))
        || s.cwd
            .as_deref()
            .is_some_and(|v| v.to_lowercase().contains(&needle))
        || s.worktree_branch
            .as_deref()
            .is_some_and(|v| v.to_lowercase().contains(&needle))
        || s.acp_session_id.to_lowercase().contains(&needle)
        || s.harness_id.to_lowercase().contains(&needle)
}

impl Workbench {
    pub(super) fn render_migration_sessions_modal(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        if !self.live_migration.sessions_modal.open {
            return None;
        }
        let search_input = self.ensure_migration_session_search(window, cx);
        let query = search_input.read(cx).value().to_string();
        let trimmed_query = query.trim().to_owned();

        let t = self.theme;
        let vw = window.viewport_size().width.as_f32();
        let vh = window.viewport_size().height.as_f32();
        let narrow = vw < 760.;

        let batch_active = self.live_migration.sessions_modal.batch_active;
        let batch_running = self.live_migration.sessions_modal.batch_running;
        let loading = self.live_migration.sessions_modal.loading;
        let loading_more = self.live_migration.sessions_modal.loading_more;
        let no_project = self.live_migration.sessions_modal.no_project;
        let can_scope_project = self
            .live_migration
            .sessions_modal
            .scoped_project_path
            .is_some();
        let scope = self.live_migration.sessions_modal.scope;

        // Compute harness chip counts across all loaded sessions
        let mut harness_counts: BTreeMap<String, usize> = BTreeMap::new();
        for s in &self.live_migration.sessions_modal.sessions {
            *harness_counts.entry(s.harness_id.clone()).or_insert(0) += 1;
        }
        let selected_harnesses = self
            .live_migration
            .sessions_modal
            .selected_harnesses
            .clone();

        let visible_sessions: Vec<WireDiscoveredSession> = self
            .live_migration
            .sessions_modal
            .sessions
            .iter()
            .filter(|s| {
                (selected_harnesses.is_empty() || selected_harnesses.contains(&s.harness_id))
                    && matches_local_query(s, &trimmed_query)
            })
            .cloned()
            .collect();

        let focused_session = self
            .live_migration
            .sessions_modal
            .focused_key
            .as_deref()
            .and_then(|k| visible_sessions.iter().find(|s| s.dedupe_key == k))
            .or_else(|| visible_sessions.first())
            .cloned();

        // Trigger ephemeral preview automatically for focused session if not loaded yet
        if !batch_active
            && let Some(ref focused) = focused_session
            && !self.live_migration.sessions_modal.preview_loading
            && self.live_migration.sessions_modal.preview_error.is_none()
            && self
                .live_migration
                .sessions_modal
                .preview
                .as_ref()
                .map(|p| p.dedupe_key.as_str())
                != Some(focused.dedupe_key.as_str())
        {
            self.live_migration.sessions_modal.focused_key = Some(focused.dedupe_key.clone());
            self.request_migration_preview_session(focused, cx);
        }

        let header = row()
            .w_full()
            .px(px(20.))
            .pt(px(16.))
            .pb(px(12.))
            .items_start()
            .justify_between()
            .gap(px(12.))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("shell-strong"))
                            .child(if batch_active {
                                let done = self
                                    .live_migration
                                    .sessions_modal
                                    .batch_rows
                                    .iter()
                                    .filter(|r| r.status != BatchRowStatus::Running)
                                    .count();
                                let total = self.live_migration.sessions_modal.batch_rows.len();
                                if t.zh {
                                    format!("批量导入会话（{done}/{total}）")
                                } else {
                                    format!("Importing sessions ({done}/{total})")
                                }
                            } else if no_project {
                                t.tr(
                                    "Import sessions into No project",
                                    "导入会话到「未绑定项目」",
                                )
                                .to_owned()
                            } else {
                                t.tr("Import local CLI sessions", "导入本机 CLI 会话")
                                    .to_owned()
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(
                                "Read-only discovery across Claude Code, Codex, OpenCode, ZCode and other installed CLI harnesses.",
                                "只读发现 Claude Code、Codex、OpenCode、ZCode 等本机 CLI 历史会话，点击即可预览或批量导入。",
                            )),
                    ),
            )
            .when(!batch_running, |el| {
                el.child(
                    row()
                        .id("migration-sessions-close")
                        .w(px(28.))
                        .h(px(28.))
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_migration.sessions_modal.open = false;
                            cx.notify();
                        }))
                        .child(icon("Cancel01Icon", 15., t.c("shell-muted"))),
                )
            });

        let mut modal_inner = col().w_full().h_full().min_h_0().child(header);

        if !batch_active {
            // Toolbar: search + scope + rescan + harness filter chips
            let mut toolbar = col()
                .w_full()
                .px(px(20.))
                .py(px(12.))
                .gap(px(10.))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w(px(200.)).child(kettu_input(
                            &search_input,
                            Some("Search01Icon"),
                            true,
                            32.,
                            t,
                        )))
                        .child(secondary_btn_small(
                            t,
                            "migration-sessions-search-btn",
                            t.tr("Search", "搜索"),
                            None,
                            cx,
                            |this, _, cx| {
                                this.request_migration_discover_sessions(None, None, cx);
                                cx.notify();
                            },
                        ))
                        .when(!no_project && can_scope_project, |el| {
                            el.child(
                                row()
                                    .gap(px(4.))
                                    .child(secondary_btn_small(
                                        t,
                                        "migration-scope-all",
                                        if scope == SessionScope::All {
                                            t.tr("All folders ✓", "全部目录 ✓")
                                        } else {
                                            t.tr("All folders", "全部目录")
                                        },
                                        None,
                                        cx,
                                        |this, _, cx| {
                                            this.live_migration.sessions_modal.scope =
                                                SessionScope::All;
                                            this.request_migration_discover_sessions(
                                                None, None, cx,
                                            );
                                            cx.notify();
                                        },
                                    ))
                                    .child(secondary_btn_small(
                                        t,
                                        "migration-scope-project",
                                        if scope == SessionScope::Project {
                                            t.tr("Current project ✓", "当前项目 ✓")
                                        } else {
                                            t.tr("Current project", "当前项目")
                                        },
                                        None,
                                        cx,
                                        |this, _, cx| {
                                            this.live_migration.sessions_modal.scope =
                                                SessionScope::Project;
                                            this.request_migration_discover_sessions(
                                                None, None, cx,
                                            );
                                            cx.notify();
                                        },
                                    )),
                            )
                        })
                        .child(secondary_btn_small(
                            t,
                            "migration-sessions-rescan",
                            if loading {
                                t.tr("Scanning…", "扫描中…")
                            } else {
                                t.tr("Rescan", "重新扫描")
                            },
                            Some("RefreshIcon"),
                            cx,
                            |this, _, cx| {
                                if !this.live_migration.sessions_modal.loading {
                                    this.live_migration.sessions_modal.preview = None;
                                    this.request_migration_discover_sessions(None, None, cx);
                                    cx.notify();
                                }
                            },
                        )),
                );

            if !harness_counts.is_empty() {
                let total_count = self.live_migration.sessions_modal.sessions.len();
                let all_active = selected_harnesses.is_empty();
                let mut chips = row().flex_wrap().items_center().gap(px(6.)).child(
                    row()
                        .id("migration-chip-all")
                        .px(px(10.))
                        .h(px(24.))
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(999.))
                        .cursor_pointer()
                        .bg(if all_active {
                            t.c("shell-accent-soft")
                        } else {
                            t.c("shell-hover")
                        })
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if all_active {
                            t.c("control-on")
                        } else {
                            t.c("shell-muted")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_migration
                                .sessions_modal
                                .selected_harnesses
                                .clear();
                            cx.notify();
                        }))
                        .child(t.tr("All", "全部"))
                        .child(format!("{total_count}")),
                );
                for (hid, count) in &harness_counts {
                    let active = selected_harnesses.contains(hid);
                    let hid_click = hid.clone();
                    chips = chips.child(
                        row()
                            .id(SharedString::from(format!("migration-chip-{hid}")))
                            .px(px(10.))
                            .h(px(24.))
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(999.))
                            .cursor_pointer()
                            .bg(if active {
                                t.c("shell-accent-soft")
                            } else {
                                t.c("shell-hover")
                            })
                            .text_size(px(t.ui - 1.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if active {
                                t.c("control-on")
                            } else {
                                t.c("shell-muted")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let set =
                                    &mut this.live_migration.sessions_modal.selected_harnesses;
                                if set.contains(&hid_click) {
                                    set.remove(&hid_click);
                                } else {
                                    set.insert(hid_click.clone());
                                }
                                cx.notify();
                            }))
                            .child(harness_label(hid).to_owned())
                            .child(format!("{count}")),
                    );
                }
                toolbar = toolbar.child(chips);
            }
            modal_inner = modal_inner.child(toolbar);
        }

        // Action error / cwd_missing recovery banner
        if let Some(err) = self.live_migration.sessions_modal.action_error.clone() {
            let pending_override = self
                .live_migration
                .sessions_modal
                .pending_override_session
                .clone();
            modal_inner = modal_inner.child(
                col()
                    .px(px(20.))
                    .pt(px(10.))
                    .gap(px(6.))
                    .child(notice_banner(
                        true,
                        t.tr("Session import notice", "会话导入提示"),
                        migration_error_label(&err, t),
                        t,
                    ))
                    .when_some(pending_override, |el, sess| {
                        el.child(row().justify_end().child(primary_btn_small(
                            t,
                            "migration-session-pick-override",
                            t.tr("Choose folder & retry…", "选择目录并重试…"),
                            !self.live_migration.picking,
                            cx,
                            move |this, _, cx| {
                                let sess_inner = sess.clone();
                                this.pick_migration_path(
                                    false,
                                    true,
                                    move |this, picked, cx| {
                                        this.request_migration_import_session(
                                            sess_inner,
                                            false,
                                            None,
                                            Some(picked),
                                            false,
                                            cx,
                                        );
                                    },
                                    cx,
                                );
                            },
                        )))
                    }),
            );
        }

        // Unregistered isolated CLI config dirs banner
        if !batch_active
            && !self
                .live_migration
                .sessions_modal
                .unregistered_config_dirs
                .is_empty()
        {
            let dirs = self
                .live_migration
                .sessions_modal
                .unregistered_config_dirs
                .clone();
            let reg_busy = self.live_migration.sessions_modal.registering_dir.clone();
            let mut banner = col()
                .mx(px(20.))
                .mt(px(10.))
                .p(px(10.))
                .gap(px(6.))
                .rounded(px(8.))
                .bg(t.c("shell-hover"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(t.tr(
                            "Isolated CLI config folders detected (no credentials copied)",
                            "检测到未注册的独立 CLI 配置目录（不复制凭据）",
                        )),
                );
            for (i, d) in dirs.into_iter().enumerate() {
                let busy = reg_busy.as_deref() == Some(d.config_dir.as_str());
                let hid = d.harness_id.clone();
                let dir_path = d.config_dir.clone();
                let suggested = if d.suggested_name.is_empty() {
                    None
                } else {
                    Some(d.suggested_name.clone())
                };
                let label = format!(
                    "{} · {} ({})",
                    harness_label(&d.harness_id),
                    path_basename(&d.config_dir),
                    if t.zh {
                        format!("{} 条会话", d.session_count)
                    } else {
                        format!("{} sessions", d.session_count)
                    }
                );
                banner = banner.child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-text"))
                                .child(label),
                        )
                        .when(d.can_register, |el| {
                            let btn_id = SharedString::from(format!("migration-reg-configdir-{i}"));
                            let btn_lbl = if busy {
                                t.tr("Registering…", "注册中…")
                            } else {
                                t.tr("Register as Agent", "注册为智能体")
                            };
                            el.child(if busy {
                                disabled_secondary_btn_small(t, btn_id, btn_lbl)
                            } else {
                                secondary_btn_small(
                                    t,
                                    btn_id,
                                    btn_lbl,
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        this.request_migration_register_config_dir(
                                            hid.clone(),
                                            dir_path.clone(),
                                            suggested.clone(),
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )
                            })
                        }),
                );
            }
            modal_inner = modal_inner.child(banner);
        }

        // Main body: Batch view OR Discovery Split view
        let body = if batch_active {
            self.render_sessions_batch_body(cx)
        } else if loading && visible_sessions.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(px(28.))
                .text_size(px(t.ui))
                .text_color(t.c("shell-muted"))
                .child(t.tr("Discovering local CLI sessions…", "正在扫描本机 CLI 会话…"))
                .into_any_element()
        } else if let Some(err) = self.live_migration.sessions_modal.error.clone()
            && visible_sessions.is_empty()
        {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(28.))
                .gap(px(12.))
                .child(notice_banner(
                    true,
                    t.tr("Session discovery failed", "扫描本地会话失败"),
                    migration_error_label(&err, t),
                    t,
                ))
                .child(secondary_btn(
                    t,
                    "migration-sessions-retry-discover",
                    t.tr("Retry", "重试"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| {
                        this.request_migration_discover_sessions(None, None, cx);
                        cx.notify();
                    },
                ))
                .into_any_element()
        } else if visible_sessions.is_empty() {
            col()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(28.))
                .gap(px(8.))
                .child(icon("ComputerTerminal01Icon", 24., t.c("shell-faint")))
                .child(
                    div()
                        .text_size(px(t.ui + 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-strong"))
                        .child(t.tr("No importable sessions found", "未找到可导入的会话")),
                )
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(t.tr(
                            "Try clearing filters, rescanning, or migrating from another coding workbench.",
                            "可尝试清除筛选、重新扫描，或从其他编码工作台迁移。",
                        )),
                )
                .into_any_element()
        } else {
            self.render_sessions_split_body(
                &visible_sessions,
                focused_session.as_ref(),
                narrow,
                loading_more,
                cx,
            )
        };

        modal_inner = modal_inner.child(div().flex_1().min_h_0().w_full().flex().child(body));

        // Footer
        let footer = self.render_sessions_footer(batch_active, batch_running, cx);
        modal_inner = modal_inner.child(footer);

        let modal = sheet(t)
            .w(px(vw.min(920.) - 32.))
            .h(px((vh - 56.).clamp(420., 680.)))
            .rounded(px(14.))
            .shadow(dialog_shadow(t))
            .overflow_hidden()
            .child(modal_inner);

        Some(modal_backdrop("migration-sessions-backdrop", modal, t))
    }

    fn render_sessions_split_body(
        &self,
        visible: &[WireDiscoveredSession],
        focused: Option<&WireDiscoveredSession>,
        narrow: bool,
        loading_more: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let registered_paths: HashMap<&str, bool> = self
            .live_migration
            .sessions_modal
            .projects
            .iter()
            .map(|p| (p.path.as_str(), p.registered))
            .collect();

        // Group sessions by attributed project path
        let mut groups: BTreeMap<String, Vec<&WireDiscoveredSession>> = BTreeMap::new();
        for s in visible {
            let group_key = s
                .attributed_project_path
                .as_deref()
                .or(s.cwd.as_deref())
                .unwrap_or("")
                .to_owned();
            groups.entry(group_key).or_default().push(s);
        }

        let focused_key = focused.map(|s| s.dedupe_key.as_str());
        let selected_keys = &self.live_migration.sessions_modal.selected_keys;
        let busy_key = self.live_migration.sessions_modal.busy_row_key.as_deref();
        let next_cursor = self.live_migration.sessions_modal.next_cursor.clone();

        let mut list_content = col().w_full().p(px(12.)).gap(px(12.));
        for (group_path, rows) in groups {
            let group_name = if group_path.is_empty() {
                t.tr("No project", "未绑定项目").to_owned()
            } else {
                path_basename(&group_path).to_owned()
            };
            let is_registered = group_path.is_empty()
                || registered_paths
                    .get(group_path.as_str())
                    .copied()
                    .unwrap_or(false);

            let mut group_col = col().w_full().gap(px(4.)).child(
                row()
                    .w_full()
                    .px(px(6.))
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("shell-muted"))
                                    .child(group_name),
                            )
                            .when(
                                !is_registered && !self.live_migration.sessions_modal.no_project,
                                |el| {
                                    el.child(status_pill(
                                        t,
                                        PillTone::Neutral,
                                        t.tr("Auto-add", "自动添加项目"),
                                    ))
                                },
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("shell-faint"))
                            .child(format!("{}", rows.len())),
                    ),
            );

            for (idx, session) in rows.iter().enumerate() {
                let is_focused = focused_key == Some(session.dedupe_key.as_str());
                let is_picked = selected_keys.contains(&session.dedupe_key);
                let pickable = is_pickable(session);
                let held = session.held == Some(true);
                let busy = busy_key == Some(session.dedupe_key.as_str());
                let title = session_title(session, t);

                let click_sess = (*session).clone();
                let toggle_key = session.dedupe_key.clone();
                let import_sess = (*session).clone();

                let mut meta_parts = vec![harness_label(&session.harness_id).to_owned()];
                if let Some(m) = session.model.as_deref() {
                    meta_parts.push(m.to_owned());
                }
                if let Some(branch) = session.worktree_branch.as_deref() {
                    meta_parts.push(branch.to_owned());
                }
                if let Some(cnt) = session.message_count {
                    meta_parts.push(if t.zh {
                        format!("{cnt} 条消息")
                    } else {
                        format!("{cnt} msgs")
                    });
                }

                let row_el = row()
                    .id(SharedString::from(format!(
                        "migration-sess-row-{}-{}",
                        idx, session.acp_session_id
                    )))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .bg(if is_focused {
                        t.c("shell-accent-soft")
                    } else if is_picked {
                        t.c("shell-hover")
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_migration.sessions_modal.focused_key =
                            Some(click_sess.dedupe_key.clone());
                        this.live_migration.sessions_modal.preview_error = None;
                        this.request_migration_preview_session(&click_sess, cx);
                        cx.notify();
                    }))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .when(pickable, |el| {
                                el.child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "migration-sess-pick-{}-{}",
                                            idx, session.acp_session_id
                                        )))
                                        .w(px(18.))
                                        .h(px(18.))
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(5.))
                                        .border_1()
                                        .border_color(if is_picked {
                                            t.c("control-on")
                                        } else {
                                            t.c("border-default")
                                        })
                                        .bg(if is_picked {
                                            t.c("control-on")
                                        } else {
                                            t.c("shell-card")
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let set = &mut this
                                                .live_migration
                                                .sessions_modal
                                                .selected_keys;
                                            if set.contains(&toggle_key) {
                                                set.remove(&toggle_key);
                                            } else {
                                                set.insert(toggle_key.clone());
                                            }
                                            cx.notify();
                                        }))
                                        .when(is_picked, |c| {
                                            c.child(icon(
                                                "Tick02Icon",
                                                12.,
                                                t.c("primary-foreground"),
                                            ))
                                        }),
                                )
                            })
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(t.ui - 0.5))
                                                    .font_weight(text_medium(&title))
                                                    .text_color(t.c("shell-strong"))
                                                    .child(title),
                                            )
                                            .when(session.imported, |c| {
                                                c.child(status_pill(
                                                    t,
                                                    PillTone::Success,
                                                    t.tr("Imported", "已导入"),
                                                ))
                                            })
                                            .when(held, |c| {
                                                c.child(status_pill(
                                                    t,
                                                    PillTone::Warning,
                                                    t.tr("Held", "终端占用"),
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(t.ui - 2.))
                                            .text_color(t.c("shell-muted"))
                                            .child(meta_parts.join(" · ")),
                                    ),
                            ),
                    )
                    .when(
                        !session.imported && !session.unregistered_config_dir,
                        |el| {
                            let btn_id = SharedString::from(format!(
                                "migration-sess-import-{}-{}",
                                idx, session.acp_session_id
                            ));
                            let btn_lbl = if busy {
                                t.tr("Importing…", "导入中…")
                            } else if held {
                                t.tr("Fork copy", "创建副本")
                            } else {
                                t.tr("Import", "导入")
                            };
                            el.child(if busy {
                                disabled_secondary_btn_small(t, btn_id, btn_lbl)
                            } else {
                                secondary_btn_small(
                                    t,
                                    btn_id,
                                    btn_lbl,
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        cx.stop_propagation();
                                        this.request_migration_import_session(
                                            import_sess.clone(),
                                            held,
                                            None,
                                            None,
                                            false,
                                            cx,
                                        );
                                        cx.notify();
                                    },
                                )
                            })
                        },
                    );

                group_col = group_col.child(row_el);
            }

            list_content = list_content.child(group_col);
        }

        if let Some(cursor) = next_cursor {
            list_content =
                list_content.child(row().justify_center().pt(px(4.)).child(secondary_btn_small(
                    t,
                    "migration-sessions-load-more",
                    if loading_more {
                        t.tr("Loading more…", "加载更多…")
                    } else {
                        t.tr("Show more sessions", "加载更多会话")
                    },
                    None,
                    cx,
                    move |this, _, cx| {
                        if !this.live_migration.sessions_modal.loading_more {
                            this.request_migration_discover_sessions(
                                None,
                                Some(cursor.clone()),
                                cx,
                            );
                            cx.notify();
                        }
                    },
                )));
        }

        let list_scroll = self.live_migration.sessions_modal.list_scroll.clone();
        let list_pane = div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("migration-sessions-list-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&list_scroll)
                    .pr(px(SCROLLBAR_WIDTH))
                    .child(list_content),
            )
            .child(scrollbar(
                "migration-sessions-list-scrollbar",
                &list_scroll,
                t,
            ));

        let preview_pane = self.render_session_preview_pane(focused, narrow, cx);

        if narrow {
            col()
                .size_full()
                .min_h_0()
                .child(div().flex_1().min_h(px(180.)).child(list_pane))
                .child(
                    div()
                        .h(px(220.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(preview_pane),
                )
                .into_any_element()
        } else {
            row()
                .size_full()
                .min_h_0()
                .child(div().flex_1().min_w_0().h_full().child(list_pane))
                .child(
                    div()
                        .w(px(360.))
                        .h_full()
                        .border_l_1()
                        .border_color(t.c("border-subtle"))
                        .child(preview_pane),
                )
                .into_any_element()
        }
    }

    fn render_session_preview_pane(
        &self,
        focused: Option<&WireDiscoveredSession>,
        _narrow: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let Some(session) = focused else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .text_size(px(t.ui - 0.5))
                .text_color(t.c("shell-faint"))
                .child(t.tr(
                    "Select a session to preview it on demand.",
                    "选择一条会话以按需预览。",
                ))
                .into_any_element();
        };

        let preview = self
            .live_migration
            .sessions_modal
            .preview
            .as_ref()
            .filter(|p| p.dedupe_key == session.dedupe_key);
        let preview_loading = self.live_migration.sessions_modal.preview_loading;
        let preview_error = self.live_migration.sessions_modal.preview_error.as_deref();
        let continue_agents = self.live_migration.sessions_modal.continue_agents.clone();
        let held = preview.map_or(session.held == Some(true), |p| p.held);
        let unregistered = preview.map_or(session.unregistered_config_dir, |p| {
            p.unregistered_config_dir
        });
        let can_register = preview.map_or(session.can_register_config_dir, |p| {
            p.can_register_config_dir
        });
        let title = preview
            .and_then(|p| p.title.as_deref().or(p.first_prompt.as_deref()))
            .map(str::to_owned)
            .unwrap_or_else(|| session_title(session, t));
        let tier = preview
            .map(|p| p.tier.as_str())
            .unwrap_or(session.tier.as_str());
        let tier_label = match tier {
            "native" => t.tr("Native resume", "原生热接续"),
            "resumable" => t.tr("Resumable placeholder", "原生续接"),
            _ => t.tr("Transcript replica", "副本续聊"),
        };

        let mut content = col().w_full().p(px(14.)).gap(px(10.)).child(
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui + 0.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("shell-strong"))
                        .child(title),
                )
                .child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(status_pill(
                            t,
                            PillTone::Accent,
                            harness_label(
                                preview
                                    .map_or(session.harness_id.as_str(), |p| p.harness_id.as_str()),
                            ),
                        ))
                        .child(status_pill(t, PillTone::Neutral, tier_label))
                        .when(
                            preview.is_some_and(|p| p.external_worktree)
                                || session.external_worktree,
                            |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Neutral,
                                    t.tr("External worktree", "外部 worktree"),
                                ))
                            },
                        )
                        .when(
                            preview.is_some_and(|p| p.history_in_original_tool)
                                || session.history_in_original_tool,
                            |el| {
                                el.child(status_pill(
                                    t,
                                    PillTone::Neutral,
                                    t.tr("History in CLI", "历史留在原工具"),
                                ))
                            },
                        ),
                ),
        );

        let cwd = preview
            .and_then(|p| p.cwd.as_deref())
            .or(session.cwd.as_deref());
        let cwd_exists = preview.map_or(session.cwd_exists, |p| p.cwd_exists);
        let branch = preview
            .and_then(|p| p.worktree_branch.as_deref())
            .or(session.worktree_branch.as_deref());
        let model = preview
            .and_then(|p| p.model.as_deref())
            .or(session.model.as_deref());
        let msg_count = preview
            .and_then(|p| p.message_count)
            .or(session.message_count);

        let mut facts = col()
            .p(px(10.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(t.c("shell-hover"))
            .border_1()
            .border_color(t.c("border-subtle"));
        if let Some(dir) = cwd {
            facts = facts.child(
                row()
                    .items_center()
                    .gap(px(6.))
                    .child(icon("Folder01Icon", 13., t.c("shell-muted")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 1.5))
                            .text_color(if cwd_exists {
                                t.c("shell-text")
                            } else {
                                t.c("danger")
                            })
                            .child(if cwd_exists {
                                dir.to_owned()
                            } else if t.zh {
                                format!("{dir}（目录不存在）")
                            } else {
                                format!("{dir} (missing)")
                            }),
                    ),
            );
        }
        if let Some(b) = branch {
            facts = facts.child(
                row()
                    .items_center()
                    .gap(px(6.))
                    .child(icon("GitBranchIcon", 13., t.c("shell-muted")))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(b.to_owned()),
                    ),
            );
        }
        if model.is_some() || msg_count.is_some() {
            let mut m = Vec::new();
            if let Some(mod_name) = model {
                m.push(mod_name.to_owned());
            }
            if let Some(cnt) = msg_count {
                m.push(if t.zh {
                    format!("{cnt} 条消息")
                } else {
                    format!("{cnt} messages")
                });
            }
            facts = facts.child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-muted"))
                    .child(m.join(" · ")),
            );
        }
        content = content.child(facts);

        // Ephemeral recent turns
        if preview_loading {
            content = content.child(
                div()
                    .py(px(12.))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("shell-faint"))
                    .child(t.tr("Loading ephemeral preview…", "正在按需加载预览…")),
            );
        } else if let Some(err) = preview_error {
            let retry_sess = session.clone();
            content = content
                .child(notice_banner(
                    true,
                    t.tr("Preview unavailable", "暂时无法预览"),
                    migration_error_label(err, t),
                    t,
                ))
                .child(ghost_btn_small(
                    t,
                    "migration-preview-retry",
                    t.tr("Retry preview", "重试预览"),
                    cx,
                    move |this, _, cx| {
                        this.request_migration_preview_session(&retry_sess, cx);
                        cx.notify();
                    },
                ));
        } else if let Some(prev) = preview
            && !prev.recent_turns.is_empty()
        {
            let mut turns_col = col().gap(px(6.)).child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("shell-faint"))
                    .child(t.tr(
                        "Recent messages (ephemeral, never saved)",
                        "最近消息（仅实时预览，不落盘）",
                    )),
            );
            for turn in prev.recent_turns.iter().take(4) {
                let role_lbl = if turn.role == "user" {
                    t.tr("You", "你")
                } else {
                    t.tr("Assistant", "助手")
                };
                let snippet: String = turn.text.chars().take(220).collect();
                turns_col = turns_col.child(
                    col()
                        .p(px(8.))
                        .gap(px(2.))
                        .rounded(px(7.))
                        .bg(t.c("shell-card"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(t.ui - 2.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("shell-muted"))
                                .child(role_lbl),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .line_height(px(17.))
                                .text_color(t.c("shell-text"))
                                .child(snippet),
                        ),
                );
            }
            content = content.child(turns_col);
        }

        // Preview actions: Register config dir OR Import / Fork / Continue with another Agent
        let busy = self.live_migration.sessions_modal.busy_row_key.is_some();
        let imported = preview.map_or(session.imported, |p| p.imported);
        if unregistered && can_register {
            if let Some(cfg_dir) = preview
                .and_then(|p| p.config_dir.clone())
                .or_else(|| session.config_dir.clone())
            {
                let hid = session.harness_id.clone();
                let suggested = preview
                    .and_then(|p| p.suggested_agent_name.clone())
                    .or_else(|| session.suggested_agent_name.clone());
                content = content.child(primary_btn_small(
                    t,
                    "migration-preview-register-dir",
                    t.tr("Register folder as Agent", "将此目录注册为智能体"),
                    self.live_migration.sessions_modal.registering_dir.is_none(),
                    cx,
                    move |this, _, cx| {
                        this.request_migration_register_config_dir(
                            hid.clone(),
                            cfg_dir.clone(),
                            suggested.clone(),
                            cx,
                        );
                        cx.notify();
                    },
                ));
            }
        } else if !imported {
            let import_sess = session.clone();
            let fork_sess = session.clone();
            let mut action_row = row().flex_wrap().gap(px(8.));
            if !held {
                action_row = action_row.child(primary_btn_small(
                    t,
                    "migration-preview-import",
                    t.tr("Import & open", "导入并打开"),
                    !busy,
                    cx,
                    move |this, _, cx| {
                        this.request_migration_import_session(
                            import_sess.clone(),
                            false,
                            None,
                            None,
                            true,
                            cx,
                        );
                        cx.notify();
                    },
                ));
            }
            action_row = action_row.child(secondary_btn_small(
                t,
                "migration-preview-fork",
                t.tr("Fork copy", "创建副本"),
                Some("Copy01Icon"),
                cx,
                move |this, _, cx| {
                    if this.live_migration.sessions_modal.busy_row_key.is_none() {
                        this.request_migration_import_session(
                            fork_sess.clone(),
                            true,
                            None,
                            None,
                            false,
                            cx,
                        );
                        cx.notify();
                    }
                },
            ));
            content = content.child(action_row);

            if !continue_agents.is_empty() {
                let mut cont_row = row().flex_wrap().gap(px(6.));
                for agent in continue_agents.iter().take(4) {
                    let target_id = agent.id.clone();
                    let cont_sess = session.clone();
                    cont_row = cont_row.child(secondary_btn_small(
                        t,
                        SharedString::from(format!("migration-continue-{}", agent.id)),
                        &agent.name,
                        None,
                        cx,
                        move |this, _, cx| {
                            if this.live_migration.sessions_modal.busy_row_key.is_none() {
                                this.request_migration_import_session(
                                    cont_sess.clone(),
                                    false,
                                    Some(target_id.clone()),
                                    None,
                                    false,
                                    cx,
                                );
                                cx.notify();
                            }
                        },
                    ));
                }
                content = content.child(
                    col()
                        .pt(px(6.))
                        .gap(px(6.))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-faint"))
                                .child(t.tr(
                                    "Continue with another Agent (replica):",
                                    "换其他智能体继续（副本续聊）：",
                                )),
                        )
                        .child(cont_row),
                );
            }
        }

        let preview_scroll = self.live_migration.sessions_modal.preview_scroll.clone();
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("migration-sessions-preview-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&preview_scroll)
                    .pr(px(SCROLLBAR_WIDTH))
                    .child(content),
            )
            .child(scrollbar(
                "migration-sessions-preview-scrollbar",
                &preview_scroll,
                t,
            ))
            .into_any_element()
    }

    fn render_sessions_batch_body(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let t = self.theme;
        let rows = self.live_migration.sessions_modal.batch_rows.clone();
        let total = rows.len().max(1);
        let completed = rows
            .iter()
            .filter(|r| r.status != BatchRowStatus::Running)
            .count();
        let pct = (completed as f32 / total as f32).clamp(0.04, 1.0);

        let mut list = card(t, true).mt(px(0.));
        for (idx, item) in rows.into_iter().enumerate() {
            let title = session_title(&item.session, t);
            let (tone, status_lbl) = match item.status {
                BatchRowStatus::Running => (PillTone::Accent, t.tr("Importing…", "导入中…")),
                BatchRowStatus::Imported => (PillTone::Success, t.tr("Imported", "已导入")),
                BatchRowStatus::Failed => (PillTone::Warning, t.tr("Failed", "失败")),
            };
            let retry_session = item.session.clone();
            let retry_key = item.key.clone();
            let needs_cwd = item.error.as_ref().is_some_and(|e| e.needs_override_cwd);
            let err_msg = item.error.as_ref().map(|e| e.message.clone());

            list = list.child(
                row()
                    .w_full()
                    .py(px(10.))
                    .px(px(14.))
                    .gap(px(10.))
                    .items_center()
                    .justify_between()
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 0.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(title),
                            )
                            .when_some(err_msg, |el, msg| {
                                el.child(
                                    div()
                                        .text_size(px(t.ui - 1.5))
                                        .text_color(t.c("danger"))
                                        .child(msg),
                                )
                            }),
                    )
                    .child(
                        row()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(8.))
                            .child(status_pill(t, tone, status_lbl))
                            .when(item.status == BatchRowStatus::Failed, |el| {
                                let btn_id =
                                    SharedString::from(format!("migration-batch-retry-{idx}"));
                                let btn_lbl = if needs_cwd {
                                    t.tr("Choose folder & retry…", "选目录并重试…")
                                } else {
                                    t.tr("Retry", "重试")
                                };
                                el.child(secondary_btn_small(
                                    t,
                                    btn_id,
                                    btn_lbl,
                                    None,
                                    cx,
                                    move |this, _, cx| {
                                        if needs_cwd {
                                            let s = retry_session.clone();
                                            let k = retry_key.clone();
                                            this.pick_migration_path(
                                                false,
                                                true,
                                                move |this, picked, cx| {
                                                    let mut map = HashMap::new();
                                                    map.insert(k, picked);
                                                    this.request_migration_import_batch(
                                                        vec![s],
                                                        map,
                                                        true,
                                                        cx,
                                                    );
                                                },
                                                cx,
                                            );
                                        } else {
                                            this.request_migration_import_batch(
                                                vec![retry_session.clone()],
                                                HashMap::new(),
                                                true,
                                                cx,
                                            );
                                        }
                                        cx.notify();
                                    },
                                ))
                            }),
                    ),
            );
        }

        let batch_scroll = self.live_migration.sessions_modal.batch_scroll.clone();
        col()
            .size_full()
            .min_h_0()
            .p(px(20.))
            .gap(px(12.))
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .flex_shrink_0()
                    .rounded(px(999.))
                    .bg(t.c("shell-hover"))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(pct))
                            .rounded(px(999.))
                            .bg(t.c("control-on")),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("migration-sessions-batch-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&batch_scroll)
                            .pr(px(SCROLLBAR_WIDTH))
                            .child(list),
                    )
                    .child(scrollbar(
                        "migration-sessions-batch-scrollbar",
                        &batch_scroll,
                        t,
                    )),
            )
            .into_any_element()
    }

    fn render_sessions_footer(
        &self,
        batch_active: bool,
        batch_running: bool,
        cx: &mut gpui::Context<Self>,
    ) -> Div {
        let t = self.theme;
        if batch_active {
            return row()
                .w_full()
                .px(px(20.))
                .py(px(12.))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("shell-faint"))
                        .child(t.tr(
                            "Bounded concurrency = 4 · original CLI histories untouched",
                            "并发上限 4 · 原 CLI 历史文件不受修改",
                        )),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .when(batch_running, |el| {
                            el.child(disabled_secondary_btn_small(
                                t,
                                "migration-batch-running",
                                t.tr("Importing…", "导入中…"),
                            ))
                        })
                        .when(!batch_running, |el| {
                            el.child(secondary_btn(
                                t,
                                "migration-batch-back",
                                t.tr("Back to list", "返回列表"),
                                None,
                                cx,
                                |this, _, cx| {
                                    this.live_migration.sessions_modal.batch_active = false;
                                    cx.notify();
                                },
                            ))
                            .child(primary_btn_small(
                                t,
                                "migration-batch-done",
                                t.tr("Done", "完成"),
                                true,
                                cx,
                                |this, _, cx| {
                                    this.live_migration.sessions_modal.open = false;
                                    this.live_migration.sessions_modal.batch_active = false;
                                    cx.notify();
                                },
                            ))
                        }),
                );
        }

        let selected_count = self.live_migration.sessions_modal.selected_keys.len();
        let selected_sessions: Vec<WireDiscoveredSession> = self
            .live_migration
            .sessions_modal
            .sessions
            .iter()
            .filter(|s| {
                self.live_migration
                    .sessions_modal
                    .selected_keys
                    .contains(&s.dedupe_key)
                    && is_pickable(s)
            })
            .cloned()
            .collect();

        let btn_lbl = if t.zh {
            format!("批量导入（{selected_count}）")
        } else {
            format!("Import selected ({selected_count})")
        };

        row()
            .w_full()
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(t.c("border-subtle"))
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("shell-faint"))
                    .child(if selected_count > 0 {
                        if t.zh {
                            format!("已选择 {selected_count} 条可导入会话")
                        } else {
                            format!("{selected_count} sessions selected for batch import")
                        }
                    } else {
                        t.tr(
                            "Click a session to preview, or check multiple rows to batch import.",
                            "点击会话即可按需预览，或勾选多条进行批量导入。",
                        )
                        .to_owned()
                    }),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(secondary_btn(
                        t,
                        "migration-sessions-cancel",
                        t.tr("Close", "关闭"),
                        None,
                        cx,
                        |this, _, cx| {
                            this.live_migration.sessions_modal.open = false;
                            cx.notify();
                        },
                    ))
                    .child(primary_btn_small(
                        t,
                        "migration-sessions-batch-start",
                        &btn_lbl,
                        !selected_sessions.is_empty(),
                        cx,
                        move |this, _, cx| {
                            this.request_migration_import_batch(
                                selected_sessions.clone(),
                                HashMap::new(),
                                false,
                                cx,
                            );
                            cx.notify();
                        },
                    )),
            )
    }
}
