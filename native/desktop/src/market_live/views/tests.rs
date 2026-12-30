//! Unit tests for `crate::market_live::views` models, state machine, forms, tables, and charts.

use std::collections::{BTreeMap, HashMap};

use serde_json::json;

use super::{
    LoadedViewState, State, ViewEntry,
    form::FormRuntimeState,
    frame_window::protocol::{
        ERR_OPERATION_RESTRICTED, ERR_REQUEST_FAILED, FrameWindowEvent, SHELL_VIRTUAL_URL,
        WebResourceKind, encode_host_tell, is_allowed_initial_top_navigation,
        is_allowed_subframe_navigation, is_allowed_web_resource, is_valid_bridge_token,
        parse_frame_web_message, validate_open_inputs,
    },
    model::{
        FormProblem, FormValue, PluginChartSeries, PluginFormField, PluginPageBlock,
        PluginTableCell, PluginTableColumn, PluginTableRow, PluginTableSort, PluginValue,
        PluginValueStyle, PluginViewContent, ViewsPushEvent, WireFrameOpenResponse,
        WireFrameSayResponse, WirePluginSurface, WireProjectAddAsk, WireSlotItemsResponse,
        WireViewDecl, WireViewsActionResponse, WireViewsListResponse, chart_scale,
        column_aligns_end, donut_slices, form_field_problem, form_start_values,
        format_plugin_value, frame_stopped_copy, frame_theme_json, is_valid_http_url,
        missing_settings_words, read_number_input, sorted_table_rows, view_icon_name,
    },
    pick_default_view_id,
    slots::{
        DraftEditOutcome, SlotItemsCacheEntry, SlotItemsKey, apply_slot_draft_edit,
        build_slot_view_context, clamp_utf8_selection, is_item_slot, is_session_scoped_item_slot,
        normalize_slot_run_subject,
    },
};
use crate::ui::Theme;

#[test]
fn deserializes_all_view_kinds_and_unknown_fallback() {
    let list: PluginViewContent = serde_json::from_value(json!({
        "kind": "list",
        "scope": ["Workspace", "Open"],
        "rows": [{
            "id": "r1",
            "title": "Fix crash",
            "subtitle": "src/main.rs",
            "mono": true,
            "badges": [{"text": "P1", "tone": "danger"}],
            "progress": {"done": 40, "total": 100, "tone": "info"},
            "actions": [{"id": "open", "label": "Open", "open": {"view": "detail", "params": {"id": "1"}}}]
        }],
        "truncated": true
    }))
    .expect("list view");
    assert_eq!(list.scope(), &["Workspace", "Open"]);

    let detail: PluginViewContent = serde_json::from_value(json!({
        "kind": "detail",
        "title": "Issue #1",
        "fields": [{"label": "Author", "value": "alice", "mono": true}],
        "body": "# Details\n\nSome **markdown**."
    }))
    .expect("detail view");
    assert!(matches!(detail, PluginViewContent::Detail { .. }));

    let form: PluginViewContent = serde_json::from_value(json!({
        "kind": "form",
        "fields": [
            {"key": "enabled", "type": "switch", "label": "Enabled", "value": true},
            {"key": "env", "type": "choice", "label": "Env", "options": [{"value": "prod", "label": "Prod"}], "value": "prod"},
            {"key": "title", "type": "text", "label": "Title", "value": "", "maxLength": 100, "required": true},
            {"key": "limit", "type": "number", "label": "Limit", "value": 10, "min": 1, "max": 50},
            {"key": "tags", "type": "choices", "label": "Tags", "options": [{"value": "a", "label": "A"}], "value": ["a"]},
            {"key": "token", "type": "secret", "label": "Token", "maxLength": 200, "required": true},
            {"key": "endpoint", "type": "url", "label": "Endpoint", "value": "https://api.example.com"}
        ],
        "submit": {"id": "save", "label": "Save", "primary": true}
    }))
    .expect("form view");
    assert!(matches!(form, PluginViewContent::Form { .. }));

    let actions: PluginViewContent = serde_json::from_value(json!({
        "kind": "actions",
        "text": "Pick an action",
        "actions": [{"id": "sync", "label": "Sync now", "destructive": true, "confirm": "Continue?"}]
    }))
    .expect("actions view");
    assert!(matches!(actions, PluginViewContent::Actions { .. }));

    let page: PluginViewContent = serde_json::from_value(json!({
        "kind": "page",
        "standsIn": true,
        "blocks": [
            {"type": "heading", "text": "Overview", "level": 1},
            {"type": "text", "text": "Hello **world**", "muted": true},
            {"type": "stats", "items": [{"label": "Latency", "value": 420, "format": "duration"}]},
            {"type": "progress", "label": "Sync", "done": 3, "total": 4, "tone": "success"},
            {"type": "chart", "chart": "bar", "size": "medium", "labels": ["Mon", "Tue"], "series": [{"name": "Runs", "values": [3, 5]}]},
            {"type": "table", "id": "t1", "columns": [{"key": "name", "label": "Name", "sortable": true}], "rows": [{"id": "1", "cells": {"name": "Alpha"}}], "paging": {"page": 1, "pages": 3, "total": 25}},
            {"type": "list", "rows": []},
            {"type": "fields", "items": [{"label": "Region", "value": "us-east", "mono": true}]},
            {"type": "image", "alt": "Chart", "picture": null},
            {"type": "code", "code": "fn main() {}", "language": "rust"},
            {"type": "notice", "tone": "warning", "title": "Heads up", "text": "Check quota"},
            {"type": "tabs", "id": "tabs1", "tabs": [{"id": "a", "label": "A", "blocks": [{"type": "divider"}]}]},
            {"type": "columns", "columns": [{"width": 1, "blocks": [{"type": "divider"}]}, {"width": 2, "blocks": []}]},
            {"type": "form", "id": "f1", "fields": [{"key": "q", "type": "text", "label": "Query", "value": ""}], "submit": {"id": "go", "label": "Go"}},
            {"type": "buttons", "actions": [{"id": "b1", "label": "Run"}]},
            {"type": "disclosure", "title": "More", "open": true, "blocks": []},
            {"type": "divider"},
            {"type": "empty", "title": "Empty"},
            {"type": "future-block-v2", "foo": 123}
        ]
    }))
    .expect("page view");
    if let PluginViewContent::Page {
        blocks, stands_in, ..
    } = page
    {
        assert!(stands_in);
        assert_eq!(blocks.len(), 19);
        assert!(matches!(blocks.last(), Some(PluginPageBlock::Unknown)));
    } else {
        panic!("expected page variant");
    }

    let custom: PluginViewContent = serde_json::from_value(json!({
        "kind": "custom",
        "html": "<h1>Custom</h1>"
    }))
    .expect("custom view");
    assert!(custom.is_custom());

    let unknown: PluginViewContent = serde_json::from_value(json!({
        "kind": "hologram-v9"
    }))
    .expect("unknown kind fallback");
    assert!(matches!(unknown, PluginViewContent::Unknown));
}

