//! A saved session outside the active replica, plus a pending form. All
//! responses go through the desktop's normal deserializer and subscriptions.
use super::{PROJECT, frame, wait_for};
use crate::{
    Pane, Workbench,
    composer::ComposerMenu,
    host::{Request, live::options::Phase},
    visual_tests::{
        FORM_CONTROLS,
        input::{click, key},
    },
};
use gpui::{AsyncWindowContext, Context, Entity, Result, Window};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn catalog() -> Value {
    let row = |id: &str, title: &str, pending: bool| {
        json!({
            "id": id, "handle": id, "projectPath": PROJECT, "agentId": "codex", "title": title,
            "createdAt": 1766000000000_i64, "updatedAt": 1766010300000_i64,
            "permissionCount": usize::from(pending),
            "status": if pending { "awaiting_permission" } else { "ready" }
        })
    };
    json!({
        "op": "catalog", "projects": [{"path":PROJECT,"name":"Orbit","missing":false,"git":true}],
        "sessions":[row("release","Prepare the release",false),row("build","Build settings",true)]
    })
}

pub(super) fn agents() -> Value {
    json!({
        "op": "agents",
        "defaultAgent": "antigravity",
        "agents": [
            {"id":"codex","name":"Codex","state":"available","models":[],"modes":[]},
            {"id":"antigravity","name":"Google Antigravity","state":"unchecked","models":[],"modes":[]},
            {"id":"claude-code","name":"Claude Code","state":"auth_required","models":[],"modes":[]},
            {"id":"devin","name":"Devin","state":"missing","models":[],"modes":[]}
        ]
    })
}

pub(super) fn draft_options() -> Value {
    let choices: Vec<_> = ["Low", "Medium", "High", "Extra High"]
        .iter()
        .map(|name| json!({"name":name,"selected":*name == "High","pending":false}))
        .collect();
    json!({"revision":"draft","groups":[{"kind":"effort","disabled":false,"choices":choices}]})
}

pub(super) fn search() -> Value {
    json!({"indexing":false,"limited":false,"hits":[{
        "sessionId":"release","anchor":"a".repeat(64),"matches":2,
        "snippet":"The Quartz checks passed."
    }]})
}

pub(super) fn options() -> Value {
    let choice =
        |name: &str, selected: bool| json!({"name":name,"selected":selected,"pending":false});
    json!({"revision":"first","groups":[
        {"kind":"model","disabled":false,"choices":[choice("Codex",true),choice("Codex Mini",false)]},
        {"kind":"effort","disabled":false,"choices":[choice("Medium",true),choice("High",false)]}
    ]})
}

#[derive(Default)]
pub(super) struct Chat {
    epoch: u32,
}

