//! A saved session outside the active replica, plus a pending form. All
//! responses go through the desktop's normal deserializer and subscriptions.
use super::{PROJECT, frame, pages, wait_for};
use crate::{
    Pane, Workbench,
    composer::ComposerMenu,
    host::{Request, live::options::Phase},
    review_live::{ReviewDecision, ReviewKind, ReviewStatus},
    turnundo_live::TurnUndoDialogState,
    visual_tests::{
        FORM_CONTROLS, clear_targets,
        controls::{bounds, hit},
        input::{click, hover_at, key},
    },
};
use gpui::{AsyncWindowContext, Bounds, Context, Entity, Pixels, Result, Window};
use serde_json::{Value, json};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

pub(super) fn load_catalog(app: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let row = |id: &str, title: &str, pending: bool| {
        json!({
            "id": id, "handle": id, "projectPath": PROJECT, "agentId": "codex", "title": title,
            "createdAt": 1766000000000_i64, "updatedAt": 1766010300000_i64,
            "permissionCount": usize::from(pending),
            "status": if pending { "awaiting_permission" } else { "ready" }
        })
    };
    app.fixture_update(
        json!({
            "op": "catalog", "projects": [{"path":PROJECT,"name":"Orbit","missing":false,"git":true}],
            "sessions":[row("release","Prepare the release",false),row("build","Build settings",true)]
        }),
        window,
        cx,
    );
    // A phone starts a chat after the initial catalog. Later steps open it normally.
    let draft = app.active;
    let next = app.sessions.len();
    for title in ["Sent from phone", "Rollout review"] {
        app.fixture_update(
            json!({"op":"summary","session":row("reachability",title,false)}),
            window,
            cx,
        );
        assert_eq!(app.sessions.len(), next + 1);
        assert_eq!(app.sessions[next].live.session_key(), Some("reachability"));
        assert_eq!(app.sessions[next].title, title);
        assert_eq!(app.active, draft);
        assert!(app.sessions[draft].is_draft());
    }
}

pub(super) fn agents() -> Value {
    json!({
        "op": "agents",
        "defaultAgent": "antigravity",
        "agents": [
            {"id":"codex","name":"Codex","state":"available","models":[],"modes":[]},
            {"id":"antigravity","name":"Google Antigravity","state":"unchecked","models":[],"modes":[]},
            {"id":"claude-code","name":"Claude Code","state":"available","models":[],"modes":[]},
            {"id":"devin","name":"Devin","state":"missing","models":[],"modes":[]}
        ]
    })
}

pub(super) fn draft_agent(id: usize, token: u32) -> Value {
    // Keep both vendors visible in the unfiltered picker capture.
    json!({"op":"agent","id":id,"token":token,"agent":{
        "id":"antigravity", "name":"Google Antigravity","state":"available","modes":[],
        "model":"neon","models":[
            {"id":"carbon","name":"Gemini 4 Carbon"},
            {"id":"neon","name":"Gemini 4 Neon"},
            {"id":"opus","name":"Claude Opus"},
            {"id":"sonnet","name":"Claude Sonnet"},
            {"id":"hydrogen","name":"Gemini 4 Hydrogen"},
            {"id":"orchestrator","name":"Orchestrator (Carbon)"},
            {"id":"neon-orchestrator","name":"Orchestrator (Neon)"}
        ]
    }})
}