#[test]
fn deserializes_views_list_and_push_events() {
    let list: WireViewsListResponse = serde_json::from_value(json!({
        "action": "views.list",
        "locale": "zh-CN",
        "plugins": [{
            "pluginId": "p0123456789ab",
            "name": "tracker",
            "title": "问题追踪",
            "enabled": true,
            "state": "needsSetup",
            "missingSettings": [{"key": "token", "title": "API 令牌"}],
            "settings": [
                {"key": "token", "title": "API 令牌", "description": "个人访问令牌"},
                {"key": "workspace", "title": "工作区"}
            ],
            "views": [{"id": "issues", "kind": "list", "title": "问题列表", "pane": true}],
            "actions": [{"id": "new", "title": "新建"}],
            "slots": [{"slot": "sidebar.page", "id": "main", "title": "主页面", "view": "issues"}]
        }, {
            "pluginId": "p111111111111",
            "name": "quiet",
            "title": "静默插件",
            "enabled": false,
            "settings": [{"key": "endpoint", "title": "接口地址", "description": "自定义地址"}]
        }],
        "badges": {"p0123456789ab": {"main": 4}},
        "pendingProjectAdds": []
    }))
    .expect("views.list");
    assert_eq!(list.plugins.len(), 2);
    assert_eq!(list.plugins[0].slots.len(), 1);
    assert_eq!(list.plugins[0].settings.len(), 2);
    assert_eq!(list.plugins[0].settings[0].key, "token");
    assert_eq!(
        list.plugins[0].settings[0].description.as_deref(),
        Some("个人访问令牌")
    );
    assert!(!list.plugins[1].enabled);
    assert_eq!(list.plugins[1].settings.len(), 1);
    assert_eq!(list.plugins[1].settings[0].key, "endpoint");
    assert_eq!(
        missing_settings_words(&list.plugins[0].missing_settings, true),
        "API 令牌"
    );

    // Backward compatibility: responses omitting `settings` still deserialize cleanly.
    let legacy: WireViewsListResponse = serde_json::from_value(json!({
        "action": "views.list",
        "plugins": [{
            "pluginId": "p0123456789ab",
            "name": "tracker",
            "title": "Tracker",
            "enabled": true
        }]
    }))
    .expect("legacy views.list without settings");
    assert!(legacy.plugins[0].settings.is_empty());

    let mut state = State {
        pending_setting_focus: Some(("p0123456789ab".into(), "token".into())),
        ..State::default()
    };
    assert_eq!(
        state.pending_setting_focus_for("p0123456789ab"),
        Some("token")
    );
    assert_eq!(state.pending_setting_focus_for("other"), None);
    state.clear_on_disconnect();
    assert_eq!(state.pending_setting_focus_for("p0123456789ab"), None);

    let ui_ev: ViewsPushEvent = serde_json::from_value(json!({
        "event": "views.ui",
        "pluginId": "p0123456789ab",
        "title": "Tracker",
        "request": {"kind": "view", "view": "issues", "params": {"tab": "open"}, "clicked": false}
    }))
    .expect("views.ui event");
    assert!(matches!(ui_ev, ViewsPushEvent::Ui { .. }));
}

