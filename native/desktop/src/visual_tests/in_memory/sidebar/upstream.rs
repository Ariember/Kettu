use super::{Message, MouseButton, Session, bounds, projects_click, sidebar};
use crate::Page;

#[test]
fn sidebar_request_bar_answers_the_background_session_in_both_layouts() {
    for (zh, dark, activity, allow) in [(false, false, false, true), (true, true, true, false)] {
        let mut h = sidebar(zh, dark, 1280., 820.);
        h.update(|app, _, cx| {
            app.settings.activity_sidebar = activity;
            app.sessions.push(Session::new(
                "example".into(),
                "Background",
                "CodexMark",
                vec![Message::Permission {
                    title: "Inspect files".into(),
                    detail: "List the working directory".into(),
                    approved: None,
                }],
            ));
            let mut unread = Session::new(
                "example".into(),
                "Finished",
                "CodexMark",
                vec![Message::User("Check".into())],
            );
            unread.unread = true;
            app.sessions.push(unread);
            cx.notify();
        });
        h.draw();
        h.read(|app, _| assert_eq!(app.sidebar_overview_counts(), (1, 1)));
        projects_click(&mut h, "sidebar-request-bar");
        projects_click(
            &mut h,
            if allow {
                "request-allow"
            } else {
                "request-deny"
            },
        );
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.active, 0);
            assert!(matches!(
                &app.sessions[1].messages[0],
                Message::Permission { approved: Some(answer), .. } if *answer == allow
            ));
            assert_eq!(app.sidebar_overview_counts(), (0, 1));
        });
        assert!(bounds("sidebar-request-bar").is_err());
    }
}

#[test]
fn classic_sidebar_hidden_page_is_reachable_through_more_without_repinning() {
    for zh in [false, true] {
        let mut h = sidebar(zh, zh, 1280., 820.);
        let overview = bounds("nav-overview").unwrap();
        h.window
            .simulate_click(overview.center(), MouseButton::Right);
        h.draw();
        projects_click(&mut h, "sidebar-hide-page");
        assert!(bounds("nav-overview").is_err());
        projects_click(&mut h, "nav-more");
        projects_click(&mut h, "nav-more-overview");
        h.read(|app, _| {
            assert_eq!(app.page, Page::Overview);
            assert!(!app.settings.sidebar_pages[0]);
        });
    }
}