impl Chat {
    pub(super) fn respond(
        &mut self,
        id: usize,
        request: Request,
        app: &mut Workbench,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        let mut send = |data: Value| app.fixture_update(data, window, cx);
        match request {
            Request::CheckAgent {
                token,
                agent,
                project,
                preview,
                accept,
                model,
            } => {
                assert_eq!(project, PROJECT);
                if agent == "codex" {
                    assert_eq!(preview, accept.is_none());
                    if !preview {
                        assert_eq!(model.as_deref(), Some("mini"));
                    }
                    send(json!({"op":"agent","id":id,"token":token,"agent":{
                        "id":agent, "name":"Codex","state":"available","modes":[],
                        "model":model.as_deref().unwrap_or("default"),"models":[
                            {"id":"default","name":"Codex"},{"id":"mini","name":"Codex Mini"}
                        ]
                    }}));
                    return;
                }
                assert_eq!(agent, "antigravity");
                send(json!({"op":"agent","id":id,"token":token,"agent":{
                    "id":agent, "name":"Google Antigravity","state":"available","modes":[],
                    "model":"neon","models":[
                        {"id":"carbon","name":"Gemini 4 Carbon"},
                        {"id":"neon","name":"Gemini 4 Neon"},
                        {"id":"hydrogen","name":"Gemini 4 Hydrogen"},
                        {"id":"orchestrator","name":"Orchestrator (Carbon)"},
                        {"id":"neon-orchestrator","name":"Orchestrator (Neon)"},
                        {"id":"opus","name":"Claude Opus"},
                        {"id":"sonnet","name":"Claude Sonnet"}
                    ]
                }}));
            }
            Request::Open { session, epoch } if session == "build" => {
                self.epoch = epoch;
                send(json!({"op":"thread","id":id,"epoch":epoch,"from":0,
                "info":{"status":"awaiting_permission","model":"Codex"},
                "running":true,"more":false,"queue":[],"paused":false,
                "messages":[{"kind":"user","text":"Set up the Windows build."},
                    {"kind":"permission","entry":"entry","request":"build",
                     "title":"Build settings","detail":"Select a target for this build.",
                     "binding":"binding","questions":[{
                        "header":"Platform","question":"Which target should I build?",
                        "multiSelect":false,"allowsText":true,"secret":false,
                        "options":[{"label":"Windows x64","description":"For this computer"},
                                   {"label":"Windows ARM64"}]
                     }],"options":[{"kind":"allow_once","id":"submit","name":"Submit"},
                         {"kind":"reject_once","id":"skip","name":"Skip"}]}
                ]}));
            }
            Request::Open { session, epoch } => {
                assert_eq!(session, "release");
                self.epoch = epoch;
                send(thread(id, epoch, false));
                send(json!({"op":"side","id":id,"epoch":epoch,"chat":{
                    "route":"codex","omitted":0,"queue":[],"entries":[{
                        "id":"answer","question":"What changed in this release?",
                        "status":"answered","answer":"The build now checks the package before publishing.",
                        "elapsedMs":1490
                    }]
                }}));
            }
            Request::Choose {
                entry,
                request,
                binding,
                reply,
            } => {
                assert_eq!(entry, "entry");
                assert_eq!(request, "build");
                assert_eq!(binding.as_deref(), Some("binding"));
                assert_eq!(
                    serde_json::to_value(reply).unwrap(),
                    json!({"answers":[{"question":0,"choices":[0]}]})
                );
                send(json!({"op":"thread","id":id,"epoch":self.epoch,"from":1,
                    "info":{"status":"ready","model":"Codex"},"running":false,
                    "more":false,"queue":[],"paused":false,
                    "messages":[{"kind":"permission","entry":"entry","request":"build",
                        "title":"Build settings","detail":"Select a target for this build.",
                        "approved":true,"answered":1}]}));
            }
            Request::Page => send(thread(id, self.epoch, true)),
            Request::Requests { token } => send(json!({
                "op":"requests","id":id,"epoch":self.epoch,"token":token,
                "page":{"more":false,"rows":[{"id":"first","prompt":"Codex","status":"done",
                    "tools":2,"records":12,"elapsed":1240,"sentAt":1766010300000_i64,
                    "sent":[],"received":[],"tokens":{"input":423,"output":171,"cacheRead":8192}}]}
            })),
            Request::Detach { .. } => {}
            _ => panic!("unexpected command in visual session"),
        }
    }
}

