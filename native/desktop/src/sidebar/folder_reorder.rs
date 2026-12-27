//! Reorder whole sidebar folders within one pinned, grouped or ungrouped list.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use gpui::{
    Bounds, Context, Div, Empty, MouseButton, Pixels, Point, ScrollHandle, SharedString, Stateful,
    Window, deferred, div, prelude::*, px,
};

use super::{ProjectSortMode, SidebarData, rows};
use crate::{Workbench, ui::col};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Root,
    Pinned,
    Group,
}

struct Slot {
    path: String,
    bounds: Cell<Bounds<Pixels>>,
}

pub(super) struct FolderDrag {
    slots: Rc<[Slot]>,
    section: Section,
    from: usize,
    start: Cell<Point<Pixels>>,
    scroll: Cell<Pixels>,
}

impl FolderDrag {
    fn matches(&self, slots: &[Slot], section: Section) -> bool {
        self.section == section
            && self
                .slots
                .iter()
                .map(|s| &s.path)
                .eq(slots.iter().map(|s| &s.path))
    }

    fn delta(&self, pointer: Point<Pixels>, scroll: Pixels) -> Point<Pixels> {
        let mut delta = pointer - self.start.get();
        delta.y += self.scroll.get() - scroll;
        delta
    }

    fn scroll_at_edge(&self, handle: &ScrollHandle, window: &mut Window) {
        let pointer = window.mouse_position();
        let viewport = handle.bounds();
        if !viewport.contains(&pointer) {
            return;
        }
        let mut offset = handle.offset();
        let shift = offset.y - self.scroll.get();
        let above = viewport.top() - (self.slots[0].bounds.get().top() + shift);
        let below =
            self.slots[self.slots.len() - 1].bounds.get().bottom() + shift - viewport.bottom();
        let edge = px(28.);
        let speed = (viewport.top() + edge - pointer.y).max(px(0.))
            - (pointer.y - viewport.bottom() + edge).max(px(0.));
        let step = (speed * 0.4).clamp(-below.max(px(0.)), above.max(px(0.)));
        let next = (offset.y + step).clamp(-handle.max_offset().y, px(0.));
        if (next - offset.y).abs() >= px(0.5) {
            offset.y = next;
            handle.set_offset(offset);
            window.request_animation_frame();
        }
    }

    // Compare the leading edge against the original slots. Moving the gap should
    // never cause a stationary pointer to switch back to the previous slot.
    fn destination(&self, dy: Pixels) -> usize {
        let source = self.slots[self.from].bounds.get();
        if dy < px(0.) {
            self.slots[..self.from]
                .iter()
                .take_while(|slot| slot.bounds.get().center().y < source.top() + dy)
                .count()
        } else {
            self.from
                + self.slots[self.from + 1..]
                    .iter()
                    .take_while(|slot| slot.bounds.get().center().y <= source.bottom() + dy)
                    .count()
        }
    }

    fn shift(&self, index: usize, to: usize) -> Pixels {
        let height = self.slots[self.from].bounds.get().size.height;
        if (to..self.from).contains(&index) {
            height
        } else if self.from < index && index <= to {
            -height
        } else {
            px(0.)
        }
    }
}

pub(super) fn draggable(
    button: Stateful<Div>,
    drag: Rc<FolderDrag>,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let view = cx.weak_entity();
    button
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                this.sidebar.folder_press = event.position;
            }),
        )
        .on_drag(drag, move |drag, _, _, cx| {
            let _ = view.update(cx, |this, cx| {
                drag.start.set(this.sidebar.folder_press);
                drag.scroll.set(this.sidebar.scroll_handle.offset().y);
                // GPUI owns the drag. Dropping outside the sidebar releases it too.
                this.sidebar.folder_drag = Rc::downgrade(drag);
                this.sidebar.close_popups();
                cx.notify();
            });
            cx.new(|_| Empty)
        })
}

