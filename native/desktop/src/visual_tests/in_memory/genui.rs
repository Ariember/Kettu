use super::{CASES, Harness, MouseButton, bounds, host::Request, thread_images::connect};
use serde_json::json;

#[test]
fn genui_switch_previews_only_edits_and_submits_the_complete_state_once() {
    let anchor = "e".repeat(64);
    let digest = "f".repeat(64);
    let card = json!({
        "mode":"spec", "interaction":"blocking",
        "fields":[
            {
                "key":"channel", "kind":"segmented", "label":"Channel", "value":"canary",
                "options":[
                    {"value":"canary","label":"Canary"}, {"value":"stable","label":"Stable"}
                ]
            },
            {"key":"verify","kind":"switch","label":"Run checks","value":false}
        ],
        "submitActions":[{
            "actionId":"apply", "label":"Apply", "variant":"primary", "disabled":true,
            "disabledWhen":{"key":"verify","truthy":false}
        }]
    });
    let message = json!({
        "kind":"tool", "title":"Rollout", "body":"", "anchor":anchor,
        "info":{
            "kind":"genui", "status":"pending", "path":null, "changes":[],
            "review":{
                "kind":"genui", "status":"pending", "digest":digest, "op":"spec",
                "actions":[{"id":"submit","style":"primary"},{"id":"dismiss","style":"secondary"}],
                "genui":card
            }
        }
    });
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        let (requests, _) = connect(&mut h, json!([message]));
        let reviews = || {
            std::iter::from_fn(|| requests.try_recv().ok())
                .filter_map(|line| match line.request {
                    Request::Service {
                        service: "review",
                        data,
                        ..
                    } => Some(data),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        h.draw();
        h.window
            .simulate_click(bounds("genui-submit").unwrap().center(), MouseButton::Left);
        h.draw();
        assert!(reviews().is_empty());

        let switch = bounds("genui-switch").unwrap().center();
        h.window.simulate_click(switch, MouseButton::Left);
        h.draw();
        assert_eq!(
            reviews(),
            [json!({
                "action":"preview", "anchor":anchor, "digest":digest, "state":{"verify":true}
            })]
        );

        // The host owns the value. Resetting it must not request another edit.
        h.update(|app, _, cx| app.reset_genui_draft(0, &anchor, cx));
        h.draw();
        assert!(reviews().is_empty());
        h.window.simulate_keystroke("space");
        h.window.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("space").unwrap(),
        });
        h.draw();
        assert_eq!(
            reviews(),
            [json!({
                "action":"preview", "anchor":anchor, "digest":digest, "state":{"verify":true}
            })]
        );
        let submit = bounds("genui-submit").unwrap().center();
        h.window.simulate_click(submit, MouseButton::Left);
        h.window.simulate_click(submit, MouseButton::Left);
        h.draw();
        assert_eq!(
            reviews(),
            [json!({
                "action":"decide", "anchor":anchor, "digest":digest, "decision":"submit",
                "actionId":"apply", "state":{"channel":"canary","verify":true}
            })]
        );
        assert!(bounds("genui-submit").is_err());
    }
}

#[test]
fn genui_multiselect_preserves_field_keys_and_reset_never_echoes_a_preview() {
    let mut h = Harness::new(false, false, 1180., 800., vec![]);
    let anchor = "a".repeat(64);
    let digest = "b".repeat(64);
    let message = json!({
        "kind":"tool", "title":"Preflight", "body":"", "anchor":anchor,
        "info":{
            "kind":"genui", "status":"pending", "path":null, "changes":[],
            "review":{
                "kind":"genui", "status":"pending", "digest":digest, "op":"spec",
                "actions":[{"id":"submit","style":"primary"}],
                "genui":{
                    "mode":"spec", "interaction":"blocking",
                    "fields":[{"key":"build.pre-checks","kind":"checkbox_group","label":"Checks",
                       "value":["lint"],"options":[
                        {"value":"lint","label":"Lint"},{"value":"test","label":"Test"}
                    ]}],
                    "submitActions":[{"actionId":"run","label":"Run","variant":"primary"}]
                }
            }
        }
    });
    let (requests, _) = connect(&mut h, json!([message]));
    let reviews = || {
        std::iter::from_fn(|| requests.try_recv().ok())
            .filter_map(|line| match line.request {
                Request::Service {
                    service: "review",
                    data,
                    ..
                } => Some(data),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    h.draw();
    assert!(reviews().is_empty());
    let pick = |h: &mut Harness, from_bottom: f32| {
        let rect = bounds("genui-choices").unwrap();
        let point = gpui::point(
            rect.left() + gpui::px(18.),
            rect.bottom() - gpui::px(from_bottom),
        );
        h.window.simulate_click(point, MouseButton::Left);
        h.draw();
    };
    let preview = |values: &[&str]| {
        json!({
            "action":"preview","anchor":anchor,"digest":digest,"state":{"build.pre-checks":values}
        })
    };
    pick(&mut h, 14.);
    assert_eq!(reviews(), [preview(&["lint", "test"])]);
    pick(&mut h, 46.);
    assert_eq!(reviews(), [preview(&["test"])]);
    h.update(|app, _, cx| app.reset_genui_draft(0, &anchor, cx));
    h.draw();
    h.draw();
    assert!(reviews().is_empty());
    pick(&mut h, 14.);
    assert_eq!(reviews(), [preview(&["lint", "test"])]);
    h.window
        .simulate_click(bounds("genui-submit").unwrap().center(), MouseButton::Left);
    h.draw();
    assert_eq!(
        reviews(),
        [json!({
            "action":"decide","decision":"submit","actionId":"run","anchor":anchor,
            "digest":digest,"state":{"build.pre-checks":["lint","test"]}
        })]
    );
}
