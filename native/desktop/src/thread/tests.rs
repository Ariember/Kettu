use std::sync::Arc;

use gpui::{Bounds, ListAlignment, ListOffset, ListState, StyledText, point, px, size};

use crate::{Message, settings::Settings, ui::Theme};

use super::{
    CopiedTarget, ThreadState, ToolRowPlan, active_turn_start, anchor_list_before_collapse,
    assistant_closes_turn, assistant_owns_turn_changes,
    cards::{
        ToolStatus, described_tool, inspect_tool, selection_pill_origin, summarize_tool_group,
        tool_has_expandable_body, tool_has_real_body, tool_selectable_texts,
    },
    is_groupable_tool,
    markdown::{CachedMarkdown, MdBlockKind, build_code_block_data, code_block_is_folded},
    message_gap,
    quote::{QuoteDraftResult, format_quote_block, merge_quote_into_draft, normalize_quote_text},
    selection::{AnchorSpan, PaintedSegment, SelectableId, SelectionState, TextPoint, word_bounds},
    sync_list_count, turn_changes, turn_changes_end, turn_reply_text,
};

fn test_theme() -> Theme {
    Theme {
        dark: true,
        zh: false,
        ui: 13.0,
        prose: 14.0,
        reduce_motion: false,
        reduce_transparency: false,
    }
}

#[test]
fn thread_code_tracks_prose_code_preference_and_zoom() {
    let mut t = test_theme();
    let mut settings = Settings::default();
    settings.sync_typography_to_theme(&mut t);
    assert_eq!(super::markdown::thread_code_size(t, &settings), 11.5);
    let mut doc = CachedMarkdown::default();
    doc.sync("**Status**: **`check`** 迁移");
    let MdBlockKind::Paragraph(text) = &doc.blocks[0].kind else {
        panic!("expected paragraph");
    };
    let code = text.inline_runs(t, &settings).unwrap();
    assert_eq!(code.ranges.len(), 1);
    assert_eq!(&text.raw_text[code.ranges[0].clone()], "check");
    assert!((code.size(px(t.prose)) - px(12.134)).abs() < px(0.001));
    assert!((code.size(px(15.)) - px(13.)).abs() < px(0.001));
    settings.text_size = 17;
    settings.code_size = 13;
    settings.zoom_pct = 150;
    settings.sync_typography_to_theme(&mut t);
    assert_eq!(super::markdown::thread_code_size(t, &settings), 21.75);
    let code = text.inline_runs(t, &settings).unwrap();
    assert!((code.size(px(t.prose)) - px(22.3)).abs() < px(0.001));
}

fn links(doc: &CachedMarkdown) -> Vec<&str> {
    doc.blocks
        .iter()
        .filter_map(|block| {
            if let MdBlockKind::Paragraph(data) = &block.kind {
                Some(data)
            } else {
                None
            }
        })
        .flat_map(|p| p.links.iter().map(|link| link.url.as_ref()))
        .collect()
}

#[test]
fn streamed_definitions_revisit_earlier_shortcut_and_explicit_links() {
    for link in ["[docs]", "[guide][docs]", "[docs][]"] {
        let source = format!("{link}\n\none\n\ntwo\n\nthree\n\n[docs]: https://example.org/guide");
        let mut doc = CachedMarkdown::default();
        for (i, ch) in source.char_indices() {
            doc.sync(&source[..i + ch.len_utf8()]);
        }
        assert_eq!(links(&doc), ["https://example.org/guide"]);
        doc.sync(&format!("{source}\n\n[docs]"));
        assert_eq!(
            links(&doc),
            ["https://example.org/guide", "https://example.org/guide"]
        );
    }
}

#[test]
fn corrections_of_the_same_length_and_trailing_fences_are_visible() {
    let mut doc = CachedMarkdown::default();
    doc.sync("猫\n\nfirst\n\n~~~rs\nlet x=0;");
    assert!(doc.unclosed_fence);
    doc.sync("鸟\n\nfirst\n\n~~~rs\nlet x=0;");
    let mut segments = vec![];
    doc.collect_segments(0, &mut segments);
    assert_eq!(segments[0].raw_text.as_ref(), "鸟");
    doc.sync("鸟\n\nfirst\n\n~~~rs\nlet x=0;\n~~~\n");
    assert!(!doc.unclosed_fence);
}

#[test]
fn prepending_pages_preserves_utf8_selection_and_expansion_in_its_session() {
    let mut thread = ThreadState {
        last_active: Some(1),
        ..Default::default()
    };
    let point = |msg_ix, byte_ix| TextPoint {
        node: SelectableId { msg_ix, seg_ix: 0 },
        byte_ix,
    };
    {
        let mut selected = thread.selection.borrow_mut();
        selected.anchor = Some(point(2, 3));
        selected.head = Some(point(1, 3));
    }
    thread.code_wrap.insert((1, 2, 0));
    thread.code_wrap.insert((0, 2, 0));
    thread.code_fold_overrides.insert((1, 2, 0), true);
    thread.live_streamed_msgs.insert((1, 2));
    thread.tool_show_all.insert((1, 3), true);
    thread.manual_tools.insert((1, 3), true);
    thread.open_groups.insert((1, 1), true);
    thread.changed(1, 0, 60);
    assert!(thread.code_wrap.contains(&(1, 62, 0)));
    assert!(thread.code_wrap.contains(&(0, 2, 0)));
    assert_eq!(thread.code_fold_overrides.get(&(1, 62, 0)), Some(&true));
    assert!(thread.live_streamed_msgs.contains(&(1, 62)));
    assert_eq!(thread.tool_show_all.get(&(1, 63)), Some(&true));
    assert_eq!(thread.manual_tools.get(&(1, 63)), Some(&true));
    assert_eq!(thread.open_groups.get(&(1, 61)), Some(&true));
    let mut segments = Vec::new();
    let mut doc = CachedMarkdown::default();
    doc.sync("你好");
    doc.collect_segments(61, &mut segments);
    doc.sync("世界");
    doc.collect_segments(62, &mut segments);
    assert_eq!(
        thread.selection.borrow().extract_selected_text(&segments),
        "好\n\n世"
    );
}

#[test]
fn inline_code_pad_bytes_are_stripped_and_cjk_word_bounds_stay_utf8_safe() {
    let mut doc = CachedMarkdown::default();
    doc.sync("Publish on `kettu.page` or `中文.md`.");
    let mut segments = Vec::new();
    doc.collect_segments(0, &mut segments);
    assert_eq!(segments.len(), 1);
    assert!(!segments[0].pad_bytes.is_empty());

    let mut sel = SelectionState {
        anchor: Some(TextPoint {
            node: SelectableId {
                msg_ix: 0,
                seg_ix: 0,
            },
            byte_ix: 0,
        }),
        head: Some(TextPoint {
            node: SelectableId {
                msg_ix: 0,
                seg_ix: 0,
            },
            byte_ix: segments[0].raw_text.len(),
        }),
        ..Default::default()
    };
    assert_eq!(
        sel.extract_selected_text(&segments),
        "Publish on kettu.page or 中文.md."
    );

    let text = "check_in 打卡!";
    assert_eq!(word_bounds(text, 2, &[]), (0, 8));
    let cjk_ix = text.find('打').expect("cjk index");
    assert_eq!(
        word_bounds(text, cjk_ix, &[]),
        (cjk_ix, cjk_ix + '打'.len_utf8() * 2)
    );

    sel.clamp_len(0);
    assert!(!sel.has_selection());
}

