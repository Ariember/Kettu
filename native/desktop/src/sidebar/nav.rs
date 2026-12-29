use super::{
    activity_bar::{
        ActivityBarMenuTarget, ActivityPageSignalsInput, RoutineActivitySignal, page_setting_row_id,
    },
    *,
};
use crate::{
    catalog::{InstalledFilter, MarketSpace},
    settings::SidebarPage,
};
use gpui::Bounds;

fn nav_badge(count: usize, t: Theme) -> Div {
    row()
        .min_w(px(16. * t.ui_scale()))
        .h(px(16. * t.ui_scale()))
        .px(px(5.))
        .rounded_full()
        .bg(t.c("attention-dot"))
        .justify_center()
        .text_size(px(11. * t.ui_scale()))
        .line_height(px(11. * t.ui_scale()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.c("on-fill"))
        .child(rows::badge_text(count))
}

fn nav_dot(color: Hsla) -> Div {
    row()
        .size(px(16.))
        .justify_center()
        .child(div().size(px(7.)).rounded_full().bg(color))
}

impl Workbench {
    pub(super) fn sidebar_new_session_has_draft(&self, cx: &gpui::App) -> bool {
        let project = self.default_draft_project().unwrap_or_default();
        self.sessions.iter().enumerate().any(|(index, session)| {
            session.is_draft()
                && session.session_available()
                && session.project == project
                && (index == self.active || !self.split.contains(index))
                && if index == self.active {
                    self.composer.has_draft_content(cx)
                } else {
                    !session.draft.trim().is_empty()
                }
        })
    }

    pub(super) fn sidebar_page_active(&self, page: SidebarPage) -> bool {
        self.overlay != Some(Overlay::Settings)
            && self.sidebar.plugins.active_page_key.is_none()
            && (self.page == SIDEBAR_PAGES[page.index()]
                || (page == SidebarPage::Routines
                    && self.page == Page::Chat
                    && self
                        .sessions
                        .get(self.active)
                        .is_some_and(|s| s.live.source.origin.as_deref() == Some("routine"))))
    }

    pub(super) fn open_sidebar_page(
        &mut self,
        page: SidebarPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_sidebar_popups(cx);
        self.clear_active_plugin_sidebar_page();
        self.hide_archives();
        if page == SidebarPage::Marketplace && self.page != Page::Marketplace && self.live.is_some()
        {
            self.live_market.retry_failed_directory_on_open();
            let (attention, updates) = activity_bar::aggregate_marketplace_signals(
                self.live_market.overview.as_ref(),
                &self.live_market.mcp_oauth_states,
                crate::market_live::now_unix_ms(),
            );
            if attention > 0 || updates > 0 {
                self.leave_market_extension(window, cx);
                self.live_market.space = Some(MarketSpace::Installed);
                self.live_market.installed_filter = Some(InstalledFilter::All);
            }
        }
        self.navigate(SIDEBAR_PAGES[page.index()], window, cx);
    }

    fn classic_page_menu(
        &self,
        target: ActivityBarMenuTarget,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.close_sidebar_popups(cx);
            this.sidebar.popup = Some(SidebarPopup::ActivityBarMenu {
                target: target.clone(),
                pos: ev.position,
            });
            cx.notify();
        })
    }

    pub(super) fn append_classic_pages(
        &self,
        mut nav: Stateful<Div>,
        active_is_empty_chat: bool,
        demo_signed_in: bool,
        signals: &ActivityPageSignalsInput,
        m: Metrics,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let new_active = active_is_empty_chat && self.overlay != Some(Overlay::Settings);
        let held = self.sidebar_new_session_has_draft(cx);
        let new_key = self.settings.shortcuts.label("newSession");
        let end = if held {
            draft_tag(t, new_active, false)
        } else {
            div()
                .ml_auto()
                .flex_shrink_0()
                .text_size(m.text(12.))
                .text_color(t.c("shell-faint"))
                .child(new_key.clone())
        };
        nav = nav.child(
            self.render_top_nav_item(
                ("top-nav", 0),
                "PencilEdit02Icon",
                t.tr("New session", "新建会话"),
                new_active,
                false,
                m,
                cx,
                Some(end),
                cx.listener(|this, _, window, cx| {
                    this.close_sidebar_popups(cx);
                    this.clear_active_plugin_sidebar_page();
                    this.hide_archives();
                    let project = this.default_draft_project();
                    this.new_session(project, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                self.classic_page_menu(ActivityBarMenuTarget::General, cx),
            )
            .when(held, |el| {
                let label = format!("{}  {new_key}", t.tr("Resume draft", "继续草稿"));
                el.aria_label(label.clone())
                    .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            }),
        );

        let (visible, hidden) = self.activity_visible_and_hidden_pages();
        let (visible_plugins, hidden_plugins): (Vec<_>, Vec<_>) = self
            .ordered_sidebar_plugin_pages()
            .into_iter()
            .partition(|entry| !self.sidebar.plugins.is_entry_hidden(entry));
        for item in plugins::merge_sidebar_pages_with_plugins(&visible, &visible_plugins) {
            match item {
                plugins::MergedSidebarPage::Builtin(page) => {
                    let nav_page = SIDEBAR_PAGES[page.index()];
                    let end = self.render_nav_page_end(page, demo_signed_in, signals);
                    let row = self
                        .render_top_nav_item(
                            ("top-nav", page.index() + 1),
                            page_icon(nav_page),
                            page_label(nav_page, t),
                            self.sidebar_page_active(page),
                            true,
                            m,
                            cx,
                            end,
                            cx.listener(move |this, _, window, cx| {
                                this.open_sidebar_page(page, window, cx)
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            self.classic_page_menu(ActivityBarMenuTarget::BuiltinPage(page), cx),
                        );
                    nav = nav.child(row);
                }
                plugins::MergedSidebarPage::Plugin(entry) => {
                    nav = nav.child(self.render_classic_plugin_page_row(entry, m, cx));
                }
            }
        }

        if !hidden.is_empty() || !hidden_plugins.is_empty() {
            let open = matches!(self.sidebar.popup, Some(SidebarPopup::ActivityMore { .. }));
            let active = open
                || hidden.iter().any(|&page| self.sidebar_page_active(page))
                || hidden_plugins
                    .iter()
                    .any(|entry| self.is_plugin_sidebar_page_active(&entry.key));
            let end = if hidden.contains(&SidebarPage::Marketplace) {
                self.render_nav_page_end(SidebarPage::Marketplace, demo_signed_in, signals)
            } else {
                None
            };
            let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
            let anchor = bounds.clone();
            let more = self
                .render_top_nav_item(
                    ("top-nav-more", 0),
                    "MoreHorizontalIcon",
                    t.tr("More", "更多"),
                    active,
                    true,
                    m,
                    cx,
                    end,
                    cx.listener(move |this, _, _, cx| {
                        this.close_sidebar_popups(cx);
                        if !open {
                            let rect = anchor.get();
                            this.sidebar.popup = Some(SidebarPopup::ActivityMore {
                                pos: point(rect.right() + px(6.), rect.origin.y),
                            });
                        }
                        cx.notify();
                    }),
                )
                .aria_expanded(open)
                .aria_label(t.tr("More hidden pages", "更多隐藏页面"));
            nav = nav.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .on_children_prepainted(move |rects, _, _| {
                        if let Some(rect) = rects.first() {
                            bounds.set(*rect);
                            #[cfg(feature = "visual-tests")]
                            crate::visual_tests::record_target("nav-more", *rect);
                        }
                    })
                    .child(more),
            );
        }
        nav
    }

    pub(super) fn render_nav_page_end(
        &self,
        page: SidebarPage,
        demo_signed_in: bool,
        signals: &ActivityPageSignalsInput,
    ) -> Option<Div> {
        let t = self.theme;
        let label = self.page_signal_detail(page, signals, demo_signed_in)?;
        let end = match page {
            SidebarPage::Overview => {
                if signals.overview_waiting > 0 {
                    nav_badge(signals.overview_waiting, t)
                } else {
                    nav_dot(t.c("shell-accent"))
                }
            }
            SidebarPage::Marketplace => {
                if signals.marketplace_attention > 0 {
                    nav_badge(signals.marketplace_attention, t)
                } else {
                    nav_dot(t.c("shell-accent"))
                }
            }
            SidebarPage::Routines => {
                let signal = signals.routine_signal?;
                let running = signals.routine_running_count;
                row()
                    .gap(px(5.))
                    .when(signal == RoutineActivitySignal::Failed, |el| {
                        el.child(icon("Alert02Icon", 14., t.c("danger")))
                    })
                    .when(running > 0, |el| {
                        el.child(render_turn_dots("nav-routines-running", t))
                            .child(rows::badge_text(running))
                    })
                    .when_some(
                        match signal {
                            RoutineActivitySignal::Waiting(n) => Some(nav_badge(n, t)),
                            RoutineActivitySignal::Unread => Some(nav_dot(t.c("shell-faint"))),
                            _ => None,
                        },
                        |el, badge| el.child(badge),
                    )
            }
            SidebarPage::RemoteDesktop => {
                let count = (signals.remote_live_count + signals.remote_paused_count)
                    .max(signals.remote_agent_count);
                let mut end = row().gap(px(5.));
                if signals.remote_agent_count > 0 {
                    end = end.child(render_turn_dots("nav-remote-control", t));
                } else if signals.remote_live_count > 0 {
                    end = end.child(nav_dot(t.c("success")));
                } else {
                    end = end.child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .border_1()
                            .border_color(t.c("shell-muted")),
                    );
                }
                end.child(count.to_string())
            }
            SidebarPage::Usage => div().child(
                self.today_label()
                    .or_else(|| demo_signed_in.then(|| self.demo_today_label()))?,
            ),
            SidebarPage::Artifacts => return None,
        };
        let id = match page {
            SidebarPage::Overview => "sidebar-overview-badge",
            SidebarPage::Marketplace => "sidebar-marketplace-badge",
            SidebarPage::Routines => "sidebar-routines-badge",
            SidebarPage::Usage => "sidebar-usage-badge",
            SidebarPage::RemoteDesktop => "sidebar-remote-badge",
            SidebarPage::Artifacts => return None,
        };
        Some(
            div()
                .ml_auto()
                .flex_shrink_0()
                .text_size(px(12. * t.ui_scale()))
                .text_color(t.c("shell-faint"))
                .child(
                    end.id(id)
                        .role(Role::Status)
                        .aria_label(label.clone())
                        .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx)),
                ),
        )
    }

    pub(super) fn customize_sidebar_item(
        &self,
        page: Option<SidebarPage>,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.render_popup_item(
            "sidebar-customize",
            "SlidersHorizontalIcon",
            self.theme.tr("Customize sidebar…", "自定义侧边栏…"),
            None,
            cx.listener(move |this, _, window, cx| {
                this.close_sidebar_popups(cx);
                this.clear_active_plugin_sidebar_page();
                this.settings
                    .open_section(crate::settings::SectionId::Appearance);
                this.navigate(Page::Settings, window, cx);
                this.flash_setting(page_setting_row_id(page), cx);
            }),
        )
        .into_any_element()
    }

    pub(super) fn render_classic_nav_menu(
        &self,
        target: &ActivityBarMenuTarget,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let page = match target {
            ActivityBarMenuTarget::BuiltinPage(page) => Some(*page),
            _ => None,
        };
        let mut items = Vec::new();
        if let Some(page) = page {
            items.push(
                crate::ui::test_target(div().w_full(), "sidebar-hide-page")
                    .child(self.render_popup_item(
                        "sidebar-hide-page",
                        "ViewOffSlashIcon",
                        self.theme.tr("Hide from sidebar", "从侧边栏隐藏"),
                        None,
                        cx.listener(move |this, _, _, cx| {
                            this.settings.sidebar_pages[page.index()] = false;
                            this.sync_live_settings(cx);
                            this.close_sidebar_popups(cx);
                            cx.notify();
                        }),
                    ))
                    .into_any_element(),
            );
        }
        items.push(self.customize_sidebar_item(page, cx));
        items
    }
}
