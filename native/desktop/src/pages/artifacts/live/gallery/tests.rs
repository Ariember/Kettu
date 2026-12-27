use super::*;

const T: Theme = Theme {
    dark: false,
    zh: false,
    ui: 13.,
    prose: 14.,
    reduce_motion: false,
    reduce_transparency: false,
};

fn summary(index: usize) -> ArtifactSummary {
    serde_json::from_value(json!({
        "id": format!("id-{index}"),
        "title": format!("Report {index}"),
        "kind": if index % 2 == 0 { "document" } else { "web" },
        "project": if index % 2 == 0 { "C:/repo" } else { "D:/repo" },
        "projectName": "repo",
        "sessionId": format!("session-{}", index % 3),
        "sessionTitle": format!("Work {}", index % 3),
        "agentId": if index < 5 { "codex" } else { "claude-code" },
        "version": 1, "size": 42, "updatedAt": index,
        "unseen": index % 2 == 0, "editing": index == 2, "supported": true,
    }))
    .unwrap()
}

fn fixture(count: usize) -> State {
    let mut state = State::default();
    state.items = (0..count).map(summary).collect();
    state
}

fn build(state: &State, query: &str) -> Gallery {
    Gallery::build(state, Layout::new(1700., 1.), query.to_owned(), T)
}

#[test]
fn six_creation_tiles_fit_two_rows_at_full_width_and_grid_never_clips() {
    assert_eq!(LiveKind::ALL.len(), 6);
    for (width, tiles, columns) in [(1700., 3, 4), (860., 3, 3), (570., 2, 2), (360., 1, 1)] {
        let layout = Layout::new(width, 1.);
        assert_eq!((layout.tiles, layout.columns), (tiles, columns));
        assert!(
            (layout.card * columns as f32 + GAP * (columns - 1) as f32 - layout.width).abs() < 0.01
        );
    }
    let wide = Layout::new(1700., 1.);
    assert_eq!(wide.width, 1136.);
    assert!((wide.card - 273.5).abs() < 0.01);
}

#[test]
fn filters_intersect_without_counting_in_progress_or_other_agent_work() {
    let mut state = fixture(8);
    state.gallery.agent = Some("codex".into());
    state.gallery.only_changed = true;
    state.kind_filter = Some(LiveKind::Document);
    state.project_filter = Some("C:/repo".into());
    let g = build(&state, "rEPorT 0");
    assert_eq!(g.changed, 3);
    assert_eq!(g.matching_filters, 2);
    assert_eq!(&*g.order, &[0]);
    assert_eq!(&*build(&state, "WORK 1").order, &[4]);
    assert_eq!(&*build(&state, "REPO").order, &[4, 0]);
    state.project_filter = Some("D:/repo".into());
    assert!(build(&state, "").order.is_empty());
}

#[test]
fn equal_project_labels_stay_separate_and_folding_preserves_other_groups() {
    let mut state = fixture(7);
    state.arrange = LiveArrange::ByProject;
    let g = build(&state, "");
    assert_eq!(&*g.order, &[6, 4, 2, 0, 5, 3, 1]);
    assert_eq!(
        g.rows
            .iter()
            .filter(|r| matches!(r, Row::Group { .. }))
            .count(),
        2
    );
    state
        .gallery
        .folded
        .insert(Group::Project(Some("C:/repo".into())));
    assert_eq!(&*build(&state, "").order, &[5, 3, 1]);
    state.arrange = LiveArrange::BySession;
    assert_eq!(&*build(&state, "").order, &[6, 3, 0, 5, 2, 4, 1]);
}

#[test]
fn selecting_a_range_uses_display_order_and_hidden_items_leave_the_selection() {
    let mut state = fixture(7);
    let g = build(&state, "");
    let mut selection = Selection::default();
    selection.toggle(&state.items, &g.order, 1, false);
    selection.toggle(&state.items, &g.order, 4, true);
    assert_eq!(selection.ids.len(), 4);
    state.gallery.selection = Some(selection);
    state.kind_filter = Some(LiveKind::Document);
    build(&state, "").prepare(&mut state);
    let selection = state.gallery.selection.as_ref().unwrap();
    assert_eq!(
        selection.ids,
        HashSet::from(["id-4".to_owned(), "id-2".to_owned()])
    );
    assert!(selection.anchor.is_none());
    state.kind_filter = None;
    build(&state, "").prepare(&mut state);
    assert_eq!(state.gallery.selection.as_ref().unwrap().ids.len(), 2);
}

#[test]
fn pending_move_keeps_the_confirmed_ids_even_on_shift_click() {
    let state = fixture(8);
    let g = build(&state, "");
    let mut selection = Selection::default();
    selection.toggle(&state.items, &g.order, 0, false);
    selection.pending = Some(42);
    selection.toggle(&state.items, &g.order, 6, true);
    selection.toggle(&state.items, &g.order, 3, false);
    selection.toggle(&state.items, &g.order, 0, false);
    assert_eq!(selection.ids, HashSet::from(["id-7".to_owned()]));
    assert_eq!(selection.anchor.as_deref(), Some("id-7"));
}

#[test]
fn virtual_rows_keep_the_first_visible_card_across_resize_and_pushes() {
    let mut state = fixture(1000);
    let g = build(&state, "");
    assert_eq!(g.rows.len(), 251);
    let list = g.prepare(&mut state);
    list.scroll_to(ListOffset {
        item_ix: 11,
        offset_in_item: px(17.),
    });
    state.items.push(summary(1000));
    let g = Gallery::build(&state, Layout::new(570., 1.), String::new(), T);
    let list = g.prepare(&mut state);
    let pos = list.logical_scroll_top();
    assert_eq!(pos.offset_in_item, px(17.));
    let Row::Cards(range) = &g.rows[pos.item_ix] else {
        panic!("lost card row")
    };
    assert!(g.order[range.clone()].contains(&959));
    state.gallery.show_header();
    assert_eq!(list.logical_scroll_top(), ListOffset::default());
}