#[test]
fn folded_quote_drag_and_multi_click_stop_at_the_visible_utf8_boundary() {
    let node = SelectableId {
        msg_ix: 2,
        seg_ix: 0,
    };
    let visible = "first\nsecond\nthird\n中文";
    let full = format!("{visible}隐藏\nlast");
    let mut sel = SelectionState {
        painted: vec![PaintedSegment {
            node,
            bounds: Bounds::new(point(px(10.), px(20.)), size(px(100.), px(80.))),
            layout: super::selection::Layout::Plain(StyledText::new(full.clone()).layout().clone()),
            raw_text: full.clone().into(),
            visible_end: visible.len(),
            pad_bytes: Arc::from([]),
            links: Arc::from([]),
        }],
        ..Default::default()
    };
    let below = point(px(34.), px(102.));
    assert!(sel.hit_point(below, false).is_none());
    let end = sel.hit_point(below, true).unwrap();
    assert_eq!(end.byte_ix, visible.len());
    sel.select_word_at(end);
    assert_eq!(sel.extract_selected_text(&[]), "中文");
    sel.select_segment_at(end);
    assert_eq!(sel.extract_selected_text(&[]), visible);
    sel.painted[0].visible_end = full.len();
    sel.select_segment_at(end);
    assert_eq!(sel.extract_selected_text(&[]), full);
}

#[test]
fn selection_pill_anchor_clamps_to_viewport_and_hides_when_scrolled_out() {
    let node = |msg_ix| SelectableId { msg_ix, seg_ix: 0 };
    let layout = StyledText::new("visible middle").layout().clone();
    let mut sel = SelectionState {
        viewport_bounds: Bounds::new(point(px(0.0), px(100.0)), size(px(600.0), px(400.0))),
        anchor: Some(TextPoint {
            node: node(1),
            byte_ix: 0,
        }),
        head: Some(TextPoint {
            node: node(3),
            byte_ix: 5,
        }),
        painted: vec![PaintedSegment {
            node: node(2),
            bounds: Bounds::new(point(px(40.0), px(180.0)), size(px(300.0), px(40.0))),
            layout: super::selection::Layout::Plain(layout),
            raw_text: "visible middle".into(),
            visible_end: "visible middle".len(),
            pad_bytes: Arc::from([]),
            links: Arc::from([]),
        }],
        ..Default::default()
    };
    let span = sel.pill_anchor_span().expect("visible segment fallback");
    assert_eq!(span.top, px(180.0));
    assert_eq!(span.left, px(40.0));
    assert_eq!(span.right, px(340.0));
    assert_eq!(span.bottom, px(202.0));

    sel.painted[0].bounds = Bounds::new(point(px(40.0), px(20.0)), size(px(300.0), px(200.0)));
    let clamped = sel
        .pill_anchor_span()
        .expect("partially visible segment clamps to viewport top");
    assert_eq!(clamped.top, px(108.0));
    assert_eq!(clamped.bottom, px(130.0));

    sel.painted[0].bounds = Bounds::new(point(px(40.0), px(20.0)), size(px(300.0), px(30.0)));
    assert!(sel.pill_anchor_span().is_none());
}

#[test]
fn thinking_mode_auto_expand_tools_and_empty_tool_honesty() {
    let t = test_theme();
    for sentinel in ["", "   ", "Running...", "Running…", "Failed", "Cancelled"] {
        assert!(!tool_has_real_body(sentinel));
    }
    assert_eq!(
        inspect_tool("Run tests", "Failed", false, t).status,
        ToolStatus::Failed
    );
    assert_eq!(
        inspect_tool("Run tests", "Cancelled", false, t).status,
        ToolStatus::Cancelled
    );
    assert_eq!(
        inspect_tool("Read a.ts", "Running...", true, t).status,
        ToolStatus::Running
    );

    let mut settings = Settings::default();
    let mut thread = ThreadState::default();
    let mut messages = vec![
        Message::User("Check DST".into()),
        Message::Tool {
            title: "Thinking".into(),
            body: "Comparing UTC vs local day boundaries.".into(),
            info: None,
            expanded: false,
        },
    ];

    settings.thinking_mode = 0;
    assert!(thread.effective_tool_expanded(0, 1, &messages, true, &settings));
    messages.push(Message::Tool {
        title: "Read src/calendar.ts".into(),
        body: "export const dayKey = () => {}".into(),
        info: None,
        expanded: false,
    });
    assert!(!thread.effective_tool_expanded(0, 1, &messages, true, &settings));
    assert!(!thread.effective_tool_expanded(0, 1, &messages, false, &settings));

    settings.thinking_mode = 1;
    assert!(thread.effective_tool_expanded(0, 1, &messages, false, &settings));
    thread.manual_tools.insert((0, 1), false);
    assert!(!thread.effective_tool_expanded(0, 1, &messages, false, &settings));
    thread.manual_tools.clear();
    settings.thinking_mode = 2;
    assert!(!thread.effective_tool_expanded(0, 1, &messages, false, &settings));

    settings.auto_expand_tools = true;
    settings.auto_expand_depth = 1;
    assert!(thread.effective_tool_expanded(0, 2, &messages, false, &settings));
    messages.push(Message::Tool {
        title: "Bash".into(),
        body: "Failed".into(),
        info: None,
        expanded: true,
    });
    assert!(!thread.effective_tool_expanded(0, 3, &messages, false, &settings));
}

#[test]
fn tool_jump_reserves_the_header_at_fractional_scale() {
    for (scale, height) in [(1., 32.), (1.25, 40.), (1.5, 48.)] {
        let header = px(super::cards::ToolMetrics::new(scale).header);
        assert_eq!(header, px(height));
        let adjust = |offset| super::reveal_adjustment(px(offset), header);
        assert_eq!(adjust(-0.000015259), Some(px(-height)));
        assert_eq!(adjust(0.), Some(px(-height)));
        assert_eq!(adjust(7.), Some(px(7. - height)));
        assert_eq!(adjust(height), None);
        assert_eq!(adjust(-1.), None);
    }
}

#[test]
fn sticky_header_moves_out_with_its_group() {
    for (scale, height, footer) in [(1., 32., 37.), (1.5, 48., 51.)] {
        let metrics = super::cards::ToolMetrics::new(scale);
        assert_eq!(metrics.footer(), footer);
        let offset = |remaining| super::sticky_offset(remaining, px(metrics.header));
        assert_eq!(offset(None), Some(px(0.)));
        assert_eq!(offset(Some(px(160.))), Some(px(0.)));
        assert_eq!(offset(Some(px(height - 7.))), Some(px(-7.)));
        assert_eq!(offset(Some(px(0.))), None);
        assert_eq!(offset(Some(px(-20.))), None);
    }
}

#[test]
fn tool_row_pass_handles_reverse_layout_and_manual_changes_in_the_next_frame() {
    let mut thread = ThreadState::default();
    let settings = Settings::default();
    let tool = || Message::Tool {
        title: "Read".into(),
        body: "contents".into(),
        info: None,
        expanded: false,
    };
    let messages = [tool(), tool(), Message::User("Next".into()), tool(), tool()];
    for (running, manual, pinned) in [
        (false, false, false),
        (true, true, false),
        (false, true, false),
        (false, false, true),
    ] {
        thread.open_groups.insert((0, 0), manual);
        thread.manual_tools.insert((0, 0), pinned);
        let pass = super::ToolRows::default();
        for ix in [4, 3, 2, 1, 0, 1, 4, 0] {
            assert_eq!(
                thread.resolve_tool_row_in_pass(0, &messages, ix, running, &settings, &pass),
                thread.resolve_tool_row(0, &messages, ix, running, &settings),
            );
        }
        assert_eq!(
            matches!(
                thread.resolve_tool_row_in_pass(0, &messages, 1, running, &settings, &pass),
                ToolRowPlan::UnfoldedGroupItem {
                    show_header: false,
                    ..
                }
            ),
            manual || pinned
        );
    }
}

