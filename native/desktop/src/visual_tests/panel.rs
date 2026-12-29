//! Exercise the actual tab strip and picker, including the wide-window and
//! narrow-sheet paths. No user account, file edit or terminal process needed.
use super::{
    controls::{bounds, hit},
    frame,
    host::wait_for,
    input::{check, key, mouse},
    split::drag,
};
use crate::{Pane, Workbench};
use gpui::{AsyncWindowContext, Entity, MouseButton, Result};
use std::path::Path;

// The selected tab has a one-pixel rim and a shallow shadow. Sample both
// edges at the display's scale so a missing rim or a heavy outline fails.
pub(super) fn check_tab_edge(image: &image::RgbaImage, scale: f32) -> Result<()> {
    let tab = bounds("selected-tab-face")?;
    let x = (tab.center().x.as_f32() * scale).round() as u32;
    for edge in [tab.top(), tab.bottom()] {
        let center = edge.as_f32() * scale;
        let start = (center - 3. * scale).floor().max(0.) as u32;
        let end = ((center + 3. * scale).ceil() as u32).min(image.height());
        if x >= image.width() || start >= end {
            return Err(std::io::Error::other("Selected tab is outside the window").into());
        }
        let light = |y| {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            (u16::from(r) + u16::from(g) + u16::from(b)) / 3
        };
        if light(start).abs_diff(light(end - 1)) <= 2 {
            return Err(std::io::Error::other("Selected tab blends into the title bar").into());
        }
        // In dark mode the white rim over the title bar is lighter than the bar
        // but darker than the tab face. Only sample outside the face.
        let at = center.round() as u32;
        let (outside, bar) = if edge == tab.top() {
            (start..at, light(start))
        } else {
            (at..end, light(end - 1))
        };
        let rim: Vec<_> = outside
            .filter(|&y| {
                if bar < 128 {
                    light(y) > bar + 6
                } else {
                    light(y) + 6 < bar
                }
            })
            .collect();
        if rim.is_empty() || rim.len() > (1.5 * scale).ceil() as usize {
            return Err(std::io::Error::other(format!(
                "Unexpected rim at tab edge {edge:?}: {rim:?}"
            ))
            .into());
        }
    }
    Ok(())
}

