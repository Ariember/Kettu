//! Ordered model labels for the composer and model picker. The hover text
//! keeps the full identity even when the user hides a part on the button.
use crate::{
    host::live::ModelOrigin,
    settings::{ModelLine, ModelLinePart as Part},
    ui::{Theme, row},
};
use gpui::{Div, FontWeight, div, prelude::*, px};

pub(super) fn effort_label(name: &str, translated: bool) -> &str {
    if !translated {
        return name;
    }
    match name.to_ascii_lowercase().as_str() {
        "none" => "无",
        "minimal" => "最低",
        "low" => "低",
        "medium" => "中",
        "high" => "高",
        "xhigh" | "extra high" => "超高",
        "max" | "maximum" => "最高",
        "auto" => "自动",
        _ => name,
    }
}

fn stripped<'a>(name: &'a str, origin: Option<&ModelOrigin>) -> &'a str {
    origin
        .and_then(|origin| name.strip_prefix(&origin.source))
        .and_then(|suffix| suffix.strip_prefix(" · "))
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
}

pub(super) fn whole(name: &str, effort: Option<&str>, origin: Option<&ModelOrigin>) -> String {
    let name = stripped(name, origin);
    let mut text = name.to_owned();
    if let Some(effort) = effort.filter(|level| !level.is_empty()) {
        text.push(' ');
        text.push_str(effort);
    }
    if let Some(origin) = origin {
        for word in [&origin.source, &origin.upstream] {
            if !word.is_empty() && word != name {
                text.push_str(" · ");
                text.push_str(word);
            }
        }
    }
    text
}

fn words(
    line: &ModelLine,
    name: &str,
    effort: Option<&str>,
    origin: Option<&ModelOrigin>,
) -> Vec<(Part, String)> {
    let name = stripped(name, origin);
    line.shown_parts()
        .filter_map(|part| {
            let text = match part {
                Part::Model => name.to_owned(),
                Part::Effort => effort?.to_owned(),
                Part::Source => {
                    let origin = origin?;
                    let upstream = if origin.upstream == name {
                        ""
                    } else {
                        &origin.upstream
                    };
                    line.source_text(&origin.source, upstream)
                }
            };
            (!text.is_empty()).then_some((part, text))
        })
        .collect()
}

pub(super) fn label(line: &ModelLine, name: &str, origin: Option<&ModelOrigin>) -> String {
    words(line, name, None, origin)
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) struct Trigger<'a> {
    pub name: &'a str,
    pub effort: Option<&'a str>,
    pub origin: Option<&'a ModelOrigin>,
    pub intense: bool,
    pub open: bool,
    pub muted: bool,
}

impl Trigger<'_> {
    pub fn render(&self, line: &ModelLine, width: f32, t: Theme) -> Div {
        let mut result = row().min_w_0().gap(px(4.)).overflow_hidden();
        for (i, (part, text)) in words(line, self.name, self.effort, self.origin)
            .into_iter()
            .enumerate()
        {
            let item = div().min_w_0().truncate();
            let item = match part {
                Part::Model => item
                    .text_color(if self.open {
                        t.c("composer-ink")
                    } else if self.muted {
                        t.c("composer-muted")
                    } else {
                        t.c("text-secondary")
                    })
                    .group_hover("composer-model-btn", |s| s.text_color(t.c("composer-ink")))
                    .child(text),
                Part::Effort => crate::ui::test_target(item, "composer-model-effort")
                    .max_w(px(width * 0.18))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(if self.intense {
                        t.c("composer-ultra-text")
                    } else {
                        t.c("composer-muted")
                    })
                    .child(text),
                Part::Source => item
                    .max_w(px(width * 0.26))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(t.c("composer-muted"))
                    .child(if i == 0 { text } else { format!("· {text}") }),
            };
            result = result.child(item);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ModelLineSource;

    #[test]
    fn provider_session_without_an_alias_shows_the_model_path_once() {
        let origin = ModelOrigin {
            source: "Relay".into(),
            upstream: "codex/astra".into(),
        };
        let name = origin.upstream.as_str();
        let mut line = ModelLine::default();
        assert_eq!(label(&line, name, Some(&origin)), "codex/astra · Relay");
        line.source = ModelLineSource::Full;
        assert_eq!(label(&line, name, Some(&origin)), "codex/astra · Relay");
        assert_eq!(
            whole(name, Some("High"), Some(&origin)),
            "codex/astra High · Relay"
        );
    }

    #[test]
    fn provider_labels_follow_order_and_visibility_but_hover_keeps_both_names() {
        let origin = ModelOrigin {
            source: "Relay".into(),
            upstream: "Cluster".into(),
        };
        let mut line = ModelLine::default();
        let name = "Relay · Main";
        assert_eq!(label(&line, name, Some(&origin)), "Main · Cluster");
        line.order = [Part::Source, Part::Effort, Part::Model];
        line.source = ModelLineSource::Full;
        assert_eq!(label(&line, name, Some(&origin)), "Relay · Cluster · Main");
        line.hidden = vec![Part::Source, Part::Effort];
        assert_eq!(
            words(&line, name, Some("High"), Some(&origin)),
            vec![(Part::Model, "Main".into())]
        );
        assert_eq!(
            whole(name, Some("High"), Some(&origin)),
            "Main High · Relay · Cluster"
        );
        assert_eq!(effort_label("High", true), "高");
        assert_eq!(effort_label("custom", true), "custom");
    }
}