#[test]
fn default_grouping_keeps_live_and_complete_runs_compact_and_separates_turns() {
    let thread = ThreadState::default();
    let settings = Settings::default();
    let tool = || Message::Tool {
        title: "Read".into(),
        body: "contents".into(),
        info: None,
        expanded: false,
    };
    let messages = [
        Message::User("First".into()),
        tool(),
        tool(),
        Message::Assistant("Done".into()),
        Message::User("Next".into()),
        tool(),
        tool(),
    ];
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 1, true, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 1,
            run_end: 2
        },
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 2, true, &settings),
        ToolRowPlan::FoldedGroupHidden,
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages[..6], 5, true, &settings),
        ToolRowPlan::Standalone {
            expanded: false,
            is_running_step: true,
        },
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 5, true, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 5,
            run_end: 6
        },
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 6, true, &settings),
        ToolRowPlan::FoldedGroupHidden,
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 5, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 5,
            run_end: 6
        },
    );
}

#[test]
fn live_tool_groups_stop_at_plans_compactions_permissions_and_messages() {
    let thread = ThreadState::default();
    let settings = Settings::default();
    let step = |title: &str| Message::Tool {
        title: title.into(),
        body: "Details".into(),
        info: None,
        expanded: false,
    };
    for boundary in [
        step("Plan"),
        step("Compaction (completed)"),
        Message::Subagent {
            session_id: "child".into(),
        },
        Message::Permission {
            title: "Review".into(),
            detail: "Details".into(),
            approved: None,
        },
        Message::Assistant("Next".into()),
    ] {
        let messages = [
            step("Read"),
            step("Read"),
            boundary,
            step("Read"),
            step("Read"),
        ];
        for start in [0, 3] {
            assert_eq!(
                thread.resolve_tool_row(0, &messages, start, true, &settings),
                ToolRowPlan::FoldedGroupSummary {
                    run_start: start,
                    run_end: start + 1,
                }
            );
        }
    }
}

#[test]
fn changes_merge_same_paths_only_for_completed_edits_of_this_turn() {
    use crate::session::{FileChange, ToolInfo};
    let edit = |path: &str, status: &str, created: bool, diff: &str| Message::Tool {
        title: "Edit".into(),
        body: diff.into(),
        info: Some(Arc::new(ToolInfo {
            kind: "edit".into(),
            status: status.into(),
            path: Some(path.into()),
            changes: vec![FileChange {
                path: path.into(),
                created,
                additions: 1,
                deletions: usize::from(!created),
                preview: diff.into(),
            }],
            ..Default::default()
        })),
        expanded: false,
    };
    let history = [
        edit("old.ts", "completed", true, "+ earlier"),
        Message::User("Next".into()),
        edit("a/new.ts", "completed", true, "+ new"),
        Message::Assistant("Progress".into()),
        edit("b/new.ts", "completed", false, "- different\n+ path"),
        edit("a/new.ts", "completed", false, "- new\n+ fixed"),
        edit("a/new.ts", "failed", false, "+ failed"),
    ];
    let changes = super::turn_changes(&history);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].path, "a/new.ts");
    assert_eq!(changes[1].path, "b/new.ts");
    assert!(changes[0].created);
    assert_eq!(changes[0].preview, "+ new\n- new\n+ fixed");
    assert_eq!((changes[0].additions, changes[0].deletions), (2, 1));
    let mut thread = ThreadState::default();
    thread.changed(0, 0, 0);
    thread.sessions[0]
        .changes_by_reply
        .insert(history.len(), changes);
    thread.changed(0, history.len() + 1, 0);
    assert_eq!(thread.sessions[0].changes_by_reply.len(), 1);
    thread.changed(0, 0, 32);
    assert!(thread.sessions[0].changes_by_reply.is_empty());
}

#[test]
fn pending_search_hit_survives_an_older_page_before_the_first_frame() {
    let mut thread = ThreadState::default();
    thread.request_reveal(2, 13);
    thread.changed(1, 0, 10);
    assert_eq!(thread.sessions[2].reveal, Some(13));
    thread.changed(2, 0, 60);
    assert_eq!(thread.sessions[2].reveal, Some(73));
}

#[test]
fn long_prompt_expansion_follows_history_and_expires_on_replacement() {
    let mut thread = ThreadState::default();
    thread.changed(0, 0, 0);
    thread.sessions[0].expanded_prompts.extend([2, 5]);
    thread.changed(1, 0, 10);
    thread.changed(0, 3, 10);
    assert_eq!(thread.sessions[0].expanded_prompts, [2, 15].into());
    thread.changed(0, 15, 0);
    assert_eq!(thread.sessions[0].expanded_prompts, [2].into());
}

#[test]
fn collapse_after_turn_keeps_live_runs_auto_expanded_and_folds_finished_runs() {
    let t = test_theme();
    let mut settings = Settings::default();
    settings.collapse_after_turn = true;
    settings.auto_expand_tools = true;
    settings.auto_expand_depth = 1;
    settings.thinking_mode = 1;
    let mut thread = ThreadState::default();

    let single = vec![
        Message::User("Read file".into()),
        Message::Tool {
            title: "Read src/report.ts".into(),
            body: "const x = 1".into(),
            info: None,
            expanded: false,
        },
        Message::Assistant("Done.".into()),
    ];
    assert!(matches!(
        thread.resolve_tool_row(0, &single, 1, false, &settings),
        ToolRowPlan::Standalone {
            expanded: false,
            ..
        }
    ));

    let multi = vec![
        Message::User("Fix calendar".into()),
        Message::Tool {
            title: "Thinking".into(),
            body: "Inspecting calendar diff.".into(),
            info: None,
            expanded: false,
        },
        Message::Tool {
            title: "Edit src/calendar.ts".into(),
            body: "@@ -1,2 +1,3 @@\n-const utc = true\n+const local = true\n+export { local }"
                .into(),
            info: None,
            expanded: false,
        },
        Message::Tool {
            title: "Run pnpm test".into(),
            body: "Failed".into(),
            info: None,
            expanded: false,
        },
        Message::Assistant("Updated calendar.".into()),
    ];

    for ix in [1, 2] {
        assert_eq!(
            thread.resolve_tool_row(0, &multi, ix, true, &settings),
            ToolRowPlan::UnfoldedGroupItem {
                run_start: 1,
                run_end: 3,
                show_header: ix == 1,
                expanded: true,
                is_running_step: false,
            }
        );
    }

    assert_eq!(
        thread.resolve_tool_row(0, &multi, 1, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 1,
            run_end: 3
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &multi, 2, false, &settings),
        ToolRowPlan::FoldedGroupHidden
    );
    assert_eq!(
        thread.resolve_tool_row(0, &multi, 3, false, &settings),
        ToolRowPlan::FoldedGroupHidden
    );

    let summary = summarize_tool_group(&multi, 1, 3, false, t);
    assert_eq!(summary.thought_count, 1);
    assert_eq!(summary.tool_count, 2);
    assert_eq!(summary.failed_count, 1);
    assert_eq!((summary.adds, summary.dels), (2, 1));
    assert_eq!(summary.label(t), "Thought · Used 2 tools");

    let folded_segs = thread.collect_range_segments(0, &multi, false, &settings, 0..=4);
    assert_eq!(folded_segs.len(), 2);

    thread.open_groups.insert((0, 1), true);
    assert!(matches!(
        thread.resolve_tool_row(0, &multi, 1, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            show_header: true,
            ..
        }
    ));
    assert!(matches!(
        thread.resolve_tool_row(0, &multi, 2, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            show_header: false,
            ..
        }
    ));

    settings.collapse_after_turn = false;
    assert!(matches!(
        thread.resolve_tool_row(0, &multi, 2, false, &settings),
        ToolRowPlan::UnfoldedGroupItem { expanded: true, .. }
    ));
}

