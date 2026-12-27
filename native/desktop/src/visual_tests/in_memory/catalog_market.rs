use super::{CASES, Harness, Message, MouseButton, bounds};
use crate::{
    Page,
    catalog::{MarketKindFilter, MarketSubView},
    layout::{CAPTION_WIDTH, HAS_CAPTION_BUTTONS},
};
use gpui::px;

fn click(h: &mut Harness, id: &str) {
    let at = bounds(id).unwrap().center();
    h.window.simulate_mouse_move(at);
    h.draw();
    h.window.simulate_click(at, MouseButton::Left);
    h.draw();
}

#[test]
fn market_home_preview_opens_detail_and_header_search_clears_in_place() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| app.navigate(Page::Marketplace, window, cx));
        h.draw();

        let mcp = bounds("market-mcp").unwrap();
        let skills = bounds("market-skills").unwrap();
        let add = bounds("market-add").unwrap();
        assert!(mcp.right() <= skills.left() && skills.right() < add.left());
        assert!(
            add.right()
                <= px(width
                    - if HAS_CAPTION_BUTTONS {
                        CAPTION_WIDTH
                    } else {
                        0.
                    })
        );

        click(&mut h, "home-market-mcp-item-0");
        h.read(|app, _| {
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Mcp);
            assert!(matches!(
                app.catalog.market_view,
                MarketSubView::ItemDetail(_)
            ));
        });
        click(&mut h, "market-skills");
        h.read(|app, _| {
            assert_eq!(app.catalog.market_view, MarketSubView::Directory);
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Skills);
        });

        if width < 800. {
            click(&mut h, "market-search-open");
        } else {
            h.window.simulate_keystroke("ctrl-f");
            h.draw();
        }
        h.window.simulate_input("git");
        h.draw();
        click(&mut h, "market-search-clear");
        h.read(|app, cx| {
            let search = app.catalog.inputs.market_search.as_ref().unwrap();
            assert!(search.read(cx).value().is_empty());
            assert_eq!(app.catalog.discover_kind, MarketKindFilter::Skills);
        });
    }
}
