//! Local Markdown export follows features/session/conversation-markdown.ts.
//! Export the loaded snapshot only when it contains the full thread. Omit
//! tool output, private reasoning, draft text and unsent queue entries.
mod markdown;
mod plugins;
pub(crate) mod reply_cards;

pub(crate) use markdown::{
    append_block, assistant_markdown, attachment_line, code_span, message_markdown, one_line,
};
pub(crate) use plugins::{ArtifactSourceFetch, State, plugin_export_icon_glyph};

use crate::{
    Message, Session, Workbench,
    composer::contains_secret_like,
    host::{OlderPageState, live},
    session::ToolInfo,
    thread::{format_full_time, transcript_tool_label},
    ui::Theme,
};
use gpui::{Context, Window};
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
    sync::Arc,
};

enum Entry {
    User(String),
    Reply(String),
    Step(String, Option<Arc<ToolInfo>>),
}

impl Entry {
    fn from_message(message: &Message, t: Theme) -> Option<Self> {
        match message {
            Message::User(text) => Some(Self::User(text.clone())),
            Message::Assistant(text) => Some(Self::Reply(text.clone())),
            Message::Tool { title, info, .. } => {
                if info.is_none() && (title == "Plan" || title.starts_with("Compaction (")) {
                    return None;
                }
                if let Some(review) = info.as_ref().and_then(|metadata| metadata.review.as_ref()) {
                    return match review.kind {
                        crate::review_live::ReviewKind::Decision => {
                            Some(Self::Reply(title.clone()))
                        }
                        crate::review_live::ReviewKind::RemoteDelegation => {
                            Some(Self::Step(title.clone(), None))
                        }
                        _ => None,
                    };
                }
                Some(Self::Step(title.clone(), info.clone()))
            }
            Message::Permission { title, .. } => Some(Self::Step(title.clone(), None)),
            Message::Marker { .. } | Message::Subagent { .. } => None,
            Message::Deck => Some(Self::Step(
                t.tr("Q4 Retention Deck", "第四季度留存率演示文稿").into(),
                None,
            )),
        }
    }
}

fn step_label(title: &str, info: Option<&ToolInfo>, t: Theme) -> Option<String> {
    let (verb, target) = transcript_tool_label(title, info, t)?;
    let mut label = if contains_secret_like(&verb) {
        t.tr("Tool", "工具").to_owned()
    } else {
        one_line(&verb)
    };
    let target = target
        .as_deref()
        .filter(|s| !s.trim().is_empty() && !contains_secret_like(s));
    // A shell label can include positional secrets even without recognizable flags.
    let target = if info.is_some_and(|info| info.kind == "execute") {
        target
            .and_then(|command| command.split_whitespace().next())
            .filter(|word| {
                word.bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
            })
    } else {
        target
    };
    if let Some(target) = target {
        label.push(' ');
        label.push_str(&code_span(&one_line(target)));
    }
    match info.map(|info| info.status.as_str()) {
        Some("failed") => label.push_str(t.tr(" (Failed)", " (失败)")),
        Some("cancelled") => label.push_str(t.tr(" (Cancelled)", " (已取消)")),
        _ => (),
    }
    Some(label)
}

pub(super) struct Transcript {
    pub(super) title: String,
    agent: String,
    model: String,
    project: String,
    started_at: Option<i64>,
    entries: Vec<Entry>,
}

pub(crate) struct MarkdownHeader<'a> {
    pub title: &'a str,
    pub agent: &'a str,
    pub model: &'a str,
    pub project: &'a str,
    pub side_from: Option<&'a str>,
    pub started_at: Option<i64>,
}

impl MarkdownHeader<'_> {
    pub(crate) fn render(&self, t: Theme) -> String {
        let mut text = format!("# {}\n", one_line(self.title));
        let mut fact = |label: &str, value: &str| {
            if !value.trim().is_empty() {
                text.push_str("\n- ");
                text.push_str(label);
                text.push_str(&value.trim().replace("\r\n", " ").replace(['\r', '\n'], " "));
            }
        };
        if let Some(parent) = self.side_from {
            fact(t.tr("Side chat from: ", "所属会话："), parent);
        }
        fact(t.tr("Agent: ", "智能体："), self.agent);
        fact(t.tr("Model: ", "模型："), self.model);
        fact(t.tr("Project: ", "项目："), self.project);
        if let Some(ms) = self.started_at {
            fact(t.tr("Started: ", "开始时间："), &format_full_time(ms, t.zh));
        }
        fact(
            t.tr("Exported: ", "导出时间："),
            &format_full_time(crate::routines_live::now_ms(), t.zh),
        );
        text.push_str("\n\n---");
        text
    }
}