#[test]
fn collapse_scroll_anchor_snaps_mid_item_offset_and_large_history_extracts_slice() {
    let list = ListState::new(20, ListAlignment::Bottom, px(540.0));
    list.scroll_to(ListOffset {
        item_ix: 4,
        offset_in_item: px(260.0),
    });
    assert!(!list.is_following_tail());
    assert!(!anchor_list_before_collapse(&list, 6, 8));
    assert_eq!(list.logical_scroll_top().item_ix, 4);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(260.0));

    assert!(anchor_list_before_collapse(&list, 3, 5));
    assert_eq!(list.logical_scroll_top().item_ix, 3);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(0.0));

    let session = crate::session::large_history(test_theme());
    assert_eq!(session.messages.len(), 5000);
    let thread = ThreadState::default();
    let settings = Settings::default();
    let segs = thread.collect_range_segments(0, &session.messages, false, &settings, 4998..=4999);
    assert!(!segs.is_empty());
    assert!(segs.len() <= 4);
    let sel = SelectionState {
        anchor: Some(TextPoint {
            node: segs[0].node,
            byte_ix: 0,
        }),
        head: Some(TextPoint {
            node: segs.last().expect("last").node,
            byte_ix: segs.last().expect("last").raw_text.len(),
        }),
        ..Default::default()
    };
    let extracted = sel.extract_selected_text(&segs);
    assert!(extracted.contains("Report 2500"));
    assert!(extracted.contains("Week 2500"));
}

#[test]
fn quote_formatting_handles_multiline_markdown_non_ascii_and_draft_limits() {
    assert_eq!(normalize_quote_text("  \r\n\t  "), "");
    assert_eq!(format_quote_block("   \n\n  "), None);

    let md = "  ## 标题 🦊\r\n\r\n\r\n> nested quote\r\n```rs\nlet x = 1;\n```\n\n- item 1\n  ";
    let block = format_quote_block(md).expect("formatted quote");
    assert_eq!(
        block,
        "> ## 标题 🦊\n>\n> > nested quote\n> ```rs\n> let x = 1;\n> ```\n>\n> - item 1"
    );

    assert_eq!(
        merge_quote_into_draft("", "第一行\n\n第二行", None),
        QuoteDraftResult::Merged("> 第一行\n>\n> 第二行\n\n".into())
    );
    // Preserve leading indentation and avoid quadruple newlines on repeated quotes.
    assert_eq!(
        merge_quote_into_draft("  已有草稿 🦊\n\n", "引用内容", None),
        QuoteDraftResult::Merged("  已有草稿 🦊\n\n> 引用内容\n\n".into())
    );

    // Surrogate-pair emoji counts as 2 UTF-16 code units.
    let emoji = "🦊";
    let expected = "> 🦊\n\n";
    let exact_units = expected.encode_utf16().count();
    assert_eq!(exact_units, 6);
    assert_eq!(
        merge_quote_into_draft("", emoji, Some(exact_units)),
        QuoteDraftResult::Merged(expected.into())
    );
    assert_eq!(
        merge_quote_into_draft("", emoji, Some(exact_units - 1)),
        QuoteDraftResult::TooLong
    );
}

#[test]
fn selection_overlay_origin_centers_flips_and_clamps_in_narrow_viewports() {
    let vp = Bounds::new(point(px(20.0), px(100.0)), size(px(300.0), px(400.0)));
    let pill = size(px(140.0), px(30.0));

    // Normal placement: centered horizontally and 6px above selection.
    let mid = AnchorSpan {
        left: px(120.0),
        right: px(220.0),
        top: px(240.0),
        bottom: px(260.0),
    };
    let origin = selection_pill_origin(mid, pill, vp);
    assert_eq!(origin, point(px(100.0), px(204.0)));

    // Near top edge: flips below selection.
    let near_top = AnchorSpan {
        left: px(120.0),
        right: px(220.0),
        top: px(110.0),
        bottom: px(130.0),
    };
    assert_eq!(
        selection_pill_origin(near_top, pill, vp),
        point(px(100.0), px(136.0))
    );

    // Near right edge in a narrow pane: clamped inside right padding.
    let narrow_vp = Bounds::new(point(px(0.0), px(0.0)), size(px(180.0), px(200.0)));
    let right_span = AnchorSpan {
        left: px(150.0),
        right: px(175.0),
        top: px(80.0),
        bottom: px(100.0),
    };
    assert_eq!(
        selection_pill_origin(right_span, pill, narrow_vp),
        point(px(32.0), px(44.0))
    );

    // Cross-message painted fallback separates distinct messages with a blank line,
    // and quoted_mark shifts on prepended pages.
    let layout = StyledText::new("第一条").layout().clone();
    let mut thread = ThreadState {
        last_active: Some(0),
        ..Default::default()
    };
    {
        let mut sel = thread.selection.borrow_mut();
        sel.anchor = Some(TextPoint {
            node: SelectableId {
                msg_ix: 1,
                seg_ix: 0,
            },
            byte_ix: 0,
        });
        sel.head = Some(TextPoint {
            node: SelectableId {
                msg_ix: 2,
                seg_ix: 0,
            },
            byte_ix: "第二条".len(),
        });
        sel.quoted_mark = sel.ordered_range();
        sel.painted = vec![
            PaintedSegment {
                node: SelectableId {
                    msg_ix: 1,
                    seg_ix: 0,
                },
                bounds: Bounds::new(point(px(0.0), px(120.0)), size(px(100.0), px(20.0))),
                layout: super::selection::Layout::Plain(layout.clone()),
                raw_text: "第一条".into(),
                visible_end: "第一条".len(),
                pad_bytes: Arc::from([]),
                links: Arc::from([]),
            },
            PaintedSegment {
                node: SelectableId {
                    msg_ix: 2,
                    seg_ix: 0,
                },
                bounds: Bounds::new(point(px(0.0), px(160.0)), size(px(100.0), px(20.0))),
                layout: super::selection::Layout::Plain(layout),
                raw_text: "第二条".into(),
                visible_end: "第二条".len(),
                pad_bytes: Arc::from([]),
                links: Arc::from([]),
            },
        ];
        assert_eq!(sel.extract_selected_text(&[]), "第一条\n\n第二条");
        sel.dragging = true;
        assert!(sel.pill_anchor_span().is_none());
    }
    thread.changed(0, 0, 10);
    assert_eq!(
        thread
            .selection
            .borrow()
            .quoted_mark
            .map(|(s, e)| (s.node.msg_ix, e.node.msg_ix)),
        Some((11, 12))
    );
}