/// Exercise live rendering with isolated replies and no filesystem, agent or device access.
pub(super) async fn capture_tools(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    use crate::{
        Message,
        host::{Host, Request},
    };
    use serde_json::json;
    const ROOT: &str = "E:/workspace/Orbit";
    const FILE: &str = "CONTRIBUTING.md";
    let (mut host, commands) = Host::fixture();
    host.ready = true;
    let id = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.live.is_none() && app.host.is_none() && !app.demo);
            let id = app.active;
            app.host = Some(host);
            app.settings.usage_local_scan = false;
            app.settings.board_placement_floating = true;
            app.live.get_or_insert_default().projects.push(
                serde_json::from_value(json!({"path":ROOT,"name":"Orbit","missing":false}))
                    .unwrap(),
            );
            app.sessions[id].project = ROOT.into();
            app.sessions[id]
                .live
                .bind_test_hierarchy("example", None, false);
            app.sessions[id].append([Message::User("Review the project files.".into())]);
            app.layout.panel_width = Some(560.);
            cx.notify();
            id
        })
    })?;
    super::wait_for_frame("panel session", cx).await?;
    hit("toggle-panel", cx).await?;
    super::wait_for_frame("launcher", cx).await?;
    cx.update(|window, cx| view.update(cx, |app, cx| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service { service, token, data } = command.request {
                match (service, data["action"].as_str()) {
                    ("files", Some("launcher")) => app.receive_files(id, token, Ok(json!({
                        "branch":"feature/sidebar","clean":true,"changes":[],
                        "roots":(["AppScope","assets","docs","entry"].map(|name| json!({"name":name,"folder":true})))
                    })),window,cx),
                    ("devices", Some("list")) => app.receive_devices(id, token, Ok(json!({
                        "session":"example","action":"list","revision":1,
                        "environment":{"android":false,"ios":false,"iosStream":false},"devices":[]
                    })),window,cx),
                    _ => {}
                }
            }
        }
        assert!(app.launcher_missing_sdk());
    }))?;
    frame(path, "panel-launcher", cx).await?;
    assert!(bounds("surface-side-chat").is_err());
    key("d", cx).await?;
    check(view, cx, "unavailable device shortcut", |app, _| {
        app.pane == Some(Pane::Surfaces)
    })?;
    hit("surface-files", cx).await?;
    super::wait_for_frame("file drawer", cx).await?;
    cx.update(|window, cx| view.update(cx, |app, cx| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {service:"files",token,data} = command.request && data["action"] == "list" {
                app.receive_files(id,token,Ok(json!({
                    "paths":[".github/workflows/release.yml","AppScope/app.json5","assets/icon.png","docs/index.md",
                    "entry/index.ts","tools/check.ts",".gitignore","AGENTS.md","build-profile.json5","CLAUDE.md",FILE,
                    "CONTRIBUTING.zh-CN.md","hvigorfile.ts","LICENSE","LICENSE-EXCEPTION","oh-package.json5","README.md","SECURITY.md"],
                    "ignored":[".cache/build"],"externalSymlinks":[],"truncated":false
                })),window,cx);
            }
        }
        assert!(app.open_live_file(FILE,false,cx));
    }))?;
    super::wait_for_frame("file read", cx).await?;
    cx.update(|window, cx| view.update(cx, |app, cx| {
        while let Ok(command) = commands.try_recv() {
            if let Request::Service {service:"files",token,data} = command.request && data["action"] == "read" {
                let text = "# Contributing to Orbit\n\n## Getting started\n\nRead [the guide](docs/index.md) and run the tests.\n\n## Review requirements\n\nDescribe the change in the pull request.\n";
                app.receive_files(id,token,Ok(json!({
                    "kind":"text","text":text,"size":text.len(),"version":"a".repeat(64),"redacted":false,
                    "encoding":{"used":"utf-8","chosen":null}
                })),window,cx);
            }
        }
    }))?;
    super::wait_for_frame("file editor", cx).await?;
    if bounds("files-rail-resizer").is_ok() {
        hit("files-toggle-rail", cx).await?;
    }
    hit("live-source", cx).await?;
    hit("files-toggle-rail", cx).await?;
    frame(path, "panel-files", cx).await?;
    hit("files-toggle-rail", cx).await?;
    hit("live-stage-more", cx).await?;
    let encoding = bounds("live-more-encoding-toggle")?.center();
    super::input::hover_at(
        encoding.x.as_f32(),
        encoding.y.as_f32(),
        std::time::Duration::from_millis(180),
        cx,
    )
    .await?;
    bounds("live-enc-auto")?;
    frame(path, "panel-encoding", cx).await?;
    key("escape", cx).await?;
    key("escape", cx).await?;
    hit("add-pane", cx).await?;
    key("r", cx).await?;
    cx.update(|_, cx| view.update(cx, |app, cx| {
        let prompts = [
            app.theme.tr("Review the project files.", "检查项目文件和目录结构。"),
            app.theme.tr("Show me the changes.", "看看这次改了什么。"),
            app.theme.tr("Update the guide.", "更新使用说明。"),
            app.theme.tr("Run the tests.", "运行测试。"),
        ];
        let rows = (0..6).map(|i| {
            let (actions, tool, count) = match i {
                3 => (json!(["thinking","tool","run","reply"]), Some("manage_task"), 4),
                4 => (json!(["tool"]), Some("update_steps"), 1),
                _ => (json!(["reply"]), None, 0),
            };
            json!({
                "id":i.to_string(),"prompt":"Codex","status":"done","turn":i.min(3).to_string(),
                "turnIndex":i.min(3)+1,"turnPrompt":prompts[i.min(3) as usize],"actions":actions,
                "toolName":tool,"tools":count,"records":12,"elapsed":1240,"sentAt":1766010300000_i64 + i*2000,
                "sent":[],"received":[],"tokens":{"input":423,"output":171,"cacheRead":8192}
            })
        }).collect::<Vec<_>>();
        app.requests.receive(id,1,Some(serde_json::from_value(json!({
            "source":"codex","more":false,"rows":rows,
            "summary":{"requests":6,"tokens":{"input":2538,"output":1026,"cacheRead":49152,"reasoning":512}}
        })).unwrap()));
        assert_eq!(app.requests.rows.len(),6);
        cx.notify();
    }))?;
    frame(path, "panel-requests", cx).await?;
    bounds("request-turn-3")?;
    hit("request-group-3", cx).await?;
    check(view, cx, "collapse request group", |_, _| {
        bounds("request-turn-3").is_err()
    })?;
    Ok(())
}

