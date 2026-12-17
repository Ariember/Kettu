use super::{GAP, MAX_PANES, MIN_H, MIN_W, Model, Side::*};

#[test]
fn boundaries_choose_a_center_swap_when_the_side_does_not_fit() {
    let tree = Model::new(10);
    let w = 2. * MIN_W + GAP;
    assert_eq!(
        tree.hit(w - 20., 200., w, 600., 11),
        Some((Some(10), Right))
    );
    assert_eq!(
        tree.hit(w - 20., 200., w - 1., 600., 11),
        Some((Some(10), Center))
    );
    assert_eq!(tree.hit(22., 20., 640., 600., 11), Some((Some(10), Top)));
    assert!(tree.hit(w - 20., 200., w, 600., 10).is_none());
    assert!(tree.hit(w, 200., w, 600., 11).is_none());
}

#[test]
fn moving_a_pane_reuses_its_slot_and_rejects_a_too_small_drop_atomically() {
    let mut tree = Model::new(0);
    assert!(tree.drop_session(1, Some(0), Right, 1000., 620.));
    assert!(tree.drop_session(2, Some(1), Bottom, 1000., 620.));
    assert_eq!(tree.order(), [0, 1, 2]);
    assert_eq!(
        tree.hit(998., 170., 1000., 620., 3),
        Some((Some(1), Center))
    );
    assert_eq!(tree.hit(1398., 170., 1400., 620., 3), Some((None, Right)));
    assert!(!tree.drop_session(2, Some(1), Right, 1000., 620.));
    assert_eq!(tree.order(), [0, 1, 2]);
    assert_eq!(tree.active(), 2);
    assert!(tree.drop_session(0, Some(2), Center, 1000., 620.));
    assert_eq!(tree.order(), [2, 1, 0]);
    assert_eq!(tree.active(), 0);
    assert!(tree.drop_session(0, Some(2), Top, 1000., 620.));
    assert_eq!(tree.order(), [0, 2, 1]);
    assert!(tree.close(0));
    assert_eq!(tree.active(), 2);
    assert!(tree.replace(2, 8));
    assert_eq!(tree.active(), 8);
    assert_eq!(tree.order(), [8, 1]);
    assert!(!tree.replace(8, 1));
}

#[test]
fn resizing_preserves_minimums_and_nested_panes_across_small_windows() {
    let mut tree = Model::new(0);
    assert!(tree.drop_session(1, None, Right, 1200., 750.));
    assert!(tree.drop_session(2, Some(1), Bottom, 1200., 750.));
    let (_, bars) = tree.layout(1200., 750.);
    assert_eq!(bars.len(), 2);
    let column = bars.iter().find(|b| b.vertical).unwrap();
    assert!(tree.resize(column, 9000.));
    let (wide, bars) = tree.layout(1200., 750.);
    assert_eq!(wide[0].w, 1200. - GAP - MIN_W);
    assert_eq!(wide[1].x, 1200. - MIN_W);
    let row = bars.iter().find(|b| !b.vertical).unwrap();
    assert!(tree.resize(row, -9000.));
    let (wide, _) = tree.layout(1200., 750.);
    assert_eq!(wide[1].h, MIN_H);
    assert_eq!(wide[2].y, MIN_H + GAP);
    let (small, dividers) = tree.layout(680., 700.);
    assert_eq!(dividers.len(), 1);
    assert_eq!(small.iter().map(|b| b.session).collect::<Vec<_>>(), [1, 2]);
    assert!(tree.focus(0));
    let (narrow, bars) = tree.layout(680., 600.);
    assert!(bars.is_empty());
    assert_eq!(narrow[0].session, 0);
    assert_eq!(tree.layout(1200., 750.).0, wide);
}

#[test]
fn nine_slots_remain_disjoint_at_every_size() {
    let mut tree = Model::new(0);
    for id in 1..MAX_PANES {
        assert!(tree.drop_session(id, None, Right, 3600., 820.));
    }
    assert!(!tree.drop_session(9, None, Right, 4100., 820.));
    assert!(tree.drop_session(8, Some(2), Left, 3600., 820.));
    assert_eq!(tree.len(), MAX_PANES);
    for width in (360..=3900).step_by(83) {
        let w = width as f32;
        let (cells, bars) = tree.layout(w, 820.);
        assert_eq!(cells.len(), bars.len() + 1);
        assert!(cells.iter().any(|c| c.session == 8));
        assert!(cells.iter().all(|c| c.w + 0.01 >= MIN_W && c.h >= MIN_H));
        for neighbors in cells.windows(2) {
            assert!((neighbors[0].x + neighbors[0].w + GAP - neighbors[1].x).abs() < 0.01);
        }
        assert!(
            (cells.iter().map(|c| c.w).sum::<f32>() + bars.len() as f32 * GAP - w).abs() < 0.01
        );
    }
}