#[test]
fn assistant_turn_closing_and_reply_text_join_multi_segment_turns() {
    let tool = || Message::Tool {
        title: "Read a.rs".into(),
        body: "fn main() {}".into(),
        info: None,
        expanded: false,
    };
    let messages = vec![
        Message::User("Turn 1".into()),
        Message::Assistant("Part 1".into()),
        tool(),
        Message::Assistant("Part 2".into()),
        tool(),
        Message::User("Turn 2".into()),
        Message::Assistant("Streaming…".into()),
    ];

    assert!(!assistant_closes_turn(&messages, 1, true, false));
    assert!(assistant_closes_turn(&messages, 3, true, false));
    assert_eq!(turn_reply_text(&messages, 3), "Part 1\n\nPart 2");
    assert_eq!(turn_changes_end(&messages, 3), 5);

    // Active running turn does not close until finished.
    assert!(!assistant_closes_turn(&messages, 6, true, false));
    assert!(!assistant_closes_turn(&messages, 6, false, true));
    assert!(assistant_closes_turn(&messages, 6, false, false));
    assert_eq!(turn_reply_text(&messages, 6), "Streaming…");
}

#[test]
fn background_ended_marker_splits_rounds_and_keeps_turn_changes_on_final_reply() {
    let edit = |path: &str| Message::Tool {
        title: format!("Edit {path}"),
        body: String::new(),
        info: Some(Arc::new(crate::session::ToolInfo {
            kind: "edit".into(),
            status: "completed".into(),
            path: Some(path.into()),
            changes: vec![crate::session::FileChange {
                path: path.into(),
                created: false,
                additions: 1,
                deletions: 0,
                preview: "+line".into(),
            }],
            ..Default::default()
        })),
        expanded: false,
    };
    let marker = Message::Marker {
        text: "后台任务结束".into(),
        round_break: true,
    };
    let messages = vec![
        Message::User("按推荐的".into()),
        edit("src/a.rs"),
        Message::Assistant("正在等待单元测试执行完成".into()),
        marker.clone(),
        edit("src/b.rs"),
        Message::Assistant("校验全部通过".into()),
    ];

    assert!(!is_groupable_tool(&marker));
    assert_eq!(
        message_gap(&messages[2], false, &messages[3], false),
        px(14.0)
    );
    assert_eq!(
        message_gap(&messages[3], false, &messages[4], false),
        px(14.0)
    );
    assert_eq!(active_turn_start(&messages, true), Some(4));

    // Round 1 closes at the background-ended marker even while round 2 is running.
    assert!(assistant_closes_turn(&messages, 2, true, false));
    assert!(assistant_owns_turn_changes(&messages, 2, true, false));
    assert_eq!(turn_changes_end(&messages, 2), 3);
    assert_eq!(turn_changes(&messages[..3]).len(), 1);
    assert_eq!(turn_reply_text(&messages, 2), "正在等待单元测试执行完成");

    // Once round 2 finishes, turn changes attach only to round 2 and include both rounds.
    assert!(assistant_closes_turn(&messages, 5, false, false));
    assert!(!assistant_owns_turn_changes(&messages, 2, false, false));
    assert!(assistant_owns_turn_changes(&messages, 5, false, false));
    assert_eq!(turn_changes_end(&messages, 5), 6);
    let paths: Vec<_> = turn_changes(&messages[..6])
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(paths, vec!["src/a.rs", "src/b.rs"]);
    assert_eq!(turn_reply_text(&messages, 5), "校验全部通过");

    // Non-round-break markers (restarted / runsOn) do not split an assistant turn.
    let restarted = vec![
        Message::User("hi".into()),
        Message::Assistant("before".into()),
        Message::Marker {
            text: "Session restarted".into(),
            round_break: false,
        },
        Message::Assistant("after".into()),
    ];
    assert!(!assistant_closes_turn(&restarted, 1, false, false));
    assert!(assistant_closes_turn(&restarted, 3, false, false));
    assert_eq!(turn_reply_text(&restarted, 3), "before\n\nafter");
}

#[test]
fn scroll_anchor_helpers_preserve_position_on_append_and_turn_collapse() {
    let list = ListState::new(6, ListAlignment::Top, px(540.0));
    list.pause_following_tail();
    list.scroll_to(ListOffset {
        item_ix: 2,
        offset_in_item: px(44.0),
    });

    // Incremental count sync keeps the reading anchor intact.
    sync_list_count(&list, 10);
    assert_eq!(list.item_count(), 10);
    assert_eq!(list.logical_scroll_top().item_ix, 2);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(44.0));

    // When a finished turn folds a tool run that holds the top anchor, snap to run_start.
    let mut settings = Settings::default();
    settings.collapse_after_turn = true;
    settings.auto_expand_tools = true;
    let thread = ThreadState::default();
    let tool = || Message::Tool {
        title: "Read".into(),
        body: "content".into(),
        info: None,
        expanded: false,
    };
    let messages = vec![
        Message::User("Run".into()),
        tool(),
        tool(),
        tool(),
        Message::Assistant("Done".into()),
    ];
    thread.anchor_finished_turn_runs(0, &messages, 1, &settings, &list);
    assert_eq!(list.logical_scroll_top().item_ix, 1);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(0.0));

    // Clearing selection also clears selection copy state without dropping message copy state.
    let mut state = ThreadState {
        copied: Some((CopiedTarget::Selection, 1)),
        ..ThreadState::default()
    };
    state.clear_selection();
    assert!(state.copied.is_none());
    state.copied = Some((CopiedTarget::Message(0, 1), 2));
    state.clear_selection();
    assert_eq!(state.copied, Some((CopiedTarget::Message(0, 1), 2)));
}

#[test]
fn memory_steps_share_tool_runs_but_never_expand_raw_review_details() {
    use crate::session::ToolInfo;
    let step = |op: &str, status: &str| {
        let info = serde_json::from_value::<ToolInfo>(serde_json::json!({
            "kind":"other", "status":"completed", "path":null, "changes":[],
            "review":{
                "kind":"memory", "status":status, "op":op, "digest":"a".repeat(64),
                "memory":{"step":true, "layer":"project", "title":"Files / Windows"}
            }
        }))
        .unwrap();
        Message::Tool {
            title: "Memory".into(),
            body: "Layer: Project".into(),
            info: Some(Arc::new(info)),
            expanded: false,
        }
    };
    let messages = [step("update", "applied"), step("forget", "undone")];
    let mut t = test_theme();
    for (i, msg) in messages.iter().enumerate() {
        assert!(is_groupable_tool(msg));
        let Message::Tool {
            title,
            body,
            info: Some(info),
            ..
        } = msg
        else {
            unreachable!()
        };
        assert!(!tool_has_expandable_body(title, body, Some(info), false));
        let meta = described_tool(title, body, info, t);
        assert_eq!(meta.verb.as_ref(), ["Updated memory", "Forgot"][i]);
        assert_eq!(meta.target.as_deref(), Some("Files / Windows"));
        assert_eq!(
            meta.status,
            [ToolStatus::Completed, ToolStatus::Cancelled][i]
        );
    }
    let summary = summarize_tool_group(&messages, 0, 1, false, t);
    assert_eq!(summary.glyphs, ["Notebook01Icon"]);
    assert_eq!(summary.label(t), "Updated memory 2 times");
    t.zh = true;
    assert_eq!(summary.label(t), "更新了 2 次记忆");
}