pub(super) async fn fresh(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let toggle = bounds("toggle-panel")?.center();
    hit("toggle-panel", cx).await?;
    frame(path, "surfaces", cx).await?;
    assert_eq!(bounds("close-side-panel")?.center(), toggle);
    assert!(bounds("surface-browser").is_err());
    check(
        view,
        cx,
        "first open skips the unavailable panes",
        |app, _| {
            app.pane == Some(Pane::Surfaces)
                && app.sessions[app.active].panel.tabs.is_empty()
                && app.surface_selected() == Some(Pane::Artifacts)
        },
    )?;
    key("f", cx).await?;
    check(view, cx, "no project, no Files shortcut", |app, cx| {
        app.pane == Some(Pane::Surfaces) && app.composer.value(cx).is_empty()
    })?;
    key("a", cx).await?;
    frame(path, "panel-artifacts", cx).await?;
    check(
        view,
        cx,
        "first usable tool opens on this computer",
        |app, _| app.pane == Some(Pane::Artifacts) && app.artifact_panel.scope_name() == "computer",
    )?;
    for (id, name) in [
        ("all", "all"),
        ("session", "session"),
        ("project", "project"),
        ("host", "computer"),
    ] {
        hit(&format!("panel-artifacts-{id}"), cx).await?;
        check(
            view,
            cx,
            "change the scope of the artifact list",
            |app, _| app.artifact_panel.scope_name() == name,
        )?;
    }
    hit("add-pane", cx).await?;
    frame(path, "surfaces-menu", cx).await?;
    check(
        view,
        cx,
        "add menu uses the same available rows",
        |app, _| app.layout.tabs_menu && app.surface_selected() == Some(Pane::Artifacts),
    )?;
    bounds("surface-artifacts")?;
    key("escape", cx).await?;
    check(view, cx, "escape keeps the current tab", |app, _| {
        !app.layout.tabs_menu && app.pane == Some(Pane::Artifacts)
    })?;
    hit("close-side-panel", cx).await?;
    wait_for("panel hide", view, cx, |app| app.glide.held().is_none()).await?;
    hit("toggle-panel", cx).await?;
    frame(path, "panel-restored", cx).await?;
    check(
        view,
        cx,
        "hide and reopen restores the same tool",
        |app, _| app.pane == Some(Pane::Artifacts),
    )?;
    let covered = cx.update(|window, cx| view.read(cx).panel_covers_chat(window))?;
    hit("add-pane", cx).await?;
    key("mod-l", cx).await?;
    check(view, cx, "focus shortcut dismisses the picker", |app, _| {
        !app.layout.tabs_menu && !app.tab_strip.used && (app.pane.is_none() == covered)
    })?;
    key("a", cx).await?;
    check(
        view,
        cx,
        "the composer receives the tool shortcut",
        |app, cx| app.composer.value(cx) == "a",
    )?;
    key("backspace", cx).await?;
    if covered {
        wait_for("show composer on narrow screen", view, cx, |app| {
            app.glide.held().is_none()
        })
        .await?;
        hit("toggle-panel", cx).await?;
        wait_for("restore narrow panel", view, cx, |app| {
            app.pane == Some(Pane::Artifacts)
        })
        .await?;
        // Simulate a resize after the last pointer event was in the main sheet.
        cx.update(|_, cx| view.update(cx, |app, _| app.tab_strip.used = false))?;
        key("mod-w", cx).await?;
    } else {
        hit("tab-close", cx).await?;
    }
    check(
        view,
        cx,
        "closing the last tab restores the list",
        |app, _| app.pane == Some(Pane::Surfaces) && app.sessions[app.active].panel.tabs.is_empty(),
    )?;
    key("escape", cx).await?;
    wait_for("picker closed", view, cx, |app| {
        app.pane.is_none() && app.glide.held().is_none()
    })
    .await?;
    Ok(())
}