#[test]
fn navigation_stack_and_project_add_queue_work() {
    let mut state = State::default();
    let e1 = ViewEntry::simple("p0123456789ab".into(), "issues".into(), BTreeMap::new());
    let e2 = ViewEntry::simple(
        "p0123456789ab".into(),
        "issue".into(),
        BTreeMap::from([("id".into(), "42".into())]),
    );

    state.replace_stack(e1.clone());
    assert_eq!(state.stack_depth(), 1);
    assert_eq!(state.current_entry(), Some(&e1));

    state.push_entry(e2.clone());
    assert_eq!(state.stack_depth(), 2);
    assert_eq!(state.current_entry(), Some(&e2));

    assert!(state.pop_entry());
    assert_eq!(state.stack_depth(), 1);
    assert_eq!(state.current_entry(), Some(&e1));
    assert!(!state.pop_entry());

    let ask = WireProjectAddAsk {
        request_id: "req-1".into(),
        plugin_id: "p0123456789ab".into(),
        plugin_name: "tracker".into(),
        plugin_title: "Tracker".into(),
        path: "/repo".into(),
        folder_name: "repo".into(),
        name: "Repo".into(),
        custom_name: false,
        reason: Some("Index repo".into()),
        host_name: "Local".into(),
        expires_at: 9_999_999_999_999,
    };
    state.upsert_project_add(ask.clone());
    state.upsert_project_add(ask);
    assert_eq!(state.project_add_queue.len(), 1);
    state.remove_project_add("req-1");
    assert!(state.project_add_queue.is_empty());
}

#[test]
fn form_validation_and_runtime_values_match_upstream() {
    let fields = vec![
        PluginFormField::Text {
            key: "title".into(),
            label: "Title".into(),
            description: None,
            value: "".into(),
            placeholder: None,
            max_length: 100,
            required: true,
            lines: None,
        },
        PluginFormField::Number {
            key: "count".into(),
            label: "Count".into(),
            description: None,
            value: Some(5.),
            min: Some(1.),
            max: Some(10.),
            step: Some(1.),
            unit: None,
            required: true,
        },
        PluginFormField::Url {
            key: "hook".into(),
            label: "Webhook".into(),
            description: None,
            value: "ftp://bad".into(),
            placeholder: None,
            required: false,
        },
    ];

    let start = form_start_values(&fields);
    assert_eq!(start.get("count"), Some(&FormValue::Number(Some(5.))));

    assert_eq!(read_number_input(""), Ok(None));
    assert_eq!(read_number_input("42.5"), Ok(Some(42.5)));
    assert!(read_number_input("abc").is_err());
    assert!(is_valid_http_url("https://kettu.sh/hooks"));
    assert!(!is_valid_http_url("javascript:alert(1)"));

    let mut form = FormRuntimeState::default();
    assert!(form.is_incomplete(&fields));

    assert_eq!(
        form_field_problem(&fields[1], Some(&FormValue::Number(Some(0.))), Some("0")),
        Some(FormProblem::Least)
    );
    assert_eq!(
        form_field_problem(&fields[1], Some(&FormValue::Number(Some(20.))), Some("20")),
        Some(FormProblem::Most)
    );
    assert_eq!(
        form_field_problem(&fields[2], Some(&FormValue::Text("ftp://bad".into())), None),
        Some(FormProblem::Url)
    );

    form.touched
        .insert("title".into(), FormValue::Text("Bug fix".into()));
    form.touched.insert(
        "hook".into(),
        FormValue::Text("https://example.com/hook".into()),
    );
    assert!(!form.is_incomplete(&fields));
    let payload = form.values_json(&fields);
    assert_eq!(payload["title"], "Bug fix");
    assert_eq!(payload["count"], 5.0);
    assert_eq!(payload["hook"], "https://example.com/hook");
}

#[test]
fn table_sorting_alignment_and_chart_models_work() {
    let col_num = PluginTableColumn {
        key: "cost".into(),
        label: "Cost".into(),
        format: Some("currency".into()),
        unit: Some("USD".into()),
        align: None,
        sortable: true,
        mono: false,
    };
    let rows = vec![
        PluginTableRow {
            id: "r1".into(),
            cells: HashMap::from([(
                "cost".into(),
                PluginTableCell::Plain(PluginValue::Number(20.)),
            )]),
            actions: vec![],
        },
        PluginTableRow {
            id: "r2".into(),
            cells: HashMap::new(),
            actions: vec![],
        },
        PluginTableRow {
            id: "r3".into(),
            cells: HashMap::from([(
                "cost".into(),
                PluginTableCell::Plain(PluginValue::Number(5.)),
            )]),
            actions: vec![],
        },
    ];
    assert!(column_aligns_end(&col_num, &rows));
    let asc = sorted_table_rows(
        &rows,
        &PluginTableSort {
            column: "cost".into(),
            descending: false,
        },
    );
    assert_eq!(
        asc.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["r3", "r1", "r2"]
    );

    let scale = chart_scale(
        "stacked-bar",
        &[
            PluginChartSeries {
                name: "A".into(),
                values: vec![Some(10.), Some(20.)],
            },
            PluginChartSeries {
                name: "B".into(),
                values: vec![Some(5.), Some(15.)],
            },
        ],
        2,
        4,
    );
    assert!(scale.max >= 35.);
    assert_eq!(scale.min, 0.);

    let labels: Vec<String> = (1..=7).map(|i| format!("S{i}")).collect();
    let vals: Vec<Option<f64>> = vec![
        Some(10.),
        Some(50.),
        Some(20.),
        Some(30.),
        Some(40.),
        Some(5.),
        Some(5.),
    ];
    let slices = donut_slices(&labels, &vals, "Other");
    assert_eq!(slices.len(), 6);
    assert_eq!(slices[0].name, "S2");
    assert_eq!(slices[5].name, "Other");
    assert!((slices[5].value - 10.).abs() < 1e-6);
}

