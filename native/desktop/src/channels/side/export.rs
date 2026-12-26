//! Export the same bounded, redacted history shown by the side pane.
use super::{SideAgentsRow, side_agent_label};
use crate::{
    Page, Pane, Workbench,
    export::{
        MarkdownHeader, append_block, assistant_markdown, attachment_line, message_markdown,
        one_line,
    },
    sidechat::{Chat, SideImage, Status},
    ui::Theme,
};
use gpui::Context;

struct Question {
    text: String,
    quote: Option<String>,
    images: Vec<String>,
}

impl Question {
    fn snapshot(text: &str, quote: Option<&str>, images: &[SideImage], t: Theme) -> Self {
        Self {
            text: text.to_owned(),
            quote: quote.map(str::to_owned),
            images: images
                .iter()
                .enumerate()
                .map(|(index, image)| {
                    if image.name.trim().is_empty() {
                        format!("{} {}", t.tr("Image", "图片"), index + 1)
                    } else {
                        image.name.clone()
                    }
                })
                .collect(),
        }
    }

    fn append(&self, out: &mut String, t: Theme) {
        append_block(out, t.tr("## You", "## 你"));
        if let Some(quote) = &self.quote {
            let quoted = message_markdown(quote)
                .lines()
                .map(|line| {
                    if line.is_empty() {
                        ">".to_owned()
                    } else {
                        format!("> {line}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            append_block(out, &quoted);
        }
        append_block(out, &message_markdown(&self.text));
        append_block(out, &attachment_line(&self.images, t));
    }
}

struct Turn {
    questions: Vec<Question>,
    agent: String,
    model: Option<String>,
    status: Status,
    answer: String,
}

struct SideTranscript {
    title: String,
    parent: String,
    project: String,
    omitted: bool,
    turns: Vec<Turn>,
}

impl SideTranscript {
    fn snapshot(
        chat: &Chat,
        parent: &str,
        project: &str,
        own_agent: &str,
        agents: Option<&SideAgentsRow>,
        t: Theme,
    ) -> Option<Self> {
        if chat.entries.is_empty() {
            return None;
        }
        let turns = chat
            .entries
            .iter()
            .map(|entry| {
                let mut questions = Vec::with_capacity(1 + entry.steers.len());
                questions.push(Question::snapshot(
                    &entry.question,
                    entry.quote.as_deref(),
                    &entry.images,
                    t,
                ));
                for steer in &entry.steers {
                    questions.push(Question::snapshot(
                        &steer.question,
                        steer.quote.as_deref(),
                        &steer.images,
                        t,
                    ));
                }
                Turn {
                    questions,
                    agent: entry
                        .agent_id
                        .as_deref()
                        .map(|id| side_agent_label(id, agents))
                        .unwrap_or_else(|| own_agent.to_owned()),
                    model: entry.model.clone(),
                    status: entry.status,
                    answer: entry.answer.clone(),
                }
            })
            .collect();
        Some(Self {
            title: format!("{} — {parent}", t.tr("Side chat", "侧聊")),
            parent: parent.to_owned(),
            project: project.to_owned(),
            omitted: chat.omitted > 0,
            turns,
        })
    }

    fn markdown(&self, t: Theme) -> String {
        let mut agents = Vec::new();
        for turn in &self.turns {
            if !agents.contains(&turn.agent.as_str()) {
                agents.push(turn.agent.as_str());
            }
        }
        let model = self
            .turns
            .first()
            .and_then(|turn| turn.model.as_deref())
            .filter(|model| {
                self.turns
                    .iter()
                    .all(|turn| turn.model.as_deref() == Some(*model))
            })
            .unwrap_or_default();
        let mut out = MarkdownHeader {
            title: &self.title,
            agent: &agents.join(", "),
            model,
            project: &self.project,
            side_from: Some(&self.parent),
            // Side snapshots expose elapsed time only.
            started_at: None,
        }
        .render(t);
        if self.omitted {
            append_block(
                &mut out,
                t.tr(
                    "> Only the visible side chat is included.",
                    "> 仅包含已显示的侧聊。",
                ),
            );
        }
        for turn in &self.turns {
            for question in &turn.questions {
                question.append(&mut out, t);
            }
            append_block(&mut out, &format!("## {}", one_line(&turn.agent)));
            let answer = assistant_markdown(&turn.answer);
            append_block(&mut out, &answer);
            let status = match turn.status {
                Status::Failed => t.tr("Failed", "失败"),
                Status::Stopped => t.tr("(Stopped)", "（已停止）"),
                Status::Answering if answer.is_empty() => t.tr("Answering…", "正在回答…"),
                Status::Answered if answer.is_empty() => {
                    t.tr("The agent returned nothing.", "智能体没有返回内容。")
                }
                _ => continue,
            };
            append_block(&mut out, status);
        }
        out.push('\n');
        out
    }
}

impl Workbench {
    pub(super) fn export_side_chat(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.active != id
            || self.page != Page::Chat
            || self.pane != Some(Pane::SideChat)
            || !self.uses_host_side(id)
        {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let t = self.theme;
        let (_, own_agent, _) = self.session_agent_model(id);
        let Some(data) = SideTranscript::snapshot(
            &session.side_chat.chat,
            &session.title,
            if session.live.is_scratch() {
                ""
            } else {
                &session.project
            },
            &own_agent,
            self.sideagents_row(id),
            t,
        ) else {
            return;
        };
        self.save_markdown_export(data.title.clone(), move || data.markdown(t), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::tests::test_theme;
    use serde_json::json;

    #[test]
    fn exports_only_delivered_questions_quotes_image_names_and_visible_answers() {
        let chat: Chat = serde_json::from_value(json!({
            "route": "codex",
            "entries": [{
                "id": "first", "question": "What changed?", "quote": "one\r\n\r\ntwo",
                "images": [{ "id": "img", "name": "shot.png", "mimeType": "image/png", "size": 12,
                             "thumb": "private-thumb", "blob": "private-blob" }],
                "steers": [{ "id": "steer", "question": "Include tests" }],
                "status": "answered", "answer": "<thinking>private-thought</thinking>\nDone",
                "model": "recorded"
            }, {
                "id": "second", "question": "Next?", "agentId": "other",
                "status": "stopped", "answer": "Partial", "model": "recorded"
            }],
            "queue": [{ "id": "queued", "question": "private-queued" }],
            "omitted": 1
        }))
        .unwrap();
        let t = test_theme(false);
        let text = SideTranscript::snapshot(&chat, "Parent", "Project", "Codex", None, t)
            .unwrap()
            .markdown(t);
        assert!(text.starts_with("# Side chat — Parent\n\n- Side chat from: Parent"));
        assert!(text.contains("- Agent: Codex, other\n- Model: recorded\n- Project: Project"));
        assert!(text.contains("Only the visible side chat"));
        assert!(
            text.contains("## You\n\n> one\n>\n> two\n\nWhat changed?\n\nAttachments: `shot.png`")
        );
        assert!(text.contains("## You\n\nInclude tests\n\n## Codex\n\nDone\n\n## You\n\nNext?"));
        assert!(text.ends_with("## other\n\nPartial\n\n(Stopped)\n"));
        assert!(!text.contains("private-"));
    }

    #[test]
    fn mixed_or_missing_models_do_not_inherit_configuration_or_fake_an_answer() {
        let t = test_theme(true);
        let snapshot = |chat: &Chat| SideTranscript::snapshot(chat, "测试", "", "Codex", None, t);
        assert!(snapshot(&Chat::default()).is_none());
        let mut chat: Chat = serde_json::from_value(json!({
            "route": "hidden",
            "entries": [
                { "id":"a", "question":"a", "status":"failed", "answer":"", "model":"one" },
                { "id":"b", "question":"b", "status":"answering", "answer":"<thinking>private", "model":"two" },
                { "id":"c", "question":"c", "status":"answered", "answer":"", "model":"one" }
            ],
            "queue": [], "omitted": 0
        })).unwrap();
        for second in [Some("two".to_owned()), None] {
            chat.entries[1].model = second;
            let text = snapshot(&chat).unwrap().markdown(t);
            assert!(
                !text.contains("模型：") && !text.contains("项目：") && !text.contains("private")
            );
            assert!(text.contains("## Codex\n\n失败"));
            assert!(text.contains("## Codex\n\n正在回答…"));
            assert!(text.ends_with("## Codex\n\n智能体没有返回内容。\n"));
        }
    }
}
