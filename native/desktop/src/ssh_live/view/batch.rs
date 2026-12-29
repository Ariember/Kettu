use crate::{
    Workbench,
    settings::controls::{
        card, ghost_btn, inline_select_menu, primary_btn, secondary_btn, segmented_enabled,
        select_trigger,
    },
    ssh_live::{
        Snapshot,
        batch::{AddTab, Csv, LineIssue},
        safe_error_text,
    },
    ui::{Theme, col, row},
};
use gpui::{Context, Div, FontWeight, MouseButton, div, prelude::*, px};
use gpui_component::input::Textarea;

fn line_message(issue: &LineIssue, t: Theme) -> String {
    let why = match issue.code.as_str() {
        "empty" | "nonAscii" | "whitespace" | "invalidChars" | "invalidStart" | "tooLong" => {
            t.setting(&format!("sshServers.aliasError.{}", issue.code))
        }
        "duplicate" => t.tr("Duplicate alias in list.", "列表中存在重复别名。"),
        "port" => t.setting("sshServers.validation.invalidPort"),
        "host" => t.setting("sshServers.validation.invalidHost"),
        "user" => t.setting("sshServers.validation.invalidUsername"),
        _ => t.tr(
            "Use user@host or user@host:port.",
            "请使用 user@host 或 user@host:port。",
        ),
    }
    .replace("{{max}}", "64");
    if t.zh {
        format!("第 {} 行：{why}", issue.line)
    } else {
        format!("Line {}: {why}", issue.line)
    }
}

fn count_label(t: Theme, key: &str, count: usize) -> String {
    let suffix = if count == 1 && !t.zh { "one" } else { "other" };
    t.setting(&format!("sshServers.{key}_{suffix}"))
        .replace("{{count}}", &count.to_string())
}

impl Workbench {
    pub(super) fn render_ssh_add_tabs(
        &self,
        tab: AddTab,
        snap: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let busy = self.live_ssh.busy();
        let mut page = col()
            .gap(px(12.))
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(t.ui + 1.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(t.setting("sshServers.addDialog.title")),
                    )
                    .child(
                        ghost_btn(
                            t,
                            "ssh-close-add",
                            t.tr("Close", "关闭"),
                            cx,
                            |this, _, cx| {
                                if !this.live_ssh.busy() {
                                    this.cancel_ssh_draft_probe(cx);
                                    this.live_ssh.close_add();
                                    this.settings.open_menu = None;
                                    cx.notify();
                                }
                            },
                        )
                        .when(busy, |d| d.opacity(0.5).cursor_default()),
                    ),
            )
            .child(segmented_enabled(
                t,
                "ssh-import-tabs",
                tab,
                &[
                    (AddTab::Manual, t.setting("sshServers.addDialog.tabManual")),
                    (AddTab::Config, t.setting("sshServers.add.tabs.sshConfig")),
                    (AddTab::Csv, t.setting("sshServers.add.tabs.csv")),
                ],
                !busy,
                cx,
                |this, tab, window, cx| this.ssh_add_tab(tab, window, cx),
            ));
        if let Some(csv) = self.live_ssh.csv.as_ref() {
            page = page.child(self.render_csv(csv, snap, cx));
        } else if tab == AddTab::Config && self.live_ssh.import_batch.is_none() {
            // Reading a user's SSH configuration is always a deliberate local action.
            let label = if busy {
                t.setting("sshServers.dialog.discovering")
            } else {
                t.setting("sshServers.actions.import")
            };
            page = page.child(
                card(t, false).p(px(12.)).child(
                    col()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(
                                    t.setting("sshServers.add.descConfig")
                                        .replace("<code>", "")
                                        .replace("</code>", ""),
                                ),
                        )
                        .child(
                            row().child(
                                secondary_btn(
                                    t,
                                    "btn-ssh-scan-config",
                                    label,
                                    Some("Folder01Icon"),
                                    cx,
                                    |this, window, cx| this.discover_ssh_config(window, cx),
                                )
                                .when(busy, |d| d.opacity(0.5).cursor_default()),
                            ),
                        ),
                ),
            );
        }
        page
    }

    fn render_csv(&self, draft: &Csv, snap: &Snapshot, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let menu = "ssh-import-credential";
        let selected = snap
            .credentials
            .iter()
            .position(|c| Some(&c.id) == draft.credential_id.as_ref())
            .map_or(0, |index| index + 1);
        let summaries = snap
            .credentials
            .iter()
            .map(|cred| cred.menu_summary(t, &snap.servers))
            .collect::<Vec<_>>();
        let mut choices = vec![(0, t.setting("sshServers.fields.unboundCredential"), None)];
        choices.extend(
            snap.credentials
                .iter()
                .enumerate()
                .map(|(i, c)| (i + 1, c.name.as_str(), Some(summaries[i].as_str()))),
        );
        let mut page = col()
            .gap(px(10.))
            .text_color(t.c("shell-ink"))
            .text_size(px(t.ui - 1.))
            .child(t.setting("sshServers.dialog.csvHelp"))
            .child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .font_family("JetBrains Mono")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Textarea::new(&draft.input)
                            .appearance(false)
                            .bordered(false)
                            .text_size(px(12.))
                            .min_h(px(90.))
                            .w_full(),
                    ),
            )
            .child(t.setting("sshServers.dialog.csvBindCredential"))
            .child(row().child(select_trigger(
                t,
                menu,
                self.settings.open_menu,
                None,
                choices[selected].1,
                cx,
            )));
        if self.settings.open_menu == Some(menu) {
            let ids: Vec<_> = snap.credentials.iter().map(|c| c.id.clone()).collect();
            page = page.child(inline_select_menu(
                t,
                menu,
                selected,
                &choices,
                cx,
                move |this, index, _, cx| {
                    if let Some(draft) = &mut this.live_ssh.csv {
                        draft.credential_id =
                            index.checked_sub(1).and_then(|i| ids.get(i).cloned());
                        cx.notify();
                    }
                },
            ));
        }
        if let Some(error) = draft.failure.as_deref() {
            page = page.child(
                div()
                    .text_color(t.c("danger"))
                    .child(if error == "batch_size" {
                        t.tr(
                            "Use plain text up to 64 KB.",
                            "请粘贴不超过 64 KB 的纯文本。",
                        )
                    } else {
                        safe_error_text(error, t)
                    }),
            );
        }
        let mut submit = t.setting("sshServers.add.submitNone").to_owned();
        let mut enabled = false;
        if let Some(preview) = &draft.preview {
            if !preview.errors.is_empty() {
                page = page.child(
                    col().gap(px(4.)).text_color(t.c("danger")).children(
                        preview
                            .errors
                            .iter()
                            .take(4)
                            .map(|err| div().child(line_message(err, t))),
                    ),
                );
            }
            if preview.skipped > 0 {
                page = page.child(div().text_color(t.c("shell-muted")).child(format!(
                    "{} · {}",
                    t.setting("sshServers.dialog.alreadyAdded"),
                    preview.skipped
                )));
            }
            if preview.current(snap.revision) {
                page = page.child(div().text_color(t.c("success")).child(count_label(
                    t,
                    "dialog.csvReady",
                    preview.ready,
                )));
                submit = count_label(t, "add.submitCount", preview.ready);
                enabled = !self.live_ssh.busy();
            }
        }
        page.child(
            row().justify_end().child(
                primary_btn(t, "ssh-add-csv", &submit, None, cx, |this, _, cx| {
                    this.submit_ssh_csv(cx)
                })
                .when(!enabled, |d| d.opacity(0.5).cursor_default()),
            ),
        )
    }
}