#[test]
fn value_formatting_icons_and_default_view_picker() {
    let pct = format_plugin_value(
        &PluginValue::Number(0.425),
        &PluginValueStyle {
            format: Some("percent".into()),
            unit: None,
        },
        0,
        false,
    );
    assert_eq!(pct, "42.5%");

    let compact_zh = format_plugin_value(
        &PluginValue::Number(25_000.),
        &PluginValueStyle {
            format: Some("compact".into()),
            unit: None,
        },
        0,
        true,
    );
    assert_eq!(compact_zh, "2.5万");

    let bytes = format_plugin_value(
        &PluginValue::Number(2048.),
        &PluginValueStyle {
            format: Some("bytes".into()),
            unit: None,
        },
        0,
        false,
    );
    assert_eq!(bytes, "2 KB");

    for token in [
        "alert",
        "bell",
        "branch",
        "bug",
        "calendar",
        "chart",
        "check",
        "clock",
        "code",
        "comment",
        "database",
        "file",
        "flag",
        "folder",
        "globe",
        "info",
        "link",
        "list",
        "lock",
        "mail",
        "play",
        "plus",
        "pull-request",
        "reload",
        "rocket",
        "search",
        "settings",
        "sparkles",
        "star",
        "tag",
        "tool",
        "trash",
        "user",
    ] {
        assert!(
            view_icon_name(Some(token)).is_some(),
            "missing icon {token}"
        );
    }

    let surf = WirePluginSurface {
        plugin_id: "p0123456789ab".into(),
        name: "demo".into(),
        title: "Demo".into(),
        description: String::new(),
        version: None,
        enabled: true,
        state: "ready".into(),
        script_state: None,
        status: None,
        revision: "abc".into(),
        missing_settings: vec![],
        settings: vec![],
        views: vec![
            WireViewDecl {
                id: "custom-ui".into(),
                kind: "custom".into(),
                title: "Custom".into(),
                description: None,
                icon: None,
                pane: false,
                page: true,
                fallback: Some("home".into()),
            },
            WireViewDecl {
                id: "home".into(),
                kind: "page".into(),
                title: "Home".into(),
                description: None,
                icon: None,
                pane: false,
                page: true,
                fallback: None,
            },
        ],
        actions: vec![],
        slots: vec![],
    };
    assert_eq!(pick_default_view_id(&surf).as_deref(), Some("home"));
}