pub(super) fn draft_options(data: &Value) -> Value {
    let choices: Vec<_> = ["Low", "Medium", "High", "Extra High"]
        .iter()
        .map(|name| json!({"name":name,"selected":*name == "High","pending":false}))
        .collect();
    let mut groups = vec![json!({"kind":"effort","disabled":false,"choices":choices})];
    if data["model"] == "opus" {
        assert!(data["preview"].is_number());
        if data["action"] == "setDraft" {
            assert_eq!(data["kind"], "ultracode");
            assert_eq!(data["index"], 1);
        }
        for kind in ["speed", "ultracode"] {
            let on = data["kind"] == kind;
            groups.push(json!({"kind":kind,"disabled":false,"toggle":on,"choices":[
                {"name":"Standard","selected":!on,"pending":false},{"name":"Fast","selected":on,"pending":false}
            ]}));
        }
    }
    json!({"revision":"draft","groups":groups})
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
        {"kind":"effort","disabled":false,"choices":[choice("Medium",true),choice("High",false)]},
        {"kind":"speed","disabled":false,"choices":[choice("Standard",false),choice("Fast",false),choice("Ultrafast",true)]}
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
        let zh = app.theme.zh;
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
                if agent == "claude-code" {
                    assert!(preview);
                    send(json!({"op":"agent","id":id,"token":token,"agent":{
                        "id":agent,"name":"Claude Code","state":"available","modes":[],"model":"opus","models":[
                            {"id":"astra","name":"GPT-6.3 Astra (ChatGPT · via magpie)"},
                            {"id":"sonnet","name":"Claude Sonnet (Sonnet · via magpie)"},
                            {"id":"opus","name":"devin/claude-opus-5-5[1m] (Haiku · via magpie)"},
                            {"id":"kettu-provider:local/codex/gpt-6.2-astra","name":"127.0.0.1:3425 · GPT-6.2 Astra"},
                            {"id":"kettu-provider:local/codex/gpt-6.2-sol","name":"127.0.0.1:3425 · GPT-6.2 Sol"},
                            {"id":"terra","name":"GPT-6.1 Terra"},
                            {"id":"sol","name":"GPT-6.1 Sol"},
                            {"id":"haiku","name":"Claude Haiku"},
                            {"id":"gemini","name":"Gemini 4 Neon"},
                            {"id":"carbon","name":"Gemini 4 Carbon"},
                            {"id":"luna","name":"GPT-6 Luna"},
                            {"id":"astra-6","name":"GPT-6 Astra"},
                            {"id":"sol-6","name":"GPT-6 Sol"}
                        ]
                    }}));
                    return;
                }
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
                send(draft_agent(id, token));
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
                     },{
                        "header":"Package","question":"Which additional files should I include?",
                        "multiSelect":true,"allowsText":false,"secret":false,
                        "options":[{"label":"Symbols"},{"label":"Readme"}]
                     }],"options":[{"kind":"allow_once","id":"submit","name":"Submit"},
                         {"kind":"reject_once","id":"skip","name":"Skip"}]}
                ]}));
            }
            Request::Open { session, epoch } if session == "reachability" => {
                self.epoch = epoch;
                send(reachability_thread(id, epoch, zh));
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
            Request::Requests { token, .. } => send(json!({
                "op":"requests","id":id,"epoch":self.epoch,"token":token,
                "page":{"source":"codex","more":false,"rows":[{"id":"first","prompt":"Codex","status":"done",
                    "turn":"one","turnIndex":1,"turnPrompt":"Check the package.","actions":["read","reply"],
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

fn reachability_edit_tool() -> Value {
    let edit_anchor = "c".repeat(64);
    let change = json!({
        "path": "src/main.rs",
        "created": false,
        "additions": 1,
        "deletions": 1,
        "preview": "@@ -1,1 +1,1 @@\n- println!(\"Hello\");\n+ println!(\"Hello, Orbit!\");"
    });
    let info = json!({
        "kind": "edit",
        "status": "completed",
        "path": "src/main.rs",
        "changes": [change]
    });
    json!({
        "kind": "tool",
        "title": "Edited src/main.rs",
        "body": "",
        "anchor": edit_anchor,
        "info": info
    })
}

fn reachability_genui_card(zh: bool) -> Value {
    let (channel_label, canary_label, stable_label, verify_label, submit_label) = if zh {
        (
            "发布通道",
            "灰度通道",
            "稳定通道",
            "发布前运行冒烟检查",
            "确认提交",
        )
    } else {
        ("Channel", "Canary", "Stable", "Run smoke checks", "Confirm")
    };
    let channel_options = json!([
        { "value": "canary", "label": canary_label },
        { "value": "stable", "label": stable_label }
    ]);
    let channel_field = json!({
        "key": "channel",
        "kind": "segmented",
        "label": channel_label,
        "options": channel_options,
        "value": "canary"
    });
    let verify_field = json!({
        "key": "verify",
        "kind": "switch",
        "label": verify_label,
        "value": true
    });
    let submit_action = json!({
        "actionId": "apply",
        "label": submit_label,
        "variant": "primary"
    });
    json!({
        "mode": "spec",
        "interaction": "blocking",
        "canSave": false,
        "fields": [channel_field, verify_field],
        "submitActions": [submit_action]
    })
}

fn reachability_genui_tool(zh: bool) -> Value {
    let genui_anchor = "e".repeat(64);
    let genui_digest = "f".repeat(64);
    let (card_title, summary) = if zh {
        ("发布选项", "确认发布通道与冒烟检查")
    } else {
        (
            "Rollout options",
            "Confirm rollout channel and smoke checks",
        )
    };
    let actions = json!([
        { "id": "submit", "style": "primary", "confirm": true },
        { "id": "dismiss", "style": "secondary" }
    ]);
    let review = json!({
        "kind": "genui",
        "status": "pending",
        "digest": genui_digest,
        "risk": "info",
        "op": "spec",
        "summary": summary,
        "actions": actions,
        "genui": reachability_genui_card(zh)
    });
    let info = json!({
        "kind": "genui",
        "status": "pending",
        "path": null,
        "changes": [],
        "review": review
    });
    json!({
        "kind": "tool",
        "title": card_title,
        "body": "",
        "anchor": genui_anchor,
        "info": info
    })
}

// Synthetic two-turn thread for verifying GenUI declarative card rendering and
// root-mounted single-turn file undo preview without executing any real mutation.
fn reachability_thread(id: usize, epoch: u32, zh: bool) -> Value {
    let messages = vec![
        json!({ "kind": "user", "text": "Update the greeting in src/main.rs." }),
        reachability_edit_tool(),
        json!({
            "kind": "assistant",
            "text": "Updated src/main.rs.",
            "anchor": pages::TURN_UNDO_ANCHOR
        }),
        json!({ "kind": "user", "text": "Prepare the release rollout options." }),
        reachability_genui_tool(zh),
    ];
    json!({
        "op": "thread",
        "id": id,
        "epoch": epoch,
        "from": 0,
        "info": { "status": "ready", "model": "Codex" },
        "running": false,
        "more": false,
        "queue": [],
        "paused": false,
        "messages": messages
    })
}

pub(super) async fn exercise(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    tracker: &pages::Tracker,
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
    for id in ["picker-first", "picker-second", "live-effort-row"] {
        let point = bounds(id)?.center();
        hover_at(
            point.x.as_f32(),
            point.y.as_f32(),
            Duration::from_millis(500),
            cx,
        )
        .await?;
        if id == "live-effort-row" {
            let thumb = bounds("effort-thumb")?;
            assert!(thumb.size.width > gpui::px(30.) && thumb.center().x > point.x);
            super::super::save_current_frame(path, "effort-expanded", cx)?.await?;
        } else {
            assert!(bounds("model-fill")?.contains(&point));
        }
    }
    hover_at(10., 10., Duration::from_millis(380), cx).await?;
    assert!(bounds("effort-thumb").is_err());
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
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.toggle_composer_menu(ComposerMenu::Model, Default::default(), cx);
            app.preview_agent("claude-code".into(), cx);
        })
    })?;
    let ultra = |app: &Workbench| {
        let state = app.sessions[app.active].picker_option_state()?;
        let Phase::Ready(menu) = &state.phase else {
            return None;
        };
        menu.groups
            .iter()
            .find(|g| g.kind == crate::host::live::options::Kind::Ultracode)?
            .toggle
    };
    wait_for("Claude preview controls", view, cx, |app| {
        ultra(app) == Some(false)
    })
    .await?;
    frame(path, "claude-models", cx).await?;
    hit("live-ultracode-toggle", cx).await?;
    wait_for("Ultracode enabled in preview", view, cx, |app| {
        ultra(app) == Some(true) && app.composer.open_menu == Some(ComposerMenu::Model)
    })
    .await?;
    for id in ["picker-more", "picker-flyout"] {
        let point = bounds(id)?.center();
        hover_at(
            point.x.as_f32(),
            point.y.as_f32(),
            Duration::from_millis(400),
            cx,
        )
        .await?;
        bounds("picker-flyout")
            .map_err(|err| io::Error::other(format!("After hovering {id}: {err}")))?;
    }
    hover_at(10., 10., Duration::from_millis(400), cx).await?;
    assert!(bounds("picker-flyout").is_err());
    hit("picker-more", cx).await?;
    frame(path, "more-models", cx).await?;
    key("escape", cx).await?;
    cx.update(|_, cx| assert_eq!(view.read(cx).composer.open_menu, Some(ComposerMenu::Model)))?;
    key("escape", cx).await?;
    wait_for("preview settings discarded", view, cx, |app| {
        app.composer.open_menu.is_none()
            && app.sessions[app.active].draft_effort() == Some("High")
            && ultra(app).is_none()
    })
    .await?;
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
    hit("request-group-0", cx).await?;
    wait_for("request turn collapsed", view, cx, |_| {
        bounds("request-turn-0").is_err()
    })
    .await?;
    hit("request-group-0", cx).await?;
    wait_for("request turn expanded", view, cx, |_| {
        bounds("request-turn-0").is_ok()
    })
    .await?;
    hit("request-turn-0", cx).await?;
    wait_for("live request details", view, cx, |app| {
        app.requests.expanded.as_deref() == Some("first") && bounds("request-detail").is_ok()
    })
    .await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.show_pane(None, cx);
            assert_eq!(app.capture_foreground_notice("release", cx), 0);
            assert_eq!(app.capture_foreground_notice("build", cx), 1);
        })
    })?;
    wait_for("dismissable foreground notice", view, cx, |_| {
        bounds("foreground-notice-close").is_ok()
    })
    .await?;
    hit("foreground-notice-close", cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert_eq!(app.sessions[app.active].live.session_key(), Some("release"));
            assert_eq!(app.capture_foreground_notice("reachability", cx), 1);
            assert_eq!(app.capture_foreground_notice("build", cx), 2);
            assert_eq!(app.capture_foreground_notice("reachability", cx), 2);
            assert_eq!(app.capture_foreground_notice("build", cx), 2);
        })
    })?;
    wait_for("merged session notifications", view, cx, |_| {
        bounds("foreground-notice-open").is_ok()
    })
    .await?;
    frame(path, "foreground-notice", cx).await?;
    hit("foreground-notice-open", cx).await?;
    cx.update(|window, cx| {
        let app = view.read(cx);
        assert_eq!(app.sessions[app.active].live.session_key(), Some("build"));
        assert!(app.composer.editor_focused(window, cx));
    })?;
    wait_for("question form", view, cx, |app| {
        let row = &app.sessions[app.active];
        row.live.current() && row.waiting && row.live.permissions == 1
    })
    .await?;
    let guided = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let before = app.settings.guided_questions;
            app.settings.guided_questions = false;
            app.refresh_question_steps();
            cx.notify();
            before
        })
    })?;
    frame(path, "questions", cx).await?;
    // Use the actual painted labels. If the bottom of the form sits under the
    // composer in a short window, the click cannot reach its handler.
    click_form("review-pick", 0, cx).await?;
    wait_for(
        "ordinary single choice stays on the question",
        view,
        cx,
        |app| {
            app.host
                .as_ref()
                .and_then(|host| host.review_card(app.active, 1))
                .is_some_and(|card| {
                    card.step() == 0 && card.draft(0).is_some_and(|d| d.choices == [0])
                })
        },
    )
    .await?;
    click_form("review-next", 0, cx).await?;
    wait_for("ordinary next opens the second question", view, cx, |app| {
        app.host
            .as_ref()
            .and_then(|host| host.review_card(app.active, 1))
            .is_some_and(|card| card.step() == 1)
    })
    .await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.guided_questions = true;
            app.refresh_question_steps();
            cx.notify();
        })
    })?;
    frame(path, "questions-guided", cx).await?;
    click_form("question-tab", 0, cx).await?;
    click_form("review-pick", 0, cx).await?;
    wait_for(
        "guided single choice advances without sending",
        view,
        cx,
        |app| {
            app.host
                .as_ref()
                .and_then(|host| host.review_card(app.active, 1))
                .is_some_and(|card| card.step() == 1 && !card.sending)
        },
    )
    .await?;
    click_form("review-pick", 1, cx).await?;
    wait_for(
        "multi-select stays on the second question",
        view,
        cx,
        |app| {
            app.host
                .as_ref()
                .and_then(|host| host.review_card(app.active, 1))
                .is_some_and(|card| {
                    card.step() == 1 && card.draft(1).is_some_and(|d| d.choices == [1])
                })
        },
    )
    .await?;
    click_form("review-skip", 1, cx).await?;
    frame(path, "answers", cx).await?;
    key("1", cx).await?;
    wait_for("a review number edits its answer", view, cx, |app| {
        app.host
            .as_ref()
            .and_then(|host| host.review_card(app.active, 1))
            .is_some_and(|card| card.step() == 0 && card.draft(1).is_none())
    })
    .await?;
    click_form("review-pick", 0, cx).await?;
    click_form("review-skip", 1, cx).await?;
    click_form("review-submit", 2, cx).await?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            app.settings.guided_questions = guided;
            app.refresh_question_steps();
            cx.notify();
        })
    })?;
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
    .await?;

    // Open the synthetic reachability session via the normal session-switch entrypoint.
    let reachability_id = cx.update(|window, cx| {
        view.update(cx, |app, cx| {
            let id = app
                .sessions
                .iter()
                .position(|s| s.live.session_key() == Some("reachability"))
                .unwrap();
            app.open_session(id, window, cx);
            id
        })
    })?;
    wait_for("genui declarative card rendered", view, cx, |app| {
        let row = &app.sessions[app.active];
        row.live.session_key() == Some("reachability")
            && row.live.current()
            && !row.running
            && row.messages.len() == 5
            && matches!(
                row.messages.get(4),
                Some(crate::Message::Tool {
                    info: Some(info),
                    ..
                }) if info.review.as_ref().is_some_and(|review| {
                    review.kind == ReviewKind::Genui
                        && review.status == ReviewStatus::Pending
                        && review.actions.iter().any(|a| a.id == ReviewDecision::Submit)
                        && review.actions.iter().any(|a| a.id == ReviewDecision::Dismiss)
                        && review.genui.as_ref().is_some_and(|card| {
                            card.fields.len() == 2
                                && card.submit_actions.len() == 1
                                && card.blocked_reasons.is_empty()
                        })
                })
            )
    })
    .await?;
    // Frame 1: GenUI declarative card with visible fields and submit/dismiss entries (no submit).
    frame(path, "genui-card", cx).await?;

    // Reveal the completed edit turn and clear stale overdraw bounds so the next
    // frame repaints "changes-undo" strictly inside the thread viewport before clicking.
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            clear_targets();
            app.sessions[reachability_id]
                .list
                .scroll_to(gpui::ListOffset {
                    item_ix: 0,
                    offset_in_item: gpui::px(0.),
                });
            cx.notify();
        })
    })?;
    wait_stage(
        "turn undo trigger visible in viewport",
        view,
        cx,
        |app| {
            let list = &app.sessions[reachability_id].list;
            let vp = list.viewport_bounds();
            list.logical_scroll_top().item_ix <= 2
                && bounds("changes-undo").is_ok_and(|rect| rect_in_viewport(rect, vp))
        },
        |app| {
            let list = &app.sessions[reachability_id].list;
            let top = list.logical_scroll_top();
            format!(
                "scroll_top=({}, {:.1}) vp={} btn={}",
                top.item_ix,
                top.offset_in_item.as_f32(),
                format_bounds(Some(list.viewport_bounds())),
                format_bounds(bounds("changes-undo").ok()),
            )
        },
    )
    .await?;
    hit("changes-undo", cx).await?;
    wait_stage(
        "turn undo preview requested via changes-undo",
        view,
        cx,
        |app| {
            tracker.turnundo_preview_replied() >= 1
                || app
                    .live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_some()
        },
        |app| {
            format!(
                "preview_replies={} active_dialog={} toast={:?} page={:?} active={} running={} btn={} vp={}",
                tracker.turnundo_preview_replied(),
                app.live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_some(),
                app.toasts.message(),
                app.page,
                app.active,
                app.sessions[app.active].running,
                format_bounds(bounds("changes-undo").ok()),
                format_bounds(Some(app.sessions[reachability_id].list.viewport_bounds())),
            )
        },
    )
    .await?;
    wait_stage(
        "turn undo preview response ready (can_confirm)",
        view,
        cx,
        |app| {
            tracker.turnundo_preview_replied() >= 1
                && app
                    .live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_some_and(TurnUndoDialogState::can_confirm)
        },
        |app| {
            let dialog = app
                .live_turnundo
                .active_dialog_for(app.active, "reachability");
            format!(
                "preview_replies={} blocking={} active_dialog={} can_confirm={} toast={:?}",
                tracker.turnundo_preview_replied(),
                app.turn_undo_blocking_chat(),
                dialog.is_some(),
                dialog.is_some_and(TurnUndoDialogState::can_confirm),
                app.toasts.message(),
            )
        },
    )
    .await?;
    wait_stage(
        "turn undo preview mounted on root",
        view,
        cx,
        |app| {
            app.turn_undo_blocking_chat()
                && app
                    .live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_some_and(TurnUndoDialogState::can_confirm)
                && bounds("turn-undo-dialog").is_ok()
                && bounds("turn-undo-backdrop").is_ok()
                && bounds("turn-undo-cancel").is_ok()
                && bounds("turn-undo-confirm").is_ok()
        },
        |app| {
            format!(
                "blocking={} dialog={} backdrop={} cancel={} confirm={}",
                app.turn_undo_blocking_chat(),
                format_bounds(bounds("turn-undo-dialog").ok()),
                format_bounds(bounds("turn-undo-backdrop").ok()),
                format_bounds(bounds("turn-undo-cancel").ok()),
                format_bounds(bounds("turn-undo-confirm").ok()),
            )
        },
    )
    .await?;
    // Frame 2: Root-mounted single-turn file undo preview dialog (never triggers apply).
    frame(path, "turn-undo-preview", cx).await?;
    hit("turn-undo-cancel", cx).await?;
    wait_stage(
        "turn undo preview closed and discarded",
        view,
        cx,
        |app| {
            !app.turn_undo_blocking_chat()
                && app
                    .live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_none()
                && tracker.turnundo_discarded() >= 1
        },
        |app| {
            format!(
                "blocking={} active_dialog={} discarded={} cancel={}",
                app.turn_undo_blocking_chat(),
                app.live_turnundo
                    .active_dialog_for(app.active, "reachability")
                    .is_some(),
                tracker.turnundo_discarded(),
                format_bounds(bounds("turn-undo-cancel").ok()),
            )
        },
    )
    .await
}