impl Workbench {
    pub(crate) fn dragging_sidebar_folder(&self) -> bool {
        self.sidebar.folder_drag.strong_count() != 0
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn append_project_folders(
        &self,
        mut scroller: Stateful<Div>,
        paths: &[&str],
        section: Section,
        folders: &HashMap<&str, rows::ProjectFolder<'_>>,
        data: &SidebarData<'_>,
        child_ix: &mut usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let projects = &self.sidebar.projects;
        let enabled = paths.len() > 1
            && (section == Section::Pinned || self.project_sort_mode() == ProjectSortMode::Manual)
            && projects.editor.is_none()
            && projects.confirm_archive.is_none()
            && (self.live.is_none()
                || (self.services_ready() && projects.meta.loaded && !projects.meta.is_busy()));
        if !enabled {
            for &path in paths {
                let mut nested_ix = *child_ix;
                let target = if section == Section::Root {
                    &mut *child_ix
                } else {
                    &mut nested_ix
                };
                scroller = self.append_project_folder(
                    scroller,
                    path,
                    &folders[path],
                    None,
                    data,
                    target,
                    window,
                    cx,
                );
            }
            return scroller;
        }

        let slots: Rc<[Slot]> = paths
            .iter()
            .map(|&path| Slot {
                path: path.to_owned(),
                bounds: Cell::default(),
            })
            .collect();
        let active = self
            .sidebar
            .folder_drag
            .upgrade()
            .filter(|drag| cx.has_active_drag() && drag.matches(&slots, section));
        let preview = active.as_ref().map(|drag| {
            drag.scroll_at_edge(&self.sidebar.scroll_handle, window);
            let delta = drag.delta(
                window.mouse_position(),
                self.sidebar.scroll_handle.offset().y,
            );
            (drag, delta, drag.destination(delta.y))
        });

        for (index, &path) in paths.iter().enumerate() {
            let drag = Rc::new(FolderDrag {
                slots: slots.clone(),
                section,
                from: index,
                start: Cell::default(),
                scroll: Cell::default(),
            });
            let measured = slots.clone();
            let target = slots.clone();
            let wrapper = div()
                .on_children_prepainted(move |bounds, _, _| {
                    measured[index].bounds.set(bounds[0]);
                })
                .w_full()
                .flex_shrink_0()
                .on_drop(cx.listener(move |this, drag: &Rc<FolderDrag>, window, cx| {
                    if drag.matches(&target, section)
                        && this.sidebar.folder_drag.ptr_eq(&Rc::downgrade(drag))
                    {
                        let delta = drag.delta(
                            window.mouse_position(),
                            this.sidebar.scroll_handle.offset().y,
                        );
                        this.commit_folder_drag(drag, drag.destination(delta.y), cx);
                    }
                }));
            let content = self.append_project_folder(
                col()
                    .id(SharedString::from(format!("project-folder:{path}")))
                    .w_full(),
                path,
                &folders[path],
                Some(drag),
                data,
                &mut { *child_ix },
                window,
                cx,
            );
            let wrapper = match preview {
                Some((source, delta, _)) if source.from == index => {
                    let card = content
                        .left(delta.x)
                        .top(delta.y)
                        .bg(self.theme.c("bg-surface"))
                        .rounded(px(8.))
                        .shadow_md();
                    wrapper.child(deferred(card).with_priority(20))
                }
                Some((source, _, to)) => wrapper.child(content.top(source.shift(index, to))),
                None => wrapper.child(content),
            };
            scroller = scroller.child(wrapper);
            if section == Section::Root {
                *child_ix += 1;
            }
        }
        scroller
    }

    // A status filter can hide other members. Resolve the insertion point in
    // the full list, just as the keyboard-accessible Move up/down commands do.
    pub(super) fn folder_order(&self, path: &str, pinned: bool) -> Vec<&str> {
        let meta = &self.sidebar.projects.meta;
        if pinned {
            let Some(live) = &self.live else {
                return self
                    .sidebar
                    .pinned_projects
                    .iter()
                    .map(String::as_str)
                    .collect();
            };
            let mut pairs: Vec<_> = live
                .projects
                .iter()
                .filter_map(|p| p.pinned_at().map(|at| (at, p.path.as_str())))
                .collect();
            pairs.sort_unstable();
            let mut paths: Vec<_> = pairs.into_iter().map(|(_, path)| path).collect();
            rows::order_pinned_projects(&mut paths, &meta.no_project.pinned_project_order);
            return paths;
        }
        let mut paths: Vec<_> = if let Some(live) = &self.live {
            let group = meta.group_id_of(path);
            live.projects
                .iter()
                .filter(|p| p.pinned_at().is_none() && meta.group_id_of(&p.path) == group)
                .map(|p| p.path.as_str())
                .collect()
        } else {
            let (ids, _, _) = rows::visible_rows(&self.sessions);
            rows::project_rows(
                None,
                &self.sidebar.pinned_projects,
                &self.sessions,
                &ids,
                &self.sidebar.hierarchy.borrow(),
                &[],
            )
            .unpinned_projects
        };
        rows::order_manual_projects(&mut paths, &meta.by_path);
        paths
    }

    fn commit_folder_drag(&mut self, drag: &FolderDrag, to: usize, cx: &mut Context<Self>) {
        if drag.from == to {
            return;
        }
        let path = drag.slots[drag.from].path.as_str();
        let target = drag.slots[to].path.as_str();
        let pinned = drag.section == Section::Pinned;
        let mut order = self.folder_order(path, pinned);
        let (Some(from), Some(to)) = (
            order.iter().position(|&p| p == path),
            order.iter().position(|&p| p == target),
        ) else {
            return;
        };
        let moved = order.remove(from);
        order.insert(to, moved);
        if self.live.is_some() && !pinned {
            let before = order.get(to + 1).map(|p| (*p).to_owned());
            self.move_live_project(path, before.as_deref(), None, cx);
            return;
        }
        let order: Vec<_> = order.into_iter().map(str::to_owned).collect();
        if self.live.is_some() {
            self.set_live_pinned_project_order(&order, cx);
        } else if pinned {
            self.sidebar.pinned_projects = order;
        } else {
            for (index, path) in order.into_iter().filter(|p| !p.is_empty()).enumerate() {
                self.sidebar
                    .projects
                    .meta
                    .by_path
                    .entry(path)
                    .or_default()
                    .order = Some(index);
            }
        }
        cx.notify();
    }
}