#[test]
fn deserializes_frame_and_slot_responses_and_events() {
    let open: WireFrameOpenResponse = serde_json::from_value(json!({
        "action": "views.frameOpen",
        "pluginId": "p0123456789ab",
        "viewId": "board",
        "ok": true,
        "frame": "f_0123456789abcdef",
        "pluginTitle": "Demo",
        "viewTitle": "Board",
        "document": "<!doctype html><html></html>",
        "bridgeToken": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "fallbackViewId": "plain"
    }))
    .expect("frameOpen");
    assert!(open.ok);
    assert_eq!(open.frame.as_deref(), Some("f_0123456789abcdef"));
    assert_eq!(open.fallback_view_id.as_deref(), Some("plain"));

    let say: WireFrameSayResponse = serde_json::from_value(json!({
        "action": "views.frameSay",
        "frame": "f_0123456789abcdef",
        "ok": false,
        "error": { "code": "too_many", "detail": "rate limit" }
    }))
    .expect("frameSay");
    assert!(!say.ok);
    assert_eq!(
        say.error.as_ref().map(|e| e.code.as_str()),
        Some("too_many")
    );

    let slot_resp: WireSlotItemsResponse = serde_json::from_value(json!({
        "action": "views.slotItems",
        "pluginId": "p0123456789ab",
        "entryId": "status",
        "sessionId": "sess-1",
        "ok": true,
        "refreshSeconds": 30,
        "items": [{ "id": "i1", "text": "3 builds", "value": "ok", "tone": "success" }]
    }))
    .expect("slotItems");
    assert!(slot_resp.ok);
    assert_eq!(slot_resp.session_id.as_deref(), Some("sess-1"));
    assert_eq!(slot_resp.refresh_seconds, Some(30));
    assert_eq!(slot_resp.items.len(), 1);
    assert_eq!(slot_resp.items[0].text, "3 builds");

    let told: ViewsPushEvent = serde_json::from_value(json!({
        "event": "views.frameTold",
        "frames": ["f_1", "f_2"],
        "message": "{\"count\":5}"
    }))
    .expect("frameTold");
    match told {
        ViewsPushEvent::FrameTold { frames, message } => {
            assert_eq!(frames, vec!["f_1", "f_2"]);
            assert_eq!(message, "{\"count\":5}");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let slot_ev: ViewsPushEvent = serde_json::from_value(json!({
        "event": "views.slotItems",
        "pluginId": "p0123456789ab",
        "entryId": "status",
        "sessionId": "sess-1",
        "shows": { "items": [{ "text": "Ready" }], "refreshSeconds": 60 },
        "again": true
    }))
    .expect("slotItems event");
    match slot_ev {
        ViewsPushEvent::SlotItems {
            plugin_id,
            entry_id,
            session_id,
            shows,
            again,
        } => {
            assert_eq!(plugin_id, "p0123456789ab");
            assert_eq!(entry_id, "status");
            assert_eq!(session_id.as_deref(), Some("sess-1"));
            assert!(again);
            assert_eq!(shows.expect("shows").items.len(), 1);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let page_refresh: PluginViewContent = serde_json::from_value(json!({
        "kind": "page",
        "refreshSeconds": 30,
        "blocks": []
    }))
    .expect("page refresh");
    assert_eq!(page_refresh.refresh_seconds(), Some(30));

    let dark_theme = Theme {
        dark: true,
        zh: true,
        ui: 13.,
        prose: 14.,
        reduce_motion: false,
        reduce_transparency: false,
    };
    let theme_json = frame_theme_json(true);
    assert_eq!(theme_json["mode"], "dark");
    assert!(theme_json["tokens"]["--bg-app"].is_string());
    assert_eq!(theme_json["tokens"]["--bg-sidebar"], "#0e0e10");
    assert_eq!(
        theme_json["tokens"]["--bg-selected"],
        "rgb(255 255 255 / 8%)"
    );
    let light = frame_theme_json(false);
    assert_eq!(light["mode"], "light");
    assert_eq!(light["tokens"]["--text-primary"], "#383838");
    for key in ["--font-mono", "--series-1", "--radius-md", "--ui-scale"] {
        assert!(light["tokens"][key].is_string());
        assert_eq!(theme_json["tokens"][key], light["tokens"][key]);
    }
    let (stop_t, _) = frame_stopped_copy("hung", dark_theme);
    assert!(!stop_t.is_empty());
}

#[test]
fn frame_window_protocol_validates_security_boundaries() {
    let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let wrong = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    assert!(is_valid_bridge_token(token));
    assert!(!is_valid_bridge_token("SHORT"));
    assert!(!is_valid_bridge_token(&token.to_uppercase()));

    assert!(validate_open_inputs("<!doctype html><html></html>", token).is_ok());
    assert_eq!(validate_open_inputs("   ", token), Err(ERR_REQUEST_FAILED));
    assert_eq!(
        validate_open_inputs("<html>\0</html>", token),
        Err(ERR_REQUEST_FAILED)
    );

    assert!(is_allowed_initial_top_navigation(
        SHELL_VIRTUAL_URL,
        true,
        false,
        false
    ));
    assert!(!is_allowed_initial_top_navigation(
        "about:blank",
        true,
        false,
        false
    ));
    assert!(!is_allowed_initial_top_navigation(
        "https://evil.example",
        true,
        false,
        false
    ));
    assert!(!is_allowed_initial_top_navigation(
        SHELL_VIRTUAL_URL,
        false,
        false,
        false
    ));
    assert!(is_allowed_subframe_navigation("about:srcdoc", false));
    assert!(!is_allowed_subframe_navigation(
        "https://evil.example",
        false
    ));

    assert!(is_allowed_web_resource(
        "about:srcdoc",
        WebResourceKind::Document
    ));
    assert!(is_allowed_web_resource(
        "data:image/png;base64,AA==",
        WebResourceKind::Image
    ));
    assert!(is_allowed_web_resource(
        "blob:null/123",
        WebResourceKind::Media
    ));
    assert!(!is_allowed_web_resource(
        "https://cdn.example/app.js",
        WebResourceKind::Other
    ));

    let msg_live = json!({ "token": token, "data": { "t": "live" } }).to_string();
    assert_eq!(
        parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg_live, token),
        Ok(FrameWindowEvent::Live)
    );

    let msg_say = json!({
        "token": token,
        "data": { "t": "message", "json": "{\"ok\":true}", "clicked": true }
    })
    .to_string();
    assert_eq!(
        parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg_say, token),
        Ok(FrameWindowEvent::Say {
            json: "{\"ok\":true}".to_owned(),
            clicked: true
        })
    );

    let msg_bad_origin = json!({ "token": token, "data": { "t": "live" } }).to_string();
    assert_eq!(
        parse_frame_web_message(
            "https://evil.example",
            SHELL_VIRTUAL_URL,
            &msg_bad_origin,
            token
        ),
        Err(ERR_OPERATION_RESTRICTED)
    );

    let msg_bad_token = json!({ "token": wrong, "data": { "t": "live" } }).to_string();
    assert_eq!(
        parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg_bad_token, token),
        Err(ERR_OPERATION_RESTRICTED)
    );

    let msg_stopped =
        json!({ "token": token, "data": { "t": "stopped", "why": "flood" } }).to_string();
    assert_eq!(
        parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg_stopped, token),
        Ok(FrameWindowEvent::Stopped {
            reason: "flood".to_owned()
        })
    );

    let encoded = encode_host_tell(token, &json!({ "t": "message", "json": "{}" })).expect("tell");
    let parsed: serde_json::Value = serde_json::from_str(&encoded).expect("json");
    assert_eq!(parsed["token"], token);
    assert_eq!(parsed["data"]["t"], "message");
}