fn rect_in_viewport(rect: Bounds<Pixels>, vp: Bounds<Pixels>) -> bool {
    vp.size.width > gpui::px(0.)
        && vp.size.height > gpui::px(0.)
        && rect.top() >= vp.top() + gpui::px(2.)
        && rect.bottom() <= vp.bottom() - gpui::px(2.)
        && rect.left() >= vp.left()
        && rect.right() <= vp.right()
        && vp.contains(&rect.center())
}

fn format_bounds(rect: Option<Bounds<Pixels>>) -> String {
    match rect {
        Some(rect) => format!(
            "({:.1},{:.1}..{:.1},{:.1})",
            rect.left().as_f32(),
            rect.top().as_f32(),
            rect.right().as_f32(),
            rect.bottom().as_f32()
        ),
        None => "none".to_owned(),
    }
}

async fn wait_stage(
    stage: &str,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
    done: impl Fn(&Workbench) -> bool,
    diagnose: impl Fn(&Workbench) -> String,
) -> Result<()> {
    const STAGE_TIMEOUT: Duration = Duration::from_secs(10);
    let executor = cx.update(|_, cx| cx.background_executor().clone())?;
    let start = Instant::now();
    loop {
        if cx.update(|_, cx| done(view.read(cx)))? {
            return Ok(());
        }
        if cx.update(|_, cx| {
            view.read(cx)
                .host
                .as_ref()
                .is_some_and(|h| h.disconnected())
        })? {
            return Err(io::Error::other(format!("Test host disconnected during {stage}")).into());
        }
        if start.elapsed() > STAGE_TIMEOUT {
            let detail = cx.update(|_, cx| diagnose(view.read(cx)))?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Waiting for {stage} ({detail})"),
            )
            .into());
        }
        executor.timer(Duration::from_millis(20)).await;
    }
}

async fn click_form(name: &'static str, index: usize, cx: &mut AsyncWindowContext) -> Result<()> {
    let pos = FORM_CONTROLS
        .with_borrow_mut(|map| map.remove(&(name, index)))
        .ok_or_else(|| std::io::Error::other(format!("Missing form control: {name}")))?;
    click(pos, cx).await
}