fn suggested_name(title: &str) -> String {
    format!("{}.md", suggested_name_stem(title))
}

pub(crate) fn suggested_name_stem(title: &str) -> String {
    let clean: String = title
        .chars()
        .take(76)
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
        .collect();
    let stem = clean.trim_matches(['.', ' ']);
    let reserved = matches!(
        stem.split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase()
            .as_str(),
        "CON"
            | "AUX"
            | "NUL"
            | "PRN"
            | "CLOCK$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if stem.is_empty() || reserved {
        "Kettu".into()
    } else {
        stem.to_owned()
    }
}

impl Transcript {
    pub(super) fn markdown(&self, t: Theme) -> String {
        let mut text = MarkdownHeader {
            title: &self.title,
            agent: &self.agent,
            model: &self.model,
            project: &self.project,
            side_from: None,
            started_at: self.started_at,
        }
        .render(t);
        let agent = one_line(&self.agent);
        let mut reply = false;
        let mut step = false;
        for entry in &self.entries {
            let body = match entry {
                Entry::User(body) => {
                    text.push_str(t.tr("\n\n## You", "\n\n## 你"));
                    append_block(&mut text, &message_markdown(body));
                    reply = false;
                    step = false;
                    continue;
                }
                Entry::Reply(body) => assistant_markdown(body),
                Entry::Step(title, info) => {
                    let Some(label) = step_label(title, info.as_deref(), t) else {
                        continue;
                    };
                    label
                }
            };
            if body.is_empty() {
                continue;
            }
            if !reply {
                text.push_str("\n\n## ");
                text.push_str(&agent);
                reply = true;
            }
            if matches!(entry, Entry::Step(..)) {
                text.push_str(if step { "\n- " } else { "\n\n- " });
                text.push_str(&body);
                step = true;
            } else {
                append_block(&mut text, &body);
                step = false;
            }
        }
        text.push('\n');
        text
    }
}

// The picker does not reserve a name. Publish only after all bytes are durable
// and never replace a file that appeared while the export was running.
fn publish_new(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".kettu-export-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Match File::create_new and let the user's umask restrict the mode.
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut tmp = builder.tempfile_in(parent)?;
    write(tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn save_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish_new(path, |file| file.write_all(bytes))
}

pub(crate) fn save(path: &Path, text: &str) -> io::Result<()> {
    save_bytes(path, text.as_bytes())
}

fn export_connection_required(t: Theme) -> &'static str {
    t.tr(
        "Connect to the host before exporting.",
        "请先连接主机再导出。",
    )
}

fn live_export_blocker(session: &Session, connected: bool, t: Theme) -> Option<&'static str> {
    if !connected {
        return Some(export_connection_required(t));
    }
    if session.archived {
        return Some(t.tr(
            "Unarchive this session before exporting.",
            "请先取消归档再导出。",
        ));
    }
    if session.live.is_unlisted() {
        return Some(live::label("not_found", t));
    }
    if let Some(error) = session.live.error.as_deref() {
        return Some(live::label(error, t));
    }
    // Detaching clears the paging cursor but can leave the old messages in memory.
    (!session.live.current()).then_some(t.tr(
        "Open this session and wait for it to load before exporting.",
        "请打开此会话，等待加载完成后再导出。",
    ))
}

fn history_export_blocker(page: &OlderPageState, t: Theme) -> &'static str {
    if page.loading {
        t.tr("Loading earlier messages…", "正在加载更早的消息…")
    } else if page.error.is_some() {
        t.tr(
            "Retry loading earlier messages before exporting.",
            "请重试加载更早的消息后再导出。",
        )
    } else {
        t.tr(
            "Load earlier messages before exporting.",
            "请先加载更早的消息再导出。",
        )
    }
}