#[test]
fn loaded_view_state_is_compact_and_disconnect_recovers_cleanly() {
    assert!(
        std::mem::size_of::<LoadedViewState>() <= 64,
        "LoadedViewState should box PluginViewContent to avoid large enum variants"
    );

    let mut state = State {
        surfaces_loaded: true,
        ..Default::default()
    };
    state.surfaces.push(WirePluginSurface {
        plugin_id: "p0123456789ab".into(),
        name: "demo".into(),
        title: "Demo".into(),
        description: String::new(),
        version: None,
        enabled: true,
        state: "ready".into(),
        script_state: None,
        status: None,
        revision: "r1".into(),
        missing_settings: vec![],
        settings: vec![],
        views: vec![],
        actions: vec![],
        slots: vec![],
    });
    state.replace_stack(ViewEntry::simple(
        "p0123456789ab".into(),
        "home".into(),
        BTreeMap::new(),
    ));
    assert!(matches!(state.view_state, Some(LoadedViewState::Loading)));

    state.clear_on_disconnect();
    assert!(!state.surfaces_loaded);
    assert!(state.surfaces.is_empty());
    assert!(matches!(
        state.view_state,
        Some(LoadedViewState::Error(ref err)) if err.code == "request_failed"
    ));

    state.view_state = Some(LoadedViewState::Ready {
        view: Box::new(PluginViewContent::Actions {
            scope: vec![],
            refresh_seconds: Some(30),
            stands_in: false,
            text: None,
            actions: vec![],
        }),
        fallback_view_id: None,
        revision: 1,
        stale: false,
    });
    state.clear_on_disconnect();
    assert!(matches!(
        state.view_state,
        Some(LoadedViewState::Ready { stale: true, .. })
    ));
}

#[test]
fn form_untouched_writeback_preserves_edits_and_skips_secrets() {
    let text_field = PluginFormField::Text {
        key: "title".into(),
        label: "Title".into(),
        description: None,
        required: false,
        value: "Server v2".into(),
        placeholder: None,
        max_length: 100,
        lines: None,
    };
    let num_field = PluginFormField::Number {
        key: "limit".into(),
        label: "Limit".into(),
        description: None,
        required: false,
        value: Some(42.),
        min: None,
        max: None,
        step: None,
        unit: None,
    };
    let secret_field = PluginFormField::Secret {
        key: "token".into(),
        label: "Token".into(),
        description: None,
        required: false,
        placeholder: None,
        max_length: 100,
    };
    let fields = vec![text_field.clone(), num_field.clone(), secret_field.clone()];

    let mut form = FormRuntimeState::default();
    let eff = form.effective_values(&fields);
    assert_eq!(
        form.untouched_sync_value(&text_field, eff.get("title")),
        Some("Server v2".into())
    );
    assert_eq!(
        form.untouched_sync_value(&num_field, eff.get("limit")),
        Some("42".into())
    );
    assert_eq!(
        form.untouched_sync_value(&secret_field, eff.get("token")),
        None
    );

    form.touched
        .insert("title".into(), FormValue::Text("User draft".into()));
    form.typed_numbers.insert("limit".into(), "abc".into());
    let eff2 = form.effective_values(&fields);
    assert_eq!(
        form.untouched_sync_value(&text_field, eff2.get("title")),
        None
    );
    assert_eq!(
        form.untouched_sync_value(&num_field, eff2.get("limit")),
        None
    );

    form.reset_for_revision(2);
    let eff3 = form.effective_values(&fields);
    assert_eq!(
        form.untouched_sync_value(&text_field, eff3.get("title")),
        Some("Server v2".into())
    );
}

