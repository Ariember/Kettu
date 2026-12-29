//! Native GenUI controls for Kettu. Hosts own the session and decide which events to accept.
//! Local navigation never changes the values sent to an agent.
use std::{collections::HashMap, rc::Rc};

use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};

use crate::ui::Theme;

mod card;
pub(crate) mod chart;
mod choices;
mod fields;
mod model;
pub(crate) mod table;

pub(crate) use card::{CardView, render_submit_button};
pub(crate) use model::*;

pub(crate) struct Target {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub anchor: Option<String>,
    pub digest: String,
}

impl Target {
    pub(crate) fn view_key(&self) -> (usize, String) {
        (
            self.session_ix,
            self.anchor
                .clone()
                .unwrap_or_else(|| format!("msg:{}", self.msg_ix)),
        )
    }
}

pub(crate) struct RenderOpts {
    pub target: Rc<Target>,
    pub focused: bool,
    pub width: f32,
    pub t: Theme,
    pub code_family: &'static str,
}

pub(crate) trait Host: Sized + 'static {
    fn on_genui(
        &mut self,
        target: &Target,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

pub(crate) enum Event {
    Resized,
    Change {
        key: String,
        value: GenUiValue,
    },
    Edit {
        key: String,
        initial: String,
        placeholder: String,
    },
    Submit {
        action_id: String,
    },
    Local(LocalAction),
}

pub(crate) enum LocalAction {
    Tab {
        group: String,
        tab: String,
    },
    SelectPoint {
        chart: String,
        label: String,
    },
    Filter {
        table: String,
        index: Option<usize>,
    },
    Sort {
        table: String,
        column: String,
        default_sort: Option<(String, bool)>,
    },
    Search {
        table: String,
        placeholder: String,
    },
    ClearSearch {
        table: String,
    },
}

#[derive(Default)]
struct TableState {
    active_filter: Option<usize>,
    sort_key: Option<String>,
    sort_desc: bool,
    sort_initialized: bool,
    search_input: Option<Entity<InputState>>,
    search_subscription: Option<Subscription>,
}

#[derive(Default)]
pub(crate) struct ViewState {
    active_tabs: HashMap<String, String>,
    tables: HashMap<String, TableState>,
    chart_points: HashMap<String, String>,
}

impl ViewState {
    pub(crate) fn select_tab(&mut self, group: String, tab: String) {
        if !group.is_empty() && !tab.is_empty() {
            self.active_tabs.insert(group, tab);
        }
    }

    pub(crate) fn apply(
        &mut self,
        action: LocalAction,
        window: &mut Window,
        cx: &mut Context<impl Host>,
    ) {
        match action {
            LocalAction::Tab { group, tab } => self.select_tab(group, tab),
            LocalAction::SelectPoint { chart, label } => {
                if label.is_empty() {
                    self.chart_points.remove(&chart);
                } else {
                    self.chart_points.insert(chart, label);
                }
            }
            LocalAction::Filter { table, index } => {
                self.tables.entry(table).or_default().active_filter = index;
            }
            LocalAction::Sort {
                table,
                column,
                default_sort,
            } => {
                let view = self.tables.entry(table).or_default();
                if !view.sort_initialized {
                    if let Some((key, desc)) = default_sort {
                        view.sort_key = Some(key);
                        view.sort_desc = desc;
                    }
                    view.sort_initialized = true;
                }
                if view.sort_key.as_deref() == Some(&column) {
                    view.sort_desc = !view.sort_desc;
                } else {
                    view.sort_key = Some(column);
                    view.sort_desc = false;
                }
            }
            LocalAction::Search { table, placeholder } => {
                let view = self.tables.entry(table).or_default();
                let input = view.search_input.get_or_insert_with(|| {
                    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                    view.search_subscription =
                        Some(
                            cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
                                if matches!(event, InputEvent::Change) {
                                    cx.notify();
                                }
                            }),
                        );
                    input
                });
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            LocalAction::ClearSearch { table } => {
                if let Some(input) = self
                    .tables
                    .get(&table)
                    .and_then(|view| view.search_input.as_ref())
                {
                    input.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                        s.focus(window, cx);
                    });
                }
            }
        }
        cx.notify();
    }
}