#[test]
fn review_cards_stay_standalone_and_split_tool_runs() {
    use crate::review_live::{Review, ReviewKind, ReviewRisk, ReviewStatus};
    use crate::session::ToolInfo;

    let tool = || Message::Tool {
        title: "Read".into(),
        body: "content".into(),
        info: None,
        expanded: false,
    };
    let review_card = |kind| Message::Tool {
        title: "Review".into(),
        body: "details".into(),
        info: Some(Arc::new(ToolInfo {
            kind: "other".into(),
            status: "completed".into(),
            path: None,
            changes: vec![],
            review: Some(Review {
                kind,
                status: ReviewStatus::Pending,
                digest: "a".repeat(64),
                risk: ReviewRisk::High,
                op: None,
                git_commit_count: None,
                version: None,
                summary: None,
                rows: vec![],
                options: vec![],
                preview: None,
                warning: None,
                actions: vec![],
                unsupported: None,
                genui: None,
                decision_versions: Vec::new(),
                ssh_access: None,
                ssh_exec: None,
                bot_target: None,
                bot_channel_reply: None,
                bot_delivery: None,
                bot_handoff_result: None,
                bot_links: Vec::new(),
                work_options: Vec::new(),
                work_questions: Vec::new(),
                work_elicitation: None,
                file_access: None,
                market_publish: None,
                project_mcp: None,
                artifact: None,
                memory: None,
            }),
            ..Default::default()
        })),
        expanded: false,
    };

    let mut settings = Settings::default();
    settings.collapse_after_turn = true;
    settings.auto_expand_tools = true;
    let thread = ThreadState::default();

    let messages = vec![
        Message::User("Apply changes".into()),
        tool(),
        review_card(ReviewKind::SettingsChange),
        review_card(ReviewKind::Memory),
        tool(),
        tool(),
        Message::Assistant("Done".into()),
    ];

    let rows = super::ToolRows::default();
    for ix in [5, 4, 3, 2, 1, 4] {
        assert_eq!(
            thread.resolve_tool_row_in_pass(0, &messages, ix, false, &settings, &rows),
            thread.resolve_tool_row(0, &messages, ix, false, &settings)
        );
    }

    assert_eq!(
        thread.resolve_tool_row(0, &messages, 1, false, &settings),
        ToolRowPlan::Standalone {
            expanded: false,
            is_running_step: false,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 2, false, &settings),
        ToolRowPlan::Standalone {
            expanded: false,
            is_running_step: false,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 3, false, &settings),
        ToolRowPlan::Standalone {
            expanded: false,
            is_running_step: false,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 4, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 4,
            run_end: 5,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 5, false, &settings),
        ToolRowPlan::FoldedGroupHidden
    );
}

#[test]
fn code_block_fold_threshold_defaults_streaming_and_manual_overrides() {
    let lines = |n: usize| {
        (1..=n)
            .map(|i| format!("let line_{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let at_limit = build_code_block_data("rs", &lines(20));
    assert_eq!(at_limit.line_count, 20);
    assert!(at_limit.folded_code.is_none());

    let over_limit = build_code_block_data("rs", &lines(21));
    assert_eq!(over_limit.line_count, 21);
    let (head, hidden, _) = over_limit
        .folded_code
        .as_ref()
        .expect("blocks over 20 lines should prepare a folded preview");
    assert_eq!(head.as_ref(), lines(7));
    assert_eq!(*hidden, 14);
    assert_eq!(over_limit.code.as_ref(), lines(21));

    let numbered = build_code_block_data("rust startLine=99", &lines(21));
    assert_eq!(numbered.start_line, 99);
    for info in [
        "rust startLine=0",
        "rust startLine=-3",
        "rust startLine=+3",
        "rust startLine=12px",
        "rust startLine=4294967296",
        "rust title=\"the startLine=12 option\"",
    ] {
        assert_eq!(build_code_block_data(info, "").start_line, 1, "{info}");
    }

    // Incomplete streaming fences and short blocks never fold.
    assert!(!code_block_is_folded(true, true, false, false, Some(true)));
    assert!(!code_block_is_folded(
        false,
        false,
        false,
        false,
        Some(true)
    ));

    // Historical long blocks follow expand_long_code_blocks unless overridden.
    assert!(code_block_is_folded(false, true, false, false, None));
    assert!(!code_block_is_folded(false, true, true, false, None));
    assert!(!code_block_is_folded(
        false,
        true,
        false,
        false,
        Some(false)
    ));
    assert!(code_block_is_folded(false, true, true, false, Some(true)));

    // Live-streamed blocks stay open after their fence closes, yet still allow manual folding.
    assert!(!code_block_is_folded(false, true, false, true, None));
    assert!(code_block_is_folded(false, true, false, true, Some(true)));
}

#[test]
fn auto_expand_tools_modes_and_depths_control_runs_steps_and_full_bodies() {
    use crate::session::ToolInfo;

    let ok_tool = |name: &str| Message::Tool {
        title: name.into(),
        body: "line 1\nline 2".into(),
        info: Some(Arc::new(ToolInfo {
            kind: "read".into(),
            status: "completed".into(),
            path: None,
            changes: vec![],
            ..Default::default()
        })),
        expanded: false,
    };
    let failed_tool = |body: &str| Message::Tool {
        title: "Bash".into(),
        body: body.into(),
        info: Some(Arc::new(ToolInfo {
            kind: "bash".into(),
            status: "failed".into(),
            path: None,
            changes: vec![],
            ..Default::default()
        })),
        expanded: false,
    };

    let messages = vec![
        Message::User("Run checks".into()),
        ok_tool("Read a.rs"),
        ok_tool("Read b.rs"),
        Message::Assistant("First run ok.".into()),
        Message::User("Run tests".into()),
        Message::Tool {
            title: "Thinking".into(),
            body: "Checking failure output.".into(),
            info: None,
            expanded: false,
        },
        ok_tool("Read c.rs"),
        failed_tool("Error: assertion failed at line 42"),
        failed_tool("Failed"),
        Message::Assistant("Found failure.".into()),
    ];

    let mut thread = ThreadState::default();
    let mut settings = Settings::default();
    settings.thinking_mode = 2;

    // mode = none: both runs stay folded and nothing shows full body.
    settings.auto_expand_tools_mode = 0;
    settings.auto_expand_depth = 1;
    assert!(matches!(
        thread.resolve_tool_row(0, &messages, 1, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 1,
            run_end: 2
        }
    ));
    assert!(matches!(
        thread.resolve_tool_row(0, &messages, 5, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 5,
            run_end: 8
        }
    ));
    assert!(!thread.effective_tool_show_all(0, 7, &messages, false, &settings));

    // mode = failed + depth = groups: only the failing run unfolds; steps stay collapsed.
    settings.auto_expand_tools_mode = 1;
    settings.auto_expand_depth = 0;
    assert!(matches!(
        thread.resolve_tool_row(0, &messages, 1, false, &settings),
        ToolRowPlan::FoldedGroupSummary { .. }
    ));
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 7, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 5,
            run_end: 8,
            show_header: false,
            expanded: false,
            is_running_step: false,
        }
    );

    // mode = failed + depth = details: failed step with real body opens; succeeded & empty sentinel stay closed.
    settings.auto_expand_depth = 1;
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 6, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 5,
            run_end: 8,
            show_header: false,
            expanded: false,
            is_running_step: false,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 7, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 5,
            run_end: 8,
            show_header: false,
            expanded: true,
            is_running_step: false,
        }
    );
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 8, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 5,
            run_end: 8,
            show_header: false,
            expanded: false,
            is_running_step: false,
        }
    );
    assert!(!thread.effective_tool_show_all(0, 7, &messages, false, &settings));

    // mode = failed + depth = full: failed step (and thoughts) default to full content, while manual cap still works.
    settings.auto_expand_depth = 2;
    assert!(thread.effective_tool_show_all(0, 7, &messages, false, &settings));
    assert!(!thread.effective_tool_show_all(0, 6, &messages, false, &settings));
    assert!(thread.effective_tool_show_all(0, 5, &messages, false, &settings));
    thread.tool_show_all.insert((0, 7), false);
    assert!(!thread.effective_tool_show_all(0, 7, &messages, false, &settings));
    thread.tool_show_all.clear();

    // mode = all + depth = groups: all tool runs unfold, individual steps stay collapsed; manual group close folds it.
    settings.auto_expand_tools_mode = 2;
    settings.auto_expand_tools = true;
    settings.auto_expand_depth = 0;
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 1, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 1,
            run_end: 2,
            show_header: true,
            expanded: false,
            is_running_step: false,
        }
    );
    thread.open_groups.insert((0, 1), false);
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 1, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 1,
            run_end: 2,
        }
    );
    thread.open_groups.clear();

    // mode = all + depth = full: all real tool steps open with full output.
    settings.auto_expand_depth = 2;
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 2, false, &settings),
        ToolRowPlan::UnfoldedGroupItem {
            run_start: 1,
            run_end: 2,
            show_header: false,
            expanded: true,
            is_running_step: false,
        }
    );
    assert!(thread.effective_tool_show_all(0, 2, &messages, false, &settings));
}