#[test]
fn slot_subject_normalization_draft_writeback_and_view_contexts() {
    assert!(is_item_slot("statusbar.item"));
    assert!(is_item_slot("board.status"));
    assert!(is_item_slot("tray.widget"));
    assert!(is_item_slot("island.item"));
    assert!(!is_item_slot("composer.action"));
    assert!(is_session_scoped_item_slot("board.status"));
    assert!(is_session_scoped_item_slot("statusbar.item"));
    assert!(!is_session_scoped_item_slot("tray.widget"));

    let null_norm = normalize_slot_run_subject(serde_json::Value::Null, Some("sess-1"), Some("hi"));
    assert_eq!(null_norm.subject, json!({ "kind": "window" }));
    assert_eq!(null_norm.session_id.as_deref(), Some("sess-1"));
    assert!(!null_norm.is_draft_target);

    let draft_norm = normalize_slot_run_subject(
        json!({ "kind": "draft" }),
        Some("sess-1"),
        Some("Line 1\nLine 2\r\n\tLine 3"),
    );
    assert!(draft_norm.is_draft_target);
    assert_eq!(draft_norm.subject["kind"], "draft");
    assert_eq!(draft_norm.subject["text"], "Line 1\nLine 2\r\n\tLine 3");
    assert_eq!(draft_norm.session_id.as_deref(), Some("sess-1"));

    let unstarted = json!({"kind":"draft","text":"hello","projectPath":"/work/new"});
    let draft = normalize_slot_run_subject(unstarted.clone(), None, None);
    assert_eq!(draft.subject, unstarted);
    let existing = normalize_slot_run_subject(unstarted, Some("session-1"), None);
    assert!(existing.subject.get("projectPath").is_none());

    let sess_norm = normalize_slot_run_subject(
        json!({ "kind": "session", "id": "sess-remote-9" }),
        Some("sess-1"),
        None,
    );
    assert_eq!(sess_norm.session_id.as_deref(), Some("sess-remote-9"));
    assert_eq!(
        sess_norm.subject,
        json!({ "kind": "session", "id": "sess-remote-9" })
    );

    let item_norm = normalize_slot_run_subject(
        json!({ "kind": "item", "id": "row-7", "sessionId": "sess-board-2" }),
        Some("sess-1"),
        None,
    );
    assert!(item_norm.is_item_click);
    assert_eq!(item_norm.session_id.as_deref(), Some("sess-board-2"));
    assert_eq!(item_norm.subject, json!({ "kind": "item", "id": "row-7" }));

    assert_eq!(
        apply_slot_draft_edit("hello", "hello", 5..5, false, Some(" world"), None),
        DraftEditOutcome::Apply {
            text: "hello world".into(),
            caret: 11
        }
    );
    assert_eq!(
        apply_slot_draft_edit("hello world", "hello world", 0..5, false, Some("hi"), None),
        DraftEditOutcome::Apply {
            text: "hi world".into(),
            caret: 2
        }
    );
    assert_eq!(
        apply_slot_draft_edit("hello", "hello", 2..4, false, None, Some("rewritten")),
        DraftEditOutcome::Apply {
            text: "rewritten".into(),
            caret: 9
        }
    );
    assert_eq!(
        apply_slot_draft_edit("hello", "hello", 0..5, false, Some(" + tail"), Some("base")),
        DraftEditOutcome::Apply {
            text: "base + tail".into(),
            caret: 11
        }
    );
    assert_eq!(
        apply_slot_draft_edit("hello", "hello!", 5..5, false, Some(" world"), None),
        DraftEditOutcome::Drifted
    );
    assert_eq!(
        apply_slot_draft_edit("hello", "hello", 5..5, true, None, Some("rewritten")),
        DraftEditOutcome::Composing
    );

    // Emoji & CJK multi-byte UTF-8 caret/selection safety.
    let emoji_draft = "你好🚀世界";
    let rocket_end = "你好🚀".len();
    assert_eq!(
        clamp_utf8_selection(emoji_draft, (rocket_end - 1)..(rocket_end + 1)),
        "你好".len()..rocket_end
    );
    assert_eq!(
        apply_slot_draft_edit(
            emoji_draft,
            emoji_draft,
            rocket_end..rocket_end,
            false,
            Some("👨‍👩‍👧‍👦"),
            None,
        ),
        DraftEditOutcome::Apply {
            text: "你好🚀👨‍👩‍👧‍👦世界".into(),
            caret: rocket_end + "👨‍👩‍👧‍👦".len()
        }
    );

    let tool_ctx = build_slot_view_context(
        "thread.tool-card",
        "tool-ui",
        &json!({ "callId": "call-42", "sessionId": "sess-7", "params": { "mode": "full" } }),
        Some("sess-1"),
        None,
    );
    assert_eq!(tool_ctx.session_id.as_deref(), Some("sess-7"));
    assert_eq!(
        tool_ctx.params.get("mode").map(String::as_str),
        Some("full")
    );
    assert_eq!(
        tool_ctx.about,
        Some(json!({
            "kind": "tool",
            "entry": "tool-ui",
            "sessionId": "sess-7",
            "callId": "call-42"
        }))
    );

    let file_ctx = build_slot_view_context(
        "file.preview",
        "csv-view",
        &json!({ "path": "data/report.csv", "projectPath": "/repo" }),
        Some("sess-3"),
        None,
    );
    assert_eq!(file_ctx.project_path.as_deref(), Some("/repo"));
    assert_eq!(
        file_ctx.about,
        Some(json!({
            "kind": "file",
            "entry": "csv-view",
            "projectPath": "/repo",
            "path": "data/report.csv",
            "sessionId": "sess-3"
        }))
    );

    let fence_ctx = build_slot_view_context(
        "code.fence",
        "mermaid-ui",
        &json!({ "language": "mermaid", "code": "graph TD\nA-->B\n" }),
        Some("sess-3"),
        None,
    );
    assert_eq!(
        fence_ctx.about,
        Some(json!({
            "kind": "code",
            "entry": "mermaid-ui",
            "language": "mermaid",
            "code": "graph TD\nA-->B\n"
        }))
    );

    let action_resp: WireViewsActionResponse = serde_json::from_value(json!({
        "action": "views.slotRun",
        "pluginId": "p0123456789ab",
        "entryId": "rewrite",
        "ok": true,
        "notice": "Rewritten",
        "insert": "\n- item",
        "replace": "Draft v2"
    }))
    .expect("slotRun response");
    assert_eq!(action_resp.insert.as_deref(), Some("\n- item"));
    assert_eq!(action_resp.replace.as_deref(), Some("Draft v2"));

    let mut st = State::default();
    let key = SlotItemsKey {
        plugin_id: "p0123456789ab".into(),
        entry_id: "board-status".into(),
        session_id: Some("sess-1".into()),
    };
    st.slot_items.insert(
        key.clone(),
        SlotItemsCacheEntry {
            items: vec![],
            raw_items: vec![json!({ "id": "b1", "text": "Green" })],
            refresh_after_ms: Some(1_000),
            invalidated: false,
        },
    );
    st.slot_items_reads.insert(key.clone(), 1);
    st.open = true;
    st.replace_stack(ViewEntry::simple(
        "p0123456789ab".into(),
        "issues".into(),
        BTreeMap::new(),
    ));
    st.view_state = Some(LoadedViewState::Ready {
        view: Box::new(PluginViewContent::List {
            scope: vec![],
            refresh_seconds: None,
            stands_in: false,
            actions: vec![],
            groups: vec![],
            rows: vec![],
            truncated: false,
            empty: None,
        }),
        fallback_view_id: None,
        revision: 1,
        stale: false,
    });
    // Switching sessions on the same host preserves cached slot items and marks active view due.
    st.rebind_row(2);
    assert!(st.slot_items.contains_key(&key));
    assert_eq!(st.slot_items_reads.get(&key), Some(&1));
    assert!(st.owed_refresh);

    // Hot-reload / disable prunes disabled or missing-setup plugins' slot items cleanly.
    let disabled_surf = WirePluginSurface {
        plugin_id: "p0123456789ab".into(),
        name: "demo".into(),
        title: "Demo".into(),
        description: String::new(),
        version: None,
        enabled: false,
        state: "disabled".into(),
        script_state: None,
        status: None,
        revision: "r2".into(),
        missing_settings: vec![],
        settings: vec![],
        views: vec![],
        actions: vec![],
        slots: vec![],
    };
    st.prune_slot_items_for_surfaces_state(&[disabled_surf]);
    assert!(st.slot_items.is_empty());
    assert!(st.slot_items_reads.is_empty());

    // Live clock detection for `since` / `until` views.
    let live_list: PluginViewContent = serde_json::from_value(json!({
        "kind": "list",
        "rows": [{ "id": "r1", "title": "Build", "since": 1_700_000_000_000u64 }]
    }))
    .expect("live list");
    assert!(live_list.has_live_clock());

    let live_page: PluginViewContent = serde_json::from_value(json!({
        "kind": "page",
        "blocks": [{
            "type": "disclosure",
            "title": "Jobs",
            "blocks": [{ "type": "progress", "since": 1_700_000_000_000u64 }]
        }]
    }))
    .expect("live page");
    assert!(live_page.has_live_clock());

    let static_page: PluginViewContent = serde_json::from_value(json!({
        "kind": "page",
        "blocks": [{ "type": "divider" }]
    }))
    .expect("static page");
    assert!(!static_page.has_live_clock());

    st.slot_items.insert(
        key.clone(),
        SlotItemsCacheEntry {
            items: vec![],
            raw_items: vec![json!({ "id": "b1", "text": "Green" })],
            refresh_after_ms: Some(1_000),
            invalidated: false,
        },
    );
    st.slot_items_reads.insert(key, 1);
    st.clear_on_disconnect();
    assert!(st.slot_items.is_empty());
    assert!(st.slot_items_reads.is_empty());
}