impl Workbench {
    pub(crate) fn conversation_export_blocker(&self, id: usize) -> Option<&'static str> {
        if self.live.is_some()
            && let Some(reason) =
                live_export_blocker(self.sessions.get(id)?, self.services_ready(), self.theme)
        {
            return Some(reason);
        }
        let host = self.host.as_ref()?;
        host.has_more(id)
            .then(|| history_export_blocker(&host.page_state(id), self.theme))
    }

    pub(super) fn build_conversation_transcript(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> Option<Transcript> {
        let t = self.theme;
        if let Some(reason) = self.conversation_export_blocker(id) {
            self.notice(reason, cx);
            return None;
        }
        let session = self.sessions.get(id)?;
        let (_, agent, model) = self.session_agent_model(id);
        let entries = session
            .messages
            .iter()
            .filter_map(|message| Entry::from_message(message, t))
            .collect();
        Some(Transcript {
            title: session.title.clone(),
            agent,
            model,
            project: if session.live.is_scratch() {
                String::new()
            } else {
                session.project.clone()
            },
            started_at: session
                .started_at
                .map(|at| (at.unix_timestamp_nanos() / 1_000_000) as i64),
            entries,
        })
    }

    pub(crate) fn export_conversation(
        &mut self,
        id: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let Some(data) = self.build_conversation_transcript(id, cx) else {
            return;
        };
        self.save_markdown_export(data.title.clone(), move || data.markdown(t), cx);
    }

    pub(crate) fn save_markdown_export(
        &mut self,
        title: String,
        markdown: impl FnOnce() -> String + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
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
        let dialog = cx.prompt_for_new_path(&home, Some(&suggested_name(&title)));
        cx.spawn(async move |this, cx| {
            let result = match dialog.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move { save(&path, &markdown()) })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(io::Error::other("File dialog unavailable")),
            };
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => app.notice(format!("{}“{title}”", t.tr("Exported ", "已导出")), cx),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => app.notice(
                    t.tr(
                        "Choose a new filename. The existing file was left unchanged.",
                        "请另存为新文件，已有文件未更改。",
                    ),
                    cx,
                ),
                Err(_) => app.notice(
                    t.tr("Could not export the conversation.", "导出对话失败。"),
                    cx,
                ),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn detached_conversations_cannot_export_stale_messages() {
        let t = theme(false);
        let mut session = Session::blank("/project".into(), t);
        session.live.bind_test_hierarchy("saved", None, false);
        session
            .messages
            .push(Message::Assistant("old snapshot".into()));
        assert_eq!(
            live_export_blocker(&session, true, t),
            Some("Open this session and wait for it to load before exporting.")
        );
        assert_eq!(
            live_export_blocker(&session, false, theme(true)),
            Some("请先连接主机再导出。")
        );
        session.live.error = Some("snapshot_failed".into());
        assert_eq!(
            live_export_blocker(&session, true, t),
            Some("Could not sync this conversation. Reopen it to continue.")
        );
        session.archived = true;
        assert_eq!(
            live_export_blocker(&session, true, t),
            Some("Unarchive this session before exporting.")
        );
    }

    #[test]
    fn incomplete_history_explains_loading_and_retry_states() {
        let t = theme(false);
        let mut page = OlderPageState {
            has_more: true,
            ..Default::default()
        };
        assert_eq!(
            history_export_blocker(&page, t),
            "Load earlier messages before exporting."
        );
        page.loading = true;
        assert_eq!(
            history_export_blocker(&page, t),
            "Loading earlier messages…"
        );
        page.loading = false;
        page.error = Some("page_failed".into());
        assert_eq!(
            history_export_blocker(&page, t),
            "Retry loading earlier messages before exporting."
        );
    }

    #[test]
    fn groups_steps_and_keeps_markdown_and_turn_boundaries() {
        let t = theme(true);
        let snapshot = Transcript {
            title: "Review\r\n# A".into(),
            agent: "Fake".into(),
            model: String::new(),
            project: String::new(),
            started_at: None,
            entries: vec![
                Entry::User("一".into()),
                Entry::Step("Read\nfile".into(), None),
                Entry::Step("Check".into(), None),
                Entry::Reply("**好**\n\n2".into()),
                Entry::User("二".into()),
            ],
        };
        let text = snapshot.markdown(t);
        let exported = text
            .lines()
            .find_map(|line| line.strip_prefix("- 导出时间："))
            .unwrap();
        assert!(!exported.is_empty());
        assert_eq!(
            text,
            format!(
                "# Review # A\n\n- 智能体：Fake\n- 导出时间：{exported}\n\n---\n\n## 你\n\n一\n\n## Fake\n\n- Read file\n- Check\n\n**好**\n\n2\n\n## 你\n\n二\n"
            )
        );
    }

    #[test]
    fn header_keeps_recorded_times_and_skips_missing_facts() {
        let t = theme(false);
        let start = 1_700_000_000_000;
        let mut header = MarkdownHeader {
            title: "Notes",
            agent: "Agent",
            model: "Base",
            project: "A  B",
            side_from: Some("Parent\r\nthread"),
            started_at: Some(start),
        };
        let rendered = header.render(t);
        assert!(rendered.starts_with(&format!(
            "# Notes\n\n- Side chat from: Parent thread\n- Agent: Agent\n- Model: Base\n- Project: A  B\n- Started: {}\n- Exported: ",
            format_full_time(start, false)
        )));
        assert!(rendered.ends_with("\n\n---"));
        header.started_at = Some(i64::MAX);
        assert!(!header.render(t).contains("Started:"));
        assert_eq!(
            attachment_line(&["a".into(), "a".into(), "b`".into()], t),
            "Attachments: `a`, `a` (2), `` b` ``"
        );
        assert_eq!(attachment_line(&[" ".into()], theme(true)), "");
    }

    fn tool(title: &str, info: Option<(&str, &str, Option<&str>)>) -> Message {
        Message::Tool {
            title: title.into(),
            body: "private output".into(),
            info: info.map(|(kind, status, path)| {
                Arc::new(ToolInfo {
                    kind: kind.into(),
                    status: status.into(),
                    path: path.map(str::to_owned),
                    changes: Vec::new(),
                    ..Default::default()
                })
            }),
            expanded: true,
        }
    }

    #[test]
    fn tool_steps_keep_status_but_omit_arguments_output_and_private_records() {
        let t = theme(false);
        let messages = [
            Message::User("Go".into()),
            tool("Thinking", None),
            tool("private reflection", Some(("think", "completed", None))),
            tool("Plan", None),
            tool("Compaction (private)", None),
            Message::Assistant("<thinking>private".into()),
            Message::Assistant("  \n".into()),
            Message::User("Again".into()),
            tool(
                "Run cargo --password private",
                Some(("execute", "failed", None)),
            ),
            tool("Read", Some(("read", "cancelled", Some("a.rs")))),
            tool("TOKEN=private", Some(("other", "completed", None))),
            Message::Permission {
                title: "Allow access".into(),
                detail: "private".into(),
                approved: None,
            },
        ];
        let transcript = Transcript {
            title: "Notes".into(),
            agent: "Fake".into(),
            model: String::new(),
            project: String::new(),
            started_at: None,
            entries: messages
                .iter()
                .filter_map(|message| Entry::from_message(message, t))
                .collect(),
        };
        let text = transcript.markdown(t);
        assert!(!text.contains("private"));
        assert_eq!(
            text.split_once("\n\n---").unwrap().1,
            "\n\n## You\n\nGo\n\n## You\n\nAgain\n\n## Fake\n\n- Run `cargo` (Failed)\n- Read `a.rs` (Cancelled)\n- Tool\n- Allow access\n"
        );
    }

    #[test]
    fn export_cannot_overwrite_an_existing_file() {
        assert_eq!(suggested_name("..\\../A/B?"), "AB.md");
        assert_eq!(suggested_name("NUL"), "Kettu.md");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.md");
        save(&file, "first").unwrap();
        assert_eq!(
            save(&file, "second").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
    }

    #[test]
    fn failed_and_racing_exports_leave_no_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        let error = publish_new(&path, |file| {
            file.write_all(b"partial")?;
            assert!(!path.exists());
            Err(io::ErrorKind::StorageFull.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

        let error = publish_new(&path, |file| {
            file.write_all(b"new")?;
            std::fs::write(&path, b"concurrent")
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"concurrent");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
