use super::{CASES, Harness, MouseButton, bounds};
use crate::{
    Page,
    catalog::{RoutineOwnerFilter, RoutineSubView, data::preview_sample_routines},
};

#[test]
fn native_routine_editor_requires_removing_legacy_read_roots() {
    use crate::host::Host;
    use crate::routines_live::DraftError;

    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (fixture, _requests, mut dispatch) = Host::native_fixture(false, true);
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            dispatch(app, window, cx);
            assert!(app.native_host());
            app.page = Page::Routines;
            app.start_live_new_routine_draft(None, window, cx);
            app.live_routines.draft.read_roots.push("/extra".into());
            app.submit_live_create_routine(cx);
        });
        h.draw();
        h.read(|app, _| {
            assert_eq!(
                app.live_routines.validation_error,
                Some(DraftError::UnsupportedReadRoots)
            );
            assert!(!app.live_routines.is_mutating());
        });
        h.window.update(|_, window, cx| {
            window.resize(gpui::size(gpui::px(width), gpui::px(2400.)));
            window.bounds_changed(cx);
        });
        h.draw();
        let remove = bounds("live-rt-root-rm-0").unwrap();
        h.window.simulate_click(remove.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert!(app.live_routines.draft.read_roots.is_empty());
            assert!(app.live_routines.validation_error.is_none());
        });
    }
}

#[test]
fn example_fills_the_preview_editor_without_saving_or_running_a_routine() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            app.catalog.routines.clear();
            app.navigate(Page::Routines, window, cx);
        });
        h.draw();
        let card = bounds("rt-ex-triage").unwrap();
        h.window.simulate_mouse_move(card.center());
        h.draw();
        assert_eq!(bounds("rt-ex-triage").unwrap(), card);
        h.window.simulate_click(card.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.catalog.routine_view, RoutineSubView::NewDraft);
            let draft = &app.catalog.new_routine_draft;
            assert_eq!(
                draft.name(app.theme),
                if zh { "早间整理" } else { "Morning triage" }
            );
            assert!(app.catalog.routines.is_empty());
            assert!(draft.runs.is_empty());
            assert!(app.live.is_none() && app.host.is_none());
        });
    }
}

#[test]
fn owner_tabs_keep_focus_when_empty_and_switch_clicks_stay_in_the_list() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (id, enabled) = h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            app.catalog.routines = preview_sample_routines();
            app.catalog.routines.truncate(1);
            app.navigate(Page::Routines, window, cx);
            let item = &app.catalog.routines[0];
            (item.id.clone(), item.enabled)
        });
        h.draw();
        let bot = bounds("routine-owner-bot").unwrap();
        h.window.simulate_click(bot.center(), MouseButton::Left);
        h.draw();
        assert!(bounds("routine-no-matches").is_ok());
        h.read(|app, _| assert_eq!(app.catalog.routine_filter, RoutineOwnerFilter::Bot));
        h.window.simulate_keystroke("right");
        h.draw();
        h.read(|app, _| assert_eq!(app.catalog.routine_filter, RoutineOwnerFilter::All));
        assert!(bounds("routine-no-matches").is_err());
        let switch = bounds(&format!("switch-rt-sw-{id}")).unwrap();
        h.window.simulate_click(switch.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.catalog.routine_view, RoutineSubView::List);
            assert_eq!(app.catalog.routines[0].enabled, !enabled);
            assert!(app.live.is_none() && app.host.is_none());
        });
    }
}