#[test]
fn plugin_code_block_preserves_embedded_backtick_fences_without_truncation() {
    use super::blocks::normalize_code_language;

    assert_eq!(
        normalize_code_language(Some("  rust  ")),
        Some("rust".into())
    );
    assert_eq!(
        normalize_code_language(Some("ts title=demo")),
        Some("ts".into())
    );
    assert_eq!(normalize_code_language(Some("   ")), None);
    assert_eq!(normalize_code_language(None), None);

    // Direct highlighting preserves triple/quadruple backtick fences verbatim with zero splitting.
    let code_with_fences =
        "# Prompt template\n```markdown\nExample:\n````rust\nfn main() {}\n````\n```\nAfter fence";
    let lines = kettu_markdown::syntax::highlight_code(
        normalize_code_language(Some("markdown")).as_deref(),
        code_with_fences,
    );
    let reconstructed: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        reconstructed.join("\n"),
        code_with_fences,
        "code block content with embedded ``` and ```` fences must remain intact"
    );
}

#[test]
fn plugin_view_host_mode_routing_separates_pane_standalone_page_and_marketplace() {
    use super::{ViewHostMode, resolve_view_host_mode};
    use crate::Page;

    // 1. sidebar.page always routes to standalone Page::PluginView regardless of current page.
    assert_eq!(
        resolve_view_host_mode(Page::Chat, false, true, false, false),
        ViewHostMode::StandalonePage
    );
    assert_eq!(
        resolve_view_host_mode(Page::Marketplace, true, true, true, true),
        ViewHostMode::StandalonePage
    );

    // 2. pane: true views always route to session side panel Pane::Plugin (even from Marketplace).
    assert_eq!(
        resolve_view_host_mode(Page::Chat, false, false, true, false),
        ViewHostMode::SidePane
    );
    assert_eq!(
        resolve_view_host_mode(Page::Marketplace, true, false, true, false),
        ViewHostMode::SidePane
    );

    // 3. Standalone page: true opened outside Marketplace routes to Page::PluginView.
    assert_eq!(
        resolve_view_host_mode(Page::Chat, false, false, false, true),
        ViewHostMode::StandalonePage
    );

    // 4. Drill-down while already on Page::PluginView stays on Page::PluginView.
    assert_eq!(
        resolve_view_host_mode(Page::PluginView, false, false, false, false),
        ViewHostMode::StandalonePage
    );

    // 5. Non-pane views opened inside Marketplace stay inside Marketplace views.
    assert_eq!(
        resolve_view_host_mode(Page::Marketplace, true, false, false, false),
        ViewHostMode::Marketplace
    );

    // 6. Opening standalone/side-pane state never mutates Marketplace `open` flag.
    let mut state = State::default();
    assert!(!state.open);
    state.host_mode = ViewHostMode::StandalonePage;
    state.standalone_entry = Some(ViewEntry::simple(
        "acme".into(),
        "dashboard".into(),
        BTreeMap::new(),
    ));
    state.standalone_sidebar_key = Some("acme:dash".into());
    assert!(!state.open);
    assert_eq!(state.host_mode, ViewHostMode::StandalonePage);
}
