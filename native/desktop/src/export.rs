//! Local Markdown export follows features/session/conversation-markdown.ts.
//! Export the loaded snapshot only when it contains the full thread. Omit
//! tool output, private reasoning, draft text and unsent queue entries.
mod plugins;

pub(crate) use plugins::{ArtifactSourceFetch, State, plugin_export_icon_glyph};

use crate::{Message, Workbench, ui::Theme};
use gpui::{Context, Window};
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};

enum Entry {
    User(String),
    Reply(String),
    Step(String),
}

pub(super) struct Transcript {
    pub(super) title: String,
    agent: String,
    model: String,
    project: String,
    entries: Vec<Entry>,
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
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
        let mut text = format!(
            "# {}\n\n- {}{}",
            one_line(&self.title),
            t.tr("Agent: ", "智能体："),
            self.agent
        );
        if !self.model.is_empty() {
            text.push_str(&format!("\n- {}{}", t.tr("Model: ", "模型："), self.model));
        }
        if !self.project.is_empty() {
            text.push_str(&format!(
                "\n- {}{}",
                t.tr("Project: ", "项目："),
                one_line(&self.project)
            ));
        }
        text.push_str("\n\n---");
        let mut reply = false;
        let mut step = false;
        for entry in &self.entries {
            if let Entry::User(body) = entry {
                text.push_str(t.tr("\n\n## You", "\n\n## 你"));
                if !body.trim().is_empty() {
                    text.push_str("\n\n");
                    text.push_str(body.trim());
                }
                reply = false;
                step = false;
                continue;
            }
            if !reply {
                text.push_str("\n\n## ");
                text.push_str(&self.agent);
                reply = true;
            }
            match entry {
                Entry::Step(label) => {
                    text.push_str(if step { "\n- " } else { "\n\n- " });
                    text.push_str(&one_line(label));
                    step = true;
                }
                Entry::Reply(body) => {
                    text.push_str("\n\n");
                    text.push_str(body.trim());
                    step = false;
                }
                Entry::User(_) => unreachable!(),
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

impl Workbench {
    pub(super) fn build_conversation_transcript(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> Option<Transcript> {
        let t = self.theme;
        if self.host.as_ref().is_some_and(|h| h.has_more(id)) {
            self.notice(
                t.tr(
                    "Load earlier messages before exporting.",
                    "请先加载更早的消息再导出。",
                ),
                cx,
            );
            return None;
        }
        let session = self.sessions.get(id)?;
        let (_, agent, model) = self.session_agent_model(id);
        let entries = session
            .messages
            .iter()
            .filter_map(|message| match message {
                Message::User(text) => Some(Entry::User(text.clone())),
                Message::Assistant(text) if !text.trim().is_empty() => {
                    Some(Entry::Reply(text.clone()))
                }
                Message::Tool { title, .. } if title != "Thinking" => {
                    Some(Entry::Step(title.clone()))
                }
                Message::Permission { title, .. } => Some(Entry::Step(title.clone())),
                Message::Deck => Some(Entry::Step(
                    t.tr("Q4 Retention Deck", "第四季度留存率演示文稿").into(),
                )),
                _ => None,
            })
            .collect();
        Some(Transcript {
            title: session.title.clone(),
            agent,
            model,
            project: session.project.clone(),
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
        let title = data.title.clone();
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
                        .spawn(async move { save(&path, &data.markdown(t)) })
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

    #[test]
    fn groups_steps_and_keeps_markdown_and_turn_boundaries() {
        let t = Theme {
            dark: false,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let snapshot = Transcript {
            title: "Review\r\n# A".into(),
            agent: "Fake".into(),
            model: String::new(),
            project: String::new(),
            entries: vec![
                Entry::User("一".into()),
                Entry::Step("Read\nfile".into()),
                Entry::Step("Check".into()),
                Entry::Reply("**好**\n\n2".into()),
                Entry::User("二".into()),
            ],
        };
        assert_eq!(
            snapshot.markdown(t),
            "# Review # A\n\n- 智能体：Fake\n\n---\n\n## 你\n\n一\n\n## Fake\n\n- Read file\n- Check\n\n**好**\n\n2\n\n## 你\n\n二\n"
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
