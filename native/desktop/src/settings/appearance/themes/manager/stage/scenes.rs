use super::*;

impl Stage<'_> {
    pub(super) fn session(&self, body: Div) -> Div {
        let bubble = div()
            .self_end()
            .max_w(relative(0.82))
            .px(self.length("message-user-padding-x", 14.))
            .py(self.length("message-user-padding-y", 8.))
            .rounded(self.length("message-user-radius", 12.))
            .border(self.length("message-user-border-width", 0.))
            .border_color(self.tinted("message-user-border", "border-subtle"))
            .bg(self.tinted("message-user-bg", "bg-hover"))
            .text_color(self.tinted("message-user-fg", "text-primary"))
            .font_family(self.face("prose"))
            .line_height(px(11.5 * self.metric("line-height-prose-user", 1.55)))
            .child(self.text("userMsg"));
        let sample = row()
            .gap(px(8.))
            .flex_wrap()
            .child(
                div()
                    .py(px(2.))
                    .px(px(6.))
                    .rounded(self.length("radius-sm", 4.))
                    .text_size(px(10.5))
                    .font_family(self.face("code"))
                    .bg(self.color("bg-code-inline"))
                    .text_color(self.color("code-inline"))
                    .child("pnpm test:unit"),
            )
            .child(
                div()
                    .text_color(self.color("link"))
                    .underline()
                    .child("theme.json"),
            );
        let mut agents = row().flex_wrap().gap(px(5.));
        for (title, id, fg, bg) in [
            ("Done", "done", "success", "success-tint"),
            ("Stopped", "stopped", "text-tertiary", "bg-subtle"),
            ("Failed", "failed", "danger", "danger-tint"),
        ] {
            agents = agents.child(
                div()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(self.length("subagent-radius", 10.))
                    .border(px(0.5))
                    .border_color(self.tinted("subagent-border", "border-subtle"))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.tinted(&format!("subagent-{id}"), fg))
                    .bg(self.tinted(&format!("subagent-{id}-bg"), bg))
                    .child(title),
            );
        }
        let answer = col()
            .min_w_0()
            .gap(px(6.))
            .px(self.length("message-agent-padding-x", 0.))
            .py(self.length("message-agent-padding-y", 0.))
            .rounded(self.length("message-agent-radius", 0.))
            .border(self.length("message-agent-border-width", 0.))
            .border_color(self.color("message-agent-border"))
            .bg(self.color("message-agent-bg"))
            .text_color(self.tinted("message-agent-fg", "text-primary"))
            .font_family(self.face("prose"))
            .line_height(px(11.5 * self.metric("line-height-prose", 1.65)))
            .child(
                div()
                    .font_family(self.face("heading"))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.text("assistantMsg")),
            )
            .child(sample)
            .child(agents);
        let radius = self.metric("composer-radius", 16.);
        let composer = col()
            .relative()
            .overflow_hidden()
            .mt_auto()
            .rounded(px(radius))
            .bg(self.tinted("composer-bg", "bg-surface"))
            .border(self.length("composer-border-width", 0.5))
            .border_color(self.tinted("composer-border", "border-subtle"))
            .children(self.background("composer", radius))
            .child(
                row()
                    .relative()
                    .pl(px(11.))
                    .pr(px(8.))
                    .py(px(7.))
                    .gap(px(5.))
                    .justify_between()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(self.color("text-placeholder"))
                            .child(self.text("askPlaceholder")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .size(px(20.))
                            .rounded_full()
                            .bg(self.tinted("composer-send-bg", "primary-from")),
                    ),
            );
        body.child(bubble).child(answer).child(composer)
    }

    pub(super) fn files(&self, body: Div) -> Div {
        let tab = |name: &'static str, active: bool| {
            row()
                .min_w_0()
                .px(px(9.))
                .h(self.length("tab-height", 28.))
                .rounded(self.length("tab-radius", 8.))
                .text_size(px(11.))
                .text_color(self.tinted("tab-fg", "text-secondary"))
                .when(!active, |el| {
                    el.when_some(self.variant.colors.get("tab-bg"), |el, color| {
                        el.bg(rgba(*color))
                    })
                })
                .when(active, |el| {
                    el.bg(self.tinted("tab-active-bg", "bg-app"))
                        .text_color(self.tinted("tab-active-fg", "text-primary"))
                        .font_weight(FontWeight::MEDIUM)
                })
                .child(div().truncate().child(name))
        };
        let top = row()
            .gap(px(6.))
            .min_w_0()
            .child(tab("theme.json", true))
            .child(tab("theme.css", false))
            .when_some(self.variant.code.clone(), |line, code| {
                line.child(
                    div()
                        .ml_auto()
                        .py(px(2.))
                        .px(px(6.))
                        .rounded(px(6.))
                        .bg(self.color("bg-subtle"))
                        .text_color(self.color("text-tertiary"))
                        .font_family(self.face("code"))
                        .text_size(px(10.))
                        .truncate()
                        .child(code),
                )
            });
        let line = |key: &'static str, value: String, color: &str, comma: bool| {
            row()
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .text_color(self.color("syntax-keyword"))
                        .child(key),
                )
                .child(": ")
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(self.color(color))
                        .child(value),
                )
                .when(comma, |el| el.child(","))
        };
        let code = col()
            .rounded(self.length("code-block-radius", 9.6))
            .overflow_hidden()
            .border(self.length("code-block-border-width", 0.5))
            .border_color(self.tinted("code-block-border", "border-subtle"))
            .bg(self.color("bg-code-block"))
            .font_family(self.face("code"))
            .child(
                row()
                    .px(px(10.))
                    .h(self.length("code-block-header-height", 28.))
                    .justify_between()
                    .text_size(px(10.5))
                    .bg(self.tinted("code-block-header-bg", "bg-subtle"))
                    .text_color(self.tinted("code-block-header-fg", "text-secondary"))
                    .child("theme.json")
                    .child("JSON"),
            )
            .child(
                col()
                    .py(px(8.))
                    .px(px(10.))
                    .text_size(px(11.))
                    .line_height(px(11. * self.metric("line-height-code", 1.65)))
                    .child(line("\"kettuTheme\"", "2".into(), "syntax-number", true))
                    .child(line(
                        "\"name\"",
                        format!("\"{}\"", self.package.manifest.name),
                        "syntax-string",
                        false,
                    ))
                    .child(
                        div()
                            .truncate()
                            .text_color(self.color("syntax-comment"))
                            .child("// Live syntax tokens"),
                    ),
            );
        let cursor = div().flex_none().bg(self.color("terminal-cursor"));
        let cursor = match self.variant.cursor.as_deref() {
            Some("block") => cursor.w(px(7.)).h(px(13.)),
            Some("underline") => cursor.w(px(8.)).h(px(2.)).self_end().mb(px(1.)),
            _ => cursor.w(px(2.)).h(px(13.)),
        };
        let terminal = row()
            .mt_auto()
            .gap(px(4.))
            .py(px(7.))
            .px(px(10.))
            .rounded(self.length("radius-md", 6.))
            .bg(self.color("terminal-background"))
            .text_color(self.color("terminal-foreground"))
            .font_family(self.face("code"))
            .text_size(px(11.))
            .child(div().truncate().child("$ pnpm test"))
            .child(cursor);
        body.child(top).child(code).child(terminal)
    }

    pub(super) fn settings(&self, body: Div) -> Div {
        let item = |label: &str, sub: &str| {
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(10.))
                .py(px(10.))
                .px(px(12.))
                .child(
                    col()
                        .min_w(px(80.))
                        .flex_1()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(self.text(label)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(self.color("text-secondary"))
                                .child(self.text(sub)),
                        ),
                )
        };
        let height = self.metric("switch-height", 20.);
        let switch = row()
            .w(self.length("switch-width", 32.))
            .h(px(height))
            .p(px(2.))
            .justify_end()
            .rounded(self.length("switch-radius", 6.))
            .bg(self.color("switch-on"))
            .child(
                div()
                    .size(px((height - 4.).max(0.)))
                    .rounded(self.length("switch-thumb-radius", 4.5))
                    .bg(self.color("switch-thumb")),
            );
        let button = |label: &'static str, primary: bool| {
            div()
                .py(px(4.))
                .px(px(if primary { 10. } else { 9. }))
                .rounded(self.length("button-radius", 9.6))
                .font_weight(FontWeight::MEDIUM)
                .bg(if primary {
                    self.color("primary-to")
                } else {
                    self.tinted("button-secondary-bg", "bg-subtle")
                })
                .text_color(if primary {
                    self.color("primary-foreground")
                } else {
                    self.tinted("button-secondary-fg", "text-primary")
                })
                .child(label)
        };
        let actions = row()
            .flex_wrap()
            .gap(px(6.))
            .child(button("Reset", false))
            .child(button(self.text("apply"), true));
        body.child(
            col()
                .rounded(self.length("radius-card", 12.))
                .bg(self.color("bg-surface"))
                .border(self.length("border-width", 1.))
                .border_color(self.color("border-subtle"))
                .overflow_hidden()
                .child(item("appearance", "appearanceSub").child(switch))
                .child(
                    item("accent", "accentSub")
                        .border_t(self.length("hairline", 1.))
                        .border_color(self.color("border-subtle"))
                        .child(actions),
                ),
        )
    }
}