fn thread(id: usize, epoch: u32, page: bool) -> Value {
    let mut messages = vec![
        json!({"kind":"user","text":"Check the package."}),
        json!({"kind":"assistant","text":"The Quartz checks passed.","anchor":"b".repeat(64)}),
    ];
    if page {
        messages.insert(
            0,
            json!({"kind":"assistant","text":"The Quartz checks passed.","anchor":"a".repeat(64)}),
        );
    }
    json!({"op":"thread","id":id,"epoch":epoch,"from":0,"messages":messages,
        "info":{"status":"ready","model":"Codex","effort":"Medium","mode":"Read only"},
        "running":false,"more":!page,"queue":[],"paused":false})
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            app.composer.focus(window, cx);
            app.toggle_composer_menu(ComposerMenu::Model, Default::default(), cx);
        })
    })?;
    wait_for("draft model options", view, cx, |app| {
        app.sessions[app.active].draft_effort() == Some("High")
    })
    .await?;
    frame(path, "draft-models", cx).await?;
    for stroke in ["n", "e", "o", "n", "down"] {
        key(stroke, cx).await?;
    }
    frame(path, "filtered-models", cx).await?;
    key("enter", cx).await?;
    wait_for("filtered model picked by original index", view, cx, |app| {
        app.composer.open_menu.is_none()
            && app.sessions[app.active]
                .live
                .checked
                .as_ref()
                .and_then(|agent| agent.model.as_deref())
                == Some("neon-orchestrator")
    })
    .await?;
    cx.update(|_, cx| assert!(view.read(cx).composer.value(cx).is_empty()))?;
    for cancel in [true, false] {
        cx.update(|window, cx| {
            view.update(cx, |app, cx| {
                app.composer.focus(window, cx);
                app.toggle_composer_menu(ComposerMenu::Model, Default::default(), cx);
                app.preview_agent("codex".into(), cx);
            })
        })?;
        wait_for("agent preview", view, cx, |app| {
            app.sessions[app.active]
                .live
                .picker_agent()
                .is_some_and(|a| a.id == "codex")
        })
        .await?;
        if cancel {
            key("escape", cx).await?;
            wait_for("dismissed preview keeps original model", view, cx, |app| {
                let slot = &app.sessions[app.active].live;
                app.composer.open_menu.is_none()
                    && slot.agent_id == "antigravity"
                    && slot.checked.as_ref().and_then(|a| a.model.as_deref())
                        == Some("neon-orchestrator")
            })
            .await?;
        } else {
            key("down", cx).await?;
            key("enter", cx).await?;
            wait_for("agent and model selected together", view, cx, |app| {
                let slot = &app.sessions[app.active].live;
                app.composer.open_menu.is_none()
                    && slot.agent_id == "codex"
                    && slot.checked.as_ref().and_then(|a| a.model.as_deref()) == Some("mini")
            })
            .await?;
        }
    }
    for stroke in ["mod-k", "q", "u", "a", "r", "t", "z"] {
        key(stroke, cx).await?;
    }
    wait_for(
        "saved history result",
        view,
        cx,
        Workbench::has_history_results,
    )
    .await?;
    frame(path, "search", cx).await?;
    key("enter", cx).await?;
    // The visible page contains identical text. Only the requested earlier
    // entry has the search anchor, and reaching it must request an older page.
    wait_for("history result on earlier page", view, cx, |app| {
        let row = &app.sessions[app.active];
        row.live.session_key() == Some("release")
            && row.messages.len() == 3
            && !app.has_older_page()
            && row.side_chat.chat.entries.len() == 1
    })
    .await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.toggle_composer_menu(ComposerMenu::Model, Default::default(), cx);
        })
    })?;
    wait_for("current session options", view, cx, |app| {
        app.sessions[app.active]
            .option_state()
            .is_some_and(|state| matches!(state.phase, Phase::Ready(_)))
    })
    .await?;
    frame(path, "options", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.composer.open_menu = None;
            app.show_pane(Some(Pane::SideChat), cx);
        })
    })?;
    wait_for("side-chat agents loaded", view, cx, |app| {
        app.sideagents_row(app.active).is_some_and(|row| {
            row.status == crate::sideagents_live::LoadStatus::Loaded
                && row.allows_agent("claude-code")
        })
    })
    .await?;
    frame(path, "side", cx).await?;
    cx.update(|window, cx| view.update(cx, |app, cx| app.open_request_panel(window, cx)))?;
    wait_for("request summary", view, cx, |app| {
        app.requests.rows.len() == 1 && !app.requests.loading
    })
    .await?;
    frame(path, "requests", cx).await?;
    cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            let id = app
                .sessions
                .iter()
                .position(|s| s.live.session_key() == Some("build"))
                .unwrap();
            app.open_session(id, window, cx);
        })
    })?;
    wait_for("question form", view, cx, |app| {
        let row = &app.sessions[app.active];
        row.live.current() && row.waiting && row.live.permissions == 1
    })
    .await?;
    frame(path, "questions", cx).await?;
    // Use the actual painted labels. If the bottom of the form sits under the
    // composer in a short window, the click cannot reach its handler.
    click_form("review-pick", 0, cx).await?;
    click_form("review-next", 0, cx).await?;
    frame(path, "answers", cx).await?;
    click_form("review-submit", 1, cx).await?;
    wait_for("answer accepted", view, cx, |app| {
        let row = &app.sessions[app.active];
        !row.waiting
            && row.live.permissions == 0
            && matches!(
                row.messages.last(),
                Some(crate::Message::Permission {
                    approved: Some(true),
                    ..
                })
            )
    })
    .await
}

async fn click_form(name: &'static str, index: usize, cx: &mut AsyncWindowContext) -> Result<()> {
    let pos = FORM_CONTROLS
        .with_borrow_mut(|map| map.remove(&(name, index)))
        .ok_or_else(|| std::io::Error::other(format!("Missing form control: {name}")))?;
    click(pos, cx).await
}
