use std::sync::Arc;

use gpui::{Bounds, ListAlignment, ListOffset, ListState, StyledText, point, px, size};

use crate::{Message, settings::Settings, ui::Theme};

use super::{
    ThreadState, ToolRowPlan, anchor_list_before_collapse,
    cards::{ToolStatus, inspect_tool, summarize_tool_group, tool_has_real_body},
    markdown::{CachedMarkdown, MdBlockKind},
    selection::{PaintedSegment, SelectableId, SelectionState, TextPoint, word_bounds},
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
    thread.manual_tools.insert((1, 3), true);
    thread.open_groups.insert((1, 1));
    thread.changed(1, 0, 60);
    assert!(thread.code_wrap.contains(&(1, 62, 0)));
    assert!(thread.code_wrap.contains(&(0, 2, 0)));
    assert_eq!(thread.manual_tools.get(&(1, 63)), Some(&true));
    assert!(thread.open_groups.contains(&(1, 61)));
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
            layout,
            raw_text: "visible middle".into(),
            pad_bytes: Arc::from([]),
            links: Arc::from([]),
        }],
        ..Default::default()
    };
    let anchor = sel.pill_anchor().expect("visible segment fallback");
    assert_eq!(anchor.y, px(180.0));

    sel.painted[0].bounds = Bounds::new(point(px(40.0), px(20.0)), size(px(300.0), px(30.0)));
    assert!(sel.pill_anchor().is_none());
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
    let height = super::cards::TOOL_GROUP_STICKY_HEIGHT;
    assert_eq!(
        super::reveal_adjustment(px(-0.000015259)),
        Some(px(-height))
    );
    assert_eq!(super::reveal_adjustment(px(0.)), Some(px(-height)));
    assert_eq!(super::reveal_adjustment(px(7.)), Some(px(7. - height)));
    assert_eq!(super::reveal_adjustment(px(height)), None);
    assert_eq!(super::reveal_adjustment(px(-1.)), None);
}

#[test]
fn sticky_header_moves_out_with_its_group() {
    let height = super::cards::TOOL_GROUP_STICKY_HEIGHT;
    assert_eq!(super::sticky_offset(None), Some(px(0.)));
    assert_eq!(super::sticky_offset(Some(px(160.))), Some(px(0.)));
    assert_eq!(super::sticky_offset(Some(px(height - 7.))), Some(px(-7.)));
    assert_eq!(super::sticky_offset(Some(px(0.))), None);
    assert_eq!(super::sticky_offset(Some(px(-20.))), None);
}

#[test]
fn default_grouping_keeps_complete_runs_compact_and_separates_turns() {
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
    assert!(matches!(
        thread.resolve_tool_row(0, &messages, 6, true, &settings),
        ToolRowPlan::Standalone {
            is_running_step: true,
            ..
        },
    ));
    assert_eq!(
        thread.resolve_tool_row(0, &messages, 5, false, &settings),
        ToolRowPlan::FoldedGroupSummary {
            run_start: 5,
            run_end: 6
        },
    );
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
fn collapse_after_turn_folds_completed_runs_and_preserves_active_or_single_steps() {
    let t = test_theme();
    let mut settings = Settings::default();
    settings.collapse_after_turn = true;
    settings.auto_expand_tools = true;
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

    assert!(matches!(
        thread.resolve_tool_row(0, &multi, 1, true, &settings),
        ToolRowPlan::Standalone { expanded: true, .. }
    ));
    assert!(matches!(
        thread.resolve_tool_row(0, &multi, 2, true, &settings),
        ToolRowPlan::Standalone { expanded: true, .. }
    ));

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

    let summary = summarize_tool_group(&multi, 1, 3, t);
    assert_eq!(summary.thought_count, 1);
    assert_eq!(summary.tool_count, 2);
    assert_eq!(summary.failed_count, 1);
    assert_eq!((summary.adds, summary.dels), (2, 1));
    assert_eq!(summary.label(t), "Thought · Used 2 tools");

    let folded_segs = thread.collect_range_segments(0, &multi, false, &settings, 0..=4);
    assert_eq!(folded_segs.len(), 2);

    thread.open_groups.insert((0, 1));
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
        ToolRowPlan::Standalone { expanded: true, .. }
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
