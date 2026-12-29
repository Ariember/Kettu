//! One OpenUI view per contiguous group of choice fields. Only slot numbers and
//! known component names enter the program. All projected strings are data.
use super::{Event, GenUiField, GenUiFieldKind as Kind, GenUiValue, Host, RenderOpts};
use crate::ui::{openui::Appearance, test_target};
use gpui::{
    App, Context, Entity, IntoElement, MouseButton, RenderOnce, Subscription, Window, div,
    prelude::*,
};
use gpui_intelligent_ui::{AnswerBlock, BlockEvent, HostEvent, State, UiEvent};
use serde_json::{Value, json};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

pub(super) fn supported(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Select | Kind::Segmented | Kind::RadioGroup | Kind::CheckboxGroup
    )
}

type Dispatch = Rc<dyn Fn(Event, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub(super) struct Choices {
    id: u64,
    fields: Vec<GenUiField>,
    appearance: Appearance,
    locked: bool,
    dispatch: Dispatch,
}

impl Choices {
    pub(super) fn new(
        first: usize,
        fields: Vec<GenUiField>,
        opts: &RenderOpts,
        interactive: bool,
        cx: &mut Context<impl Host>,
    ) -> Self {
        let host = cx.weak_entity();
        let target = opts.target.clone();
        let mut id = DefaultHasher::new();
        (
            target.session_ix,
            target.msg_ix,
            &target.anchor,
            &target.digest,
            first,
        )
            .hash(&mut id);
        for field in &fields {
            (&field.key, std::mem::discriminant(&field.kind)).hash(&mut id);
        }
        Self {
            id: id.finish(),
            fields,
            // Only disable the controls. The host already displays review status.
            appearance: Appearance::new(opts.t, false),
            locked: !interactive,
            dispatch: Rc::new(move |event, window, cx| {
                if let Some(host) = host.upgrade() {
                    host.update(cx, |this, cx| this.on_genui(&target, event, window, cx));
                }
            }),
        }
    }
}

fn program(fields: &[GenUiField]) -> String {
    let mut nodes = Vec::new();
    let mut defs = String::new();
    for (i, field) in fields.iter().enumerate() {
        let control = match field.kind {
            Kind::Segmented => format!("Col([Label($l{i}),SegmentedControl($v{i},$o{i})],4)"),
            Kind::Select => format!("Select($v{i},$o{i},$l{i},$p{i})"),
            Kind::RadioGroup => format!("RadioGroup($v{i},$o{i},$l{i})"),
            Kind::CheckboxGroup => format!("CheckboxGroup($v{i},$o{i},$l{i})"),
            _ => unreachable!("only choice controls are grouped"),
        };
        nodes.push(control);
        nodes.push(format!("$d{i} ? Caption($d{i}) : null"));
        defs.push_str(&format!(
            "\n$v{i}=null\n$l{i}=\"\"\n$d{i}=\"\"\n$o{i}=[]\n$p{i}=\"\""
        ));
    }
    format!(
        "root=Disabled($locked,[{}])\n$locked=false{defs}",
        nodes.join(",")
    )
}

// A preview can replace the options of a conditional field while its draft
// still belongs to the previous branch. Keep the host's draft intact until
// an actual edit and compare view events against the same visible selection.
fn selection(field: &GenUiField) -> Value {
    let allowed = |value: &str| field.options.iter().any(|opt| opt.value == value);
    match (&field.kind, &field.value) {
        (Kind::CheckboxGroup, GenUiValue::List(values)) => {
            let mut seen = std::collections::HashSet::new();
            Value::Array(
                values
                    .iter()
                    .filter(|v| allowed(v) && seen.insert(v.as_str()))
                    .cloned()
                    .map(Value::String)
                    .collect(),
            )
        }
        (Kind::CheckboxGroup, _) => Value::Array(Vec::new()),
        (_, GenUiValue::String(v)) if allowed(v) => Value::String(v.clone()),
        _ => Value::String(String::new()),
    }
}

fn snapshot(fields: &[GenUiField], locked: bool) -> State {
    let mut data = State::new();
    data.insert("locked".into(), Value::Bool(locked));
    for (i, field) in fields.iter().enumerate() {
        data.insert(format!("v{i}"), selection(field));
        data.insert(format!("l{i}"), Value::String(field.label.clone()));
        data.insert(
            format!("d{i}"),
            Value::String(field.description.clone().unwrap_or_default()),
        );
        if field.kind == Kind::Select {
            data.insert(
                format!("p{i}"),
                Value::String(field.placeholder.clone().unwrap_or_default()),
            );
        }
        let options = field
            .options
            .iter()
            .map(|o| json!({"value":o.value,"label":o.label,"description":o.description}))
            .collect();
        data.insert(format!("o{i}"), Value::Array(options));
    }
    data
}

struct Mounted {
    answer: Entity<AnswerBlock>,
    appearance: Appearance,
    locked: bool,
    fields: Vec<GenUiField>,
    _events: [Subscription; 2],
}

impl Mounted {
    fn new(group: &Choices, window: &Window, cx: &mut Context<Self>) -> Self {
        let answer = AnswerBlock::from_fence(
            "openui",
            program(&group.fields),
            Some(snapshot(&group.fields, group.locked)),
            group.appearance.language,
            cx,
        )
        .expect("OpenUI fence");
        group.appearance.apply(&answer, cx);
        let dispatch = group.dispatch.clone();
        let edits = cx.subscribe_in(
            &answer,
            window,
            move |this, _, event: &BlockEvent, window, cx| {
                if this.locked || !matches!(event.event, UiEvent::Changed) {
                    return;
                }
                let values = event.view.read(cx).runtime().state();
                let mut changes = Vec::new();
                for (i, field) in this.fields.iter_mut().enumerate() {
                    let Some(next) = values.get(&format!("v{i}")) else {
                        continue;
                    };
                    if *next != selection(field) {
                        let value: GenUiValue = serde_json::from_value(next.clone())
                            .expect("typed OpenUI choice value");
                        field.value = value.clone();
                        changes.push(Event::Change {
                            key: field.key.clone(),
                            value,
                        });
                    }
                }
                for event in changes {
                    dispatch(event, window, cx);
                }
            },
        );
        let dispatch = group.dispatch.clone();
        let size = cx.subscribe_in(
            &answer,
            window,
            move |_, _, event: &HostEvent, window, cx| {
                if matches!(
                    event,
                    HostEvent::Resized(_) | HostEvent::PreparationFailed(_)
                ) {
                    dispatch(Event::Resized, window, cx);
                }
            },
        );
        Self {
            answer,
            appearance: group.appearance,
            locked: group.locked,
            fields: group.fields.clone(),
            _events: [edits, size],
        }
    }

    fn sync(
        &mut self,
        group: Choices,
        cx: &mut Context<Self>,
    ) -> Result<(), gpui_intelligent_ui::PatchError> {
        if self.appearance != group.appearance {
            group.appearance.apply(&self.answer, cx);
            self.appearance = group.appearance;
        }
        if (self.fields != group.fields || self.locked != group.locked)
            && let Some(base) = self.answer.read(cx).revision(cx)
        {
            let data = snapshot(&group.fields, group.locked);
            self.answer
                .update(cx, |block, cx| block.apply_patch(base, data, cx))?;
            self.fields = group.fields;
            self.locked = group.locked;
        }
        Ok(())
    }
}

impl RenderOnce for Choices {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mount = window.use_keyed_state(("genui-choices", self.id), cx, |window, cx| {
            Mounted::new(&self, window, cx)
        });
        let label = self.appearance.language;
        let node = test_target(div().w_full().min_w_0(), "genui-choices")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        match mount.update(cx, |m, cx| m.sync(self, cx)) {
            Ok(()) => node.child(mount.read(cx).answer.clone()),
            Err(_) => node.child(if label == gpui_intelligent_ui::Language::Chinese {
                "无法更新表单选项。"
            } else {
                "Unable to update form options."
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_intelligent_ui::{Component, Runtime};

    #[test]
    fn genui_projection_uses_data_slots_for_all_untrusted_labels_and_values() {
        let label = "a\"), Button(\"Do not run\", @Submit(\"apply\"))\n\n$broken =";
        let fields: Vec<GenUiField> = serde_json::from_value(json!([
            {"kind":"segmented", "key":"a.b-c", "value":"a", "label":label, "options":[{"value":"a","label":label}]},
            {"kind":"select", "key":"c", "value":"", "label":"Select", "options":[{"value":label,"label":"Other"}]},
            {"kind":"radio_group", "key":"d", "value":"on", "label":label,"options":[{"value":"on","label":"On"}]},
            {"kind":"checkbox_group", "key":"e", "value":[label], "label":"Multi", "options":[{"value":label,"label":"A"}]}
        ])).unwrap();
        let source = program(&fields);
        assert!(!source.contains("a.b-c") && !source.contains(label));
        let mut rt = Runtime::parse(&source).unwrap();
        rt.restore(snapshot(&fields, false)).unwrap();
        let doc = rt.render().unwrap();
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
        assert!(doc.queries.is_empty());
        let mut controls = Vec::new();
        doc.root.visit(&mut |node| {
            assert_ne!(node.kind, Component::Button);
            if node.binding.is_some() {
                controls.push(node.kind);
            }
        });
        assert_eq!(
            controls,
            [
                Component::SegmentedControl,
                Component::Select,
                Component::RadioGroup,
                Component::CheckboxGroup
            ]
        );
        assert_eq!(rt.state()["l0"], label);
        let revision = rt.revision();
        rt.apply_patch(revision, snapshot(&fields, true)).unwrap();
        assert!(rt.render().unwrap().root.bool(0));
        assert_eq!(rt.state()["v3"], json!([label]));
    }

    #[test]
    fn genui_new_options_keep_a_stale_draft_editable_without_echoing_it() {
        let mut fields: Vec<GenUiField> = serde_json::from_value(json!([
            {"kind":"select","key":"region","label":"Region","value":"cn",
             "options":[{"value":"cn","label":"China"}]},
            {"kind":"checkbox_group","key":"tasks","label":"Tasks","value":["test","lint"],
             "options":[{"value":"test","label":"Test"},{"value":"lint","label":"Lint"}]}
        ]))
        .unwrap();
        let mut rt = Runtime::parse(&program(&fields)).unwrap();
        rt.restore(snapshot(&fields, false)).unwrap();
        fields[0].options[0].value = "eu".into();
        fields[0].options[0].label = "Europe".into();
        fields[1].options.remove(0);
        fields[1].value = GenUiValue::List(vec!["test".into(), "lint".into(), "lint".into()]);
        rt.apply_patch(rt.revision(), snapshot(&fields, false))
            .unwrap();
        assert_eq!(rt.state()["v0"], "");
        assert_eq!(rt.state()["v1"], json!(["lint"]));
        assert_eq!(fields[0].value.to_json(), "cn");
        assert_eq!(fields[1].value.to_json(), json!(["test", "lint", "lint"]));
        rt.set("v0", json!("eu")).unwrap();
        assert_ne!(rt.state()["v0"], selection(&fields[0]));
        assert_eq!(rt.state()["v1"], selection(&fields[1]));
    }
}