#[test]
fn expand_pref_changes_clear_matching_overrides_preserve_others_and_anchor_scroll() {
    let mut messages = vec![
        Message::User("Inspect".into()),
        Message::Tool {
            title: "Read a.rs".into(),
            body: "fn a() {}".into(),
            info: None,
            expanded: true,
        },
        Message::Tool {
            title: "Read b.rs".into(),
            body: "fn b() {}".into(),
            info: None,
            expanded: false,
        },
        Message::Assistant("```rs\nfn main() {}\n```".into()),
    ];
    let list = ListState::new(messages.len(), ListAlignment::Top, px(480.0));
    list.pause_following_tail();
    list.scroll_to(ListOffset {
        item_ix: 2,
        offset_in_item: px(32.0),
    });

    let mut thread = ThreadState::default();
    let mut settings = Settings::default();
    settings.auto_expand_tools_mode = 2;
    settings.auto_expand_tools = true;
    settings.auto_expand_depth = 2;
    settings.expand_long_code_blocks = true;

    // Seed initial prefs without clearing temporary state.
    let first = thread.sync_expand_prefs(0, &mut messages, false, false, &settings, Some(&list));
    assert!(!first.any());

    thread.manual_tools.insert((0, 1), true);
    thread.open_groups.insert((0, 1), true);
    thread.tool_show_all.insert((0, 1), false);
    thread.code_fold_overrides.insert((0, 3, 0), true);
    thread.mark_live_streamed_msg(0, 3);
    // Unrelated session overrides must remain untouched.
    thread.manual_tools.insert((1, 1), true);
    thread.code_fold_overrides.insert((1, 3, 0), false);

    // Changing tool prefs clears tool overrides and anchors a newly folded run,
    // while keeping code-block overrides intact.
    settings.auto_expand_tools_mode = 0;
    settings.auto_expand_tools = false;
    let tool_change =
        thread.sync_expand_prefs(0, &mut messages, false, false, &settings, Some(&list));
    assert!(tool_change.tool_changed);
    assert!(!tool_change.code_changed);
    assert!(!thread.manual_tools.contains_key(&(0, 1)));
    assert!(!thread.open_groups.contains_key(&(0, 1)));
    assert!(!thread.tool_show_all.contains_key(&(0, 1)));
    assert!(matches!(
        messages[1],
        Message::Tool {
            expanded: false,
            ..
        }
    ));
    assert_eq!(thread.code_fold_overrides.get(&(0, 3, 0)), Some(&true));
    assert!(thread.is_live_streamed_msg(0, 3));
    assert_eq!(thread.manual_tools.get(&(1, 1)), Some(&true));
    assert_eq!(list.logical_scroll_top().item_ix, 1);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(0.0));

    // Re-add a temporary tool override, scroll mid-way into the assistant message,
    // then flip expand_long_code_blocks to false: code overrides clear & anchor,
    // while temporary tool override and active streaming msg stay intact.
    thread.manual_tools.insert((0, 2), true);
    list.scroll_to(ListOffset {
        item_ix: 3,
        offset_in_item: px(120.0),
    });
    settings.expand_long_code_blocks = false;
    let code_change =
        thread.sync_expand_prefs(0, &mut messages, false, false, &settings, Some(&list));
    assert!(!code_change.tool_changed);
    assert!(code_change.code_changed);
    assert!(!thread.code_fold_overrides.contains_key(&(0, 3, 0)));
    assert!(!thread.is_live_streamed_msg(0, 3));
    assert_eq!(thread.manual_tools.get(&(0, 2)), Some(&true));
    assert_eq!(thread.code_fold_overrides.get(&(1, 3, 0)), Some(&false));
    assert_eq!(list.logical_scroll_top().item_ix, 3);
    assert_eq!(list.logical_scroll_top().offset_in_item, px(0.0));

    // While an assistant tail is actively streaming, toggling expand_long_code_blocks keeps it live.
    thread.mark_live_streamed_msg(0, 3);
    settings.expand_long_code_blocks = true;
    let live_change =
        thread.sync_expand_prefs(0, &mut messages, true, false, &settings, Some(&list));
    assert!(live_change.code_changed);
    assert!(thread.is_live_streamed_msg(0, 3));
}

#[test]
fn reply_command_language_and_transcript_extraction_match_platform_rules() {
    use super::markdown::command::{
        ReplyCommandProblem, extract_reply_command, extract_reply_command_from_markdown,
        is_command_language_for_platform,
    };

    for lang in [
        "sh",
        "bash",
        "zsh",
        "shell",
        "console",
        "shell-session",
        "shellsession",
    ] {
        assert!(
            is_command_language_for_platform(lang, false),
            "{lang} should be runnable on POSIX"
        );
        assert!(
            is_command_language_for_platform(lang, true),
            "{lang} should be runnable on Windows"
        );
    }
    for win_lang in ["powershell", "pwsh", "ps1", "cmd", "bat", "PowerShell"] {
        assert!(
            !is_command_language_for_platform(win_lang, false),
            "{win_lang} should be rejected on non-Windows"
        );
        assert!(
            is_command_language_for_platform(win_lang, true),
            "{win_lang} should be allowed on Windows"
        );
    }
    for other in ["", "rust", "ts", "python", "json", "deploy.sh"] {
        assert!(
            !is_command_language_for_platform(other, true),
            "{other} should not be runnable"
        );
    }

    // Transcripts extract only `$ ` lines and strip at most one trailing newline after CRLF normalization.
    let transcript = "$ echo hello\r\nhello\r\n$foo ignored\r\n$ ls -la\r\ntotal 0\r\n";
    assert_eq!(
        extract_reply_command(transcript, "console", true, false),
        Ok("echo hello\nls -la".to_owned())
    );
    assert_eq!(
        extract_reply_command(transcript, "shell-session", true, false),
        Ok("echo hello\nls -la".to_owned())
    );
    assert_eq!(
        extract_reply_command("just output\n$nospace\n", "shellsession", true, false),
        Err(ReplyCommandProblem::Empty)
    );

    // Non-transcript shell blocks preserve multiline commands and normalize CRLF.
    assert_eq!(
        extract_reply_command("cd app\r\npnpm test\r\n", "bash", true, false),
        Ok("cd app\npnpm test".to_owned())
    );
    // Indented (non-fenced) code blocks are never runnable.
    assert_eq!(
        extract_reply_command("echo hi", "sh", false, false),
        Err(ReplyCommandProblem::UnsupportedLanguage)
    );

    // Control characters, lone CR, invisible/bidi obfuscation, and >16KiB commands are rejected.
    assert_eq!(
        extract_reply_command("echo ok\x1b[31m", "sh", true, false),
        Err(ReplyCommandProblem::Control)
    );
    assert_eq!(
        extract_reply_command("echo safe\recho evil", "sh", true, false),
        Err(ReplyCommandProblem::Control)
    );
    assert_eq!(
        extract_reply_command("echo \u{202e}evil", "sh", true, false),
        Err(ReplyCommandProblem::Invisible)
    );
    assert_eq!(
        extract_reply_command("echo \u{200b}hidden", "sh", true, false),
        Err(ReplyCommandProblem::Invisible)
    );
    let oversized = "a".repeat(16 * 1024 + 1);
    assert_eq!(
        extract_reply_command(&oversized, "bash", true, false),
        Err(ReplyCommandProblem::TooLong)
    );

    // Re-extracting from markdown locates the exact code_ix across mixed blocks and rejects unclosed fences.
    let md = "Intro\n\n```rust\nfn main() {}\n```\n\n- step:\n  ```console\n  $ git status\n  clean\n  ```\n\n```deploy.sh\necho not-a-lang\n```\n";
    assert_eq!(extract_reply_command_from_markdown(md, 0, false), None);
    assert_eq!(
        extract_reply_command_from_markdown(md, 1, false),
        Some("git status".to_owned())
    );
    assert_eq!(extract_reply_command_from_markdown(md, 2, true), None);

    let unclosed = "```bash\necho partial";
    assert_eq!(
        extract_reply_command_from_markdown(unclosed, 0, false),
        None
    );
}