pub(super) async fn many(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let owner = cx.update(|_, cx| view.read(cx).active)?;
    hit("add-pane", cx).await?;
    key("a", cx).await?;
    frame(path, "panel-many", cx).await?;
    check(
        view,
        cx,
        "existing tabs stay open under the new scope",
        |app, _| {
            app.pane == Some(Pane::Artifacts)
                && app.artifact_panel.scope_name() == "session"
                && app.sessions[owner].panel.tabs.len() > 5
        },
    )?;
    hit("panel-tabs-list", cx).await?;
    frame(path, "panel-tab-list", cx).await?;
    hit("tab-action-0", cx).await?;
    check(
        view,
        cx,
        "choose first tab from the overflow list",
        |app, _| app.pane == Some(app.sessions[owner].panel.tabs[0]),
    )?;
    let tabs = cx.update(|_, cx| view.read(cx).sessions[owner].panel.tabs.clone())?;
    let first = format!("tab-{:?}", tabs[0]);
    let second = format!("tab-{:?}", tabs[1]);
    drag(bounds(&first)?.center(), bounds(&second)?.center(), cx).await?;
    check(view, cx, "reorder only this conversation", |app, _| {
        app.sessions[owner].panel.tabs[0] == tabs[1]
            && app.sessions[owner].panel.tabs[1] == tabs[0]
            && app.pane == Some(tabs[0])
    })?;
    mouse(bounds(&second)?.center(), MouseButton::Middle, cx).await?;
    check(
        view,
        cx,
        "middle click closes the background tab",
        |app, _| app.pane == Some(tabs[0]) && !app.sessions[owner].panel.tabs.contains(&tabs[1]),
    )?;
    mouse(bounds(&first)?.center(), MouseButton::Right, cx).await?;
    frame(path, "panel-tab-actions", cx).await?;
    hit("tab-action-2", cx).await?;
    check(
        view,
        cx,
        "close tabs to right keeps the selected tool",
        |app, _| app.sessions[owner].panel.tabs == [tabs[0]] && app.pane == Some(tabs[0]),
    )?;
    hit("add-pane", cx).await?;
    key("g", cx).await?;
    check(view, cx, "G opens Git for a project", |app, _| {
        app.pane == Some(Pane::Git)
    })?;
    key("mod-w", cx).await?;
    cx.update(|window, cx| -> Result<()> {
        let keystroke = gpui::Keystroke::parse_with_os("secondary-w", cx.platform_info().os)?;
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke,
                is_held: true,
                prefer_character_input: false,
            }),
            cx,
        );
        Ok(())
    })??;
    check(
        view,
        cx,
        "holding the close shortcut keeps the left neighbor",
        |app, _| app.pane == Some(tabs[0]),
    )?;
    mouse(bounds(&first)?.center(), MouseButton::Right, cx).await?;
    bounds("tab-action-0")?;
    key("mod-l", cx).await?;
    key("x", cx).await?;
    if bounds("tab-action-0").is_ok() {
        return Err(
            std::io::Error::other("A tab menu survived focus returning to the composer").into(),
        );
    }
    key("mod-j", cx).await?;
    key("s", cx).await?;
    let side = cx.update(|window, cx| {
        view.update(cx, |app, cx| app.ensure_side_session(owner, window, cx))
    })?;
    check(
        view,
        cx,
        "typing in side chat leaves the main draft intact",
        |app, cx| {
            app.pane == Some(Pane::SideChat)
                && app.composer.value(cx) == "x"
                && side.read(cx).value().as_ref() == "s"
        },
    )?;
    frame(path, "sidechat-focus", cx).await?;
    key("mod-j", cx).await?;
    key("y", cx).await?;
    check(
        view,
        cx,
        "closing side chat restores the original draft",
        |app, cx| {
            app.pane.is_none()
                && app.composer.value(cx) == "xy"
                && side.read(cx).value().as_ref() == "s"
        },
    )?;
    key("backspace", cx).await?;
    key("backspace", cx).await?;
    wait_for("side chat closed", view, cx, |app| {
        app.glide.held().is_none()
    })
    .await?;
    session_details(path, view, cx).await
}

async fn session_details(
    path: &Path,
    view: &Entity<Workbench>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let (owner, previous_board) = cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            assert!(app.demo && app.live.is_none() && app.host.is_none());
            let owner = app.active;
            let s = &mut app.sessions[owner];
            let body = app.theme.tr(
                "[x] Check the report\n[>] Compare monthly totals\n[ ] Export the slides",
                "[x] 检查报告\n[>] 对比每月统计数据\n[ ] 导出幻灯片",
            );
            s.append([crate::Message::Tool {
                title: "Plan".into(),
                body: body.into(),
                info: None,
                expanded: false,
            }]);
            cx.notify();
            (owner, app.layout.board_last_open)
        })
    })?;
    super::wait_for_frame("session-plan", cx).await?;
    hit("header-plan", cx).await?;
    frame(path, "session-plan", cx).await?;
    let popup = bounds("header-popup")?;
    assert!(popup.top() > bounds("header-plan")?.bottom());
    key("escape", cx).await?;
    assert!(bounds("header-popup").is_err());
    hit("session-board", cx).await?;
    wait_for("floating board glide", view, cx, |app| {
        app.board_is_open(owner) && bounds("board-grip").is_ok()
    })
    .await?;
    frame(path, "floating-board", cx).await?;
    hit("floating-board-close", cx).await?;
    check(view, cx, "close the board in place", |app, _| {
        app.active == owner && !app.board_is_open(owner)
    })?;
    cx.update(|_, cx| {
        view.update(cx, |app, cx| {
            let s = &mut app.sessions[owner];
            s.invalidate_message_history();
            s.messages.pop();
            s.list.splice(s.messages.len()..s.messages.len() + 1, 0);
            app.layout.board_last_open = previous_board;
            cx.notify();
        })
    })?;
    Ok(())
}