#[test]
fn card_menu_escape_keeps_the_list_and_duplicate_only_creates_a_draft() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let id = h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            app.catalog.routines = preview_sample_routines();
            app.catalog.routines.truncate(1);
            app.navigate(Page::Routines, window, cx);
            format!("rt-row-{}", app.catalog.routines[0].id)
        });
        h.draw();
        let more = bounds(&format!("{id}-more")).unwrap();
        let menu = format!("{id}-menu");
        h.window.simulate_mouse_move(more.center());
        h.draw();
        h.window.simulate_click(more.center(), MouseButton::Left);
        h.draw();
        let popup = bounds(&menu).unwrap();
        assert!(popup.left() >= gpui::px(0.) && popup.right() <= gpui::px(width));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds(&menu).is_err());
        h.read(|app, _| assert_eq!(app.catalog.routine_view, RoutineSubView::List));
        h.window.simulate_click(more.center(), MouseButton::Right);
        h.draw();
        assert!(bounds(&menu).is_ok());
        h.window.simulate_keystroke("end");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.catalog.routine_view, RoutineSubView::NewDraft);
            assert_eq!(app.catalog.routines.len(), 1);
            let draft = &app.catalog.new_routine_draft;
            assert!(
                draft
                    .name(app.theme)
                    .ends_with(if zh { "（副本）" } else { " (Copy)" })
            );
            assert!(draft.runs.is_empty());
            assert!(app.live.is_none() && app.host.is_none());
        });
    }
}

#[test]
fn card_navigation_reaches_the_disabled_group_without_toggling_it() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (first, last) = h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            app.catalog.routines = preview_sample_routines();
            app.navigate(Page::Routines, window, cx);
            let rows = &app.catalog.routines;
            assert!(!rows.last().unwrap().enabled);
            (
                format!("rt-row-{}", rows[0].id),
                rows.last().unwrap().id.clone(),
            )
        });
        h.draw();
        let more = bounds(&format!("{first}-more")).unwrap();
        h.window.simulate_click(more.center(), MouseButton::Right);
        h.draw();
        assert!(bounds(&format!("{first}-menu")).is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        h.window.simulate_keystroke("end");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.catalog.routine_view, RoutineSubView::Detail(last));
            assert!(!app.catalog.routines.last().unwrap().enabled);
            assert!(app.live.is_none() && app.host.is_none());
        });
    }
}

#[test]
fn long_routine_lists_recycle_distant_rows_and_reveal_the_keyboard_target() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            app.settings.always_reduce_motion = true;
            let sample = preview_sample_routines().remove(0);
            app.catalog.routines = (0..360)
                .map(|i| {
                    let mut item = sample.clone();
                    item.id = format!("routine-{i}");
                    item.name_en = format!("Routine {i}");
                    item.name_zh = format!("定时任务 {i}");
                    item.enabled = i < 181;
                    item
                })
                .collect();
            app.navigate(Page::Routines, window, cx);
        });
        h.draw();
        let more = |i: usize| bounds(&format!("rt-row-routine-{i}-more"));
        let first = more(0).unwrap();
        assert!(more(180).is_err() && more(359).is_err());
        h.window.simulate_mouse_move(first.center());
        h.draw();
        assert!(more(180).is_err() && more(359).is_err());
        let travel = gpui::px(120_000.);
        h.window
            .simulate_scroll(first.center(), gpui::point(gpui::px(0.), -travel));
        h.draw();
        assert!(more(0).is_err() && more(180).is_err() && more(359).is_ok());
        h.window
            .simulate_scroll(first.center(), gpui::point(gpui::px(0.), travel));
        h.draw();
        assert_eq!(more(0).unwrap(), first);
        assert!(more(180).is_err() && more(359).is_err());
        h.window.simulate_click(first.center(), MouseButton::Right);
        h.draw();
        h.window.simulate_keystroke("escape");
        h.draw();
        h.window.simulate_keystroke("end");
        h.draw();
        let last = more(359).unwrap();
        assert!(last.top() >= gpui::px(0.) && last.bottom() <= gpui::px(height));
        assert!(more(0).is_err() && more(180).is_err());
        h.window.simulate_keystroke("left");
        h.draw();
        h.activate();
        h.draw();
        h.read(|app, _| {
            assert_eq!(
                app.catalog.routine_view,
                RoutineSubView::Detail("routine-358".into())
            );
            assert!(!app.catalog.routines[358].enabled);
            assert!(app.live.is_none() && app.host.is_none());
        });
    }
}