#[test]
fn hook_failure_rows_summarize_bilingually_expand_raw_details_and_collect_selectable_segments() {
    let en = test_theme();
    let zh = Theme { zh: true, ..en };

    let ps = r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "C:\Users\alice\.claude\hooks\guard-workflow.ps1""#;
    let title = format!("Hook failed (PreToolUse: Bash): {ps}");
    let body = "Hook: PreToolUse (Bash)\nExit code: 1\n\nstderr:\n```\nExecutionPolicy blocked script\n```";
    let info = Arc::new(crate::session::ToolInfo {
        kind: "other".into(),
        status: "failed".into(),
        path: None,
        changes: vec![],
        ..Default::default()
    });

    // Structured ToolInfo path (live Claude Code / ACP hook failures).
    let en_meta = described_tool(&title, body, &info, en);
    assert!(en_meta.is_hook_failure);
    assert_eq!(en_meta.status, ToolStatus::Failed);
    assert!(en_meta.has_real_body);
    assert_eq!(en_meta.verb.as_ref(), "Hook failed");
    assert_eq!(
        en_meta.target.as_deref(),
        Some(
            "PreToolUse hook (Bash) · powershell.exe · guard-workflow.ps1 · exit 1 · ExecutionPolicy blocked script"
        )
    );

    let zh_meta = described_tool(&title, body, &info, zh);
    assert_eq!(zh_meta.verb.as_ref(), "Hook 失败");
    assert_eq!(
        zh_meta.target.as_deref(),
        Some(
            "PreToolUse Hook（Bash） · powershell.exe · guard-workflow.ps1 · exit 1 · ExecutionPolicy blocked script"
        )
    );

    // Even if an agent classifies a hook failure as `execute`, it still renders as a hook failure.
    let exec_info = Arc::new(crate::session::ToolInfo {
        kind: "execute".into(),
        status: "failed".into(),
        path: None,
        changes: vec![],
        ..Default::default()
    });
    let exec_meta = described_tool(&title, "Failed", &exec_info, en);
    assert!(exec_meta.is_hook_failure);
    assert!(exec_meta.has_real_body);
    assert_eq!(exec_meta.verb.as_ref(), "Hook failed");
    assert_eq!(
        exec_meta.target.as_deref(),
        Some("PreToolUse hook (Bash) · powershell.exe · guard-workflow.ps1")
    );

    // Unstructured fallback (`info: None`) also recognizes hook failure and keeps sentinel body expandable.
    let bare_meta = inspect_tool(&title, "Failed", false, zh);
    assert!(bare_meta.is_hook_failure);
    assert_eq!(bare_meta.status, ToolStatus::Failed);
    assert!(bare_meta.has_real_body);
    assert_eq!(bare_meta.verb.as_ref(), "Hook 失败");

    // Empty/"Failed" hook failures & long failed non-hook titles are expandable under AutoExpandTools::Failed.
    let long_failed =
        "Failed to invoke external hook runner with powershell.exe -NoProfile -NonInteractive";
    let mut settings = Settings::default();
    settings.auto_expand_tools_mode = 1;
    settings.auto_expand_depth = 1;
    let thread = ThreadState::default();
    let messages = vec![
        Message::User("Run build".into()),
        Message::Tool {
            title: title.clone(),
            body: "Failed".into(),
            info: Some(Arc::clone(&info)),
            expanded: false,
        },
        Message::Tool {
            title: long_failed.into(),
            body: "Failed".into(),
            info: Some(Arc::clone(&info)),
            expanded: false,
        },
        Message::Tool {
            title: title.clone(),
            body: body.into(),
            info: Some(Arc::clone(&info)),
            expanded: false,
        },
        Message::Tool {
            title: "Bash".into(),
            body: "Failed".into(),
            info: Some(Arc::clone(&info)),
            expanded: false,
        },
    ];
    assert!(tool_has_expandable_body(
        &title,
        "Failed",
        Some(&info),
        false
    ));
    assert!(thread.effective_tool_expanded(0, 1, &messages, false, &settings));
    assert!(thread.effective_tool_expanded(0, 2, &messages, false, &settings));
    assert!(thread.effective_tool_expanded(0, 3, &messages, false, &settings));
    assert!(!thread.effective_tool_expanded(0, 4, &messages, false, &settings));

    // Selectable segments match the rendered Command + Result sections for copy/drag-selection.
    let segs_cmd_only = tool_selectable_texts(&title, "Failed", Some(&info), false);
    assert_eq!(segs_cmd_only.len(), 1);
    assert_eq!(segs_cmd_only[0].as_ref(), ps);

    let segs_both = tool_selectable_texts(&title, body, Some(&info), false);
    assert_eq!(segs_both.len(), 2);
    assert_eq!(segs_both[0].as_ref(), ps);
    assert_eq!(segs_both[1].as_ref(), body);

    let segs_long_title = tool_selectable_texts(long_failed, "Failed", Some(&info), false);
    assert_eq!(segs_long_title.len(), 1);
    assert_eq!(segs_long_title[0].as_ref(), long_failed);

    let collected = thread.collect_range_segments(0, &messages, false, &settings, 1..=3);
    assert!(collected.iter().any(|s| s.node
        == SelectableId {
            msg_ix: 1,
            seg_ix: 0
        }
        && s.raw_text.as_ref() == ps));
    assert!(collected.iter().any(|s| s.node
        == SelectableId {
            msg_ix: 2,
            seg_ix: 0
        }
        && s.raw_text.as_ref() == long_failed));
    assert!(collected.iter().any(|s| s.node
        == SelectableId {
            msg_ix: 3,
            seg_ix: 0
        }
        && s.raw_text.as_ref() == ps));
    assert!(collected.iter().any(|s| s.node
        == SelectableId {
            msg_ix: 3,
            seg_ix: 1
        }
        && s.raw_text.as_ref() == body));

    // Tool group summary accurately counts failed hooks.
    let group = summarize_tool_group(&messages, 1, 3, false, en);
    assert_eq!(group.failed_count, 3);
}
