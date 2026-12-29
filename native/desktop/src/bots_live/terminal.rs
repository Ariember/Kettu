use super::{LiveBotMode, LiveDetailTab};
use crate::{Page, Workbench, terminal_live::Panel};
use gpui::Context;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct BotTerminal {
    row: Option<usize>,
    open: bool,
    password: Option<usize>,
    activity: bool,
}

pub(crate) struct TerminalButton {
    pub(crate) row: usize,
    pub(crate) open: bool,
    pub(crate) password: bool,
    pub(crate) running: bool,
    pub(crate) activity: bool,
    pub(crate) count: usize,
}

impl BotTerminal {
    fn watch(&mut self, row: Option<usize>) {
        if row != self.row {
            *self = Self {
                row,
                ..Default::default()
            };
        }
    }

    fn sync(&mut self, panel: &mut Panel, activity: bool) {
        if !panel.loaded || panel.restricted || panel.tabs.is_empty() {
            self.open = false;
            self.password = None;
            self.activity = false;
            return;
        }
        let password = panel
            .tabs
            .iter()
            .find(|tab| tab.info.waiting_password && tab.info.exit_code.is_none())
            .map(|tab| tab.id);
        if let Some(id) = password
            && self.password != password
        {
            self.open = true;
            panel.select(id, true);
            panel.focus_requested = true;
        }
        self.password = password;
        self.activity = !self.open && (self.activity || activity);
    }

    fn toggle(&mut self, panel: &mut Panel) {
        self.open = !self.open;
        self.activity = false;
        panel.focus_requested = self.open;
        if self.open
            && let Some(id) = self
                .password
                .or_else(|| panel.tabs.first().map(|tab| tab.id))
        {
            panel.select(id, true);
        }
    }
}

impl Workbench {
    pub(crate) fn bot_terminal_session_id(&self) -> Option<&str> {
        if self.page != Page::Bots
            || self.live_bots.mode != LiveBotMode::Browse
            || self.live_bots.detail_tab != LiveDetailTab::Chat
            || self.live_bots.history_read_only
            || self.live_bots.history_error.is_some()
            || !self.services_ready()
            || self.is_live_bot_home_offline()
        {
            return None;
        }
        let bot = self.live_bots.selected_bot()?;
        let selected = self.live_bots.selected_chat_id.as_deref();
        if bot.active_chat(selected).is_some_and(|chat| chat.archived) {
            return None;
        }
        let session = bot.active_chat_session_id(selected)?;
        (self.live_bots.history_session_id.as_deref() == Some(session)).then_some(session)
    }

    pub(crate) fn bot_terminal_row(&self) -> Option<usize> {
        let session = self.bot_terminal_session_id()?;
        let id = self.live.as_ref()?.linked_row(session)?;
        let row = self.sessions.get(id)?;
        (row.session_available()
            && row.live.session_key() == Some(session)
            && row.live.source.origin.as_deref() == Some("bot_main")
            && row.live.source.bot_id.as_deref()
                == Some(self.live_bots.selected_bot()?.id.as_str())
            && row.workspace_folder().is_some())
        .then_some(id)
    }

    pub(crate) fn terminal_row(&self) -> Option<usize> {
        if self.page == Page::Bots {
            return self
                .bot_terminal_row()
                .filter(|&id| self.sessions[id].live.current());
        }
        Some(self.active)
    }

    pub(crate) fn current_terminal_panel(&self) -> Option<&Panel> {
        self.live_terminal.panels.get(&self.terminal_row()?)
    }

    pub(crate) fn current_terminal_panel_mut(&mut self) -> Option<&mut Panel> {
        let id = self.terminal_row()?;
        self.live_terminal.panels.get_mut(&id)
    }

    pub(crate) fn sync_bot_terminal(&mut self, cx: &mut Context<Self>) {
        let id = self.terminal_row();
        if id != self.live_bots.terminal.row
            && let Some(panel) = self.current_terminal_panel_mut()
        {
            panel.revisit_bot_chat();
        }
        self.live_bots.terminal.watch(id);
        if let Some(id) = id {
            self.load_terminals(cx);
            if let Some(panel) = self.live_terminal.panels.get_mut(&id) {
                self.live_bots.terminal.sync(panel, false);
            }
        }
    }

    pub(crate) fn update_bot_terminal(
        &mut self,
        id: usize,
        activity: bool,
        cx: &mut Context<Self>,
    ) {
        if self.page == Page::Bots
            && self.terminal_row() == Some(id)
            && let Some(panel) = self.live_terminal.panels.get_mut(&id)
        {
            self.live_bots.terminal.watch(Some(id));
            self.live_bots.terminal.sync(panel, activity);
            cx.notify();
        }
    }

    pub(crate) fn bot_terminal_open(&self) -> bool {
        self.page == Page::Bots
            && self.live_bots.terminal.open
            && self
                .terminal_row()
                .is_some_and(|id| self.live_bots.terminal.row == Some(id))
    }

    pub(crate) fn bot_terminal_button(&self) -> Option<TerminalButton> {
        let state = &self.live_bots.terminal;
        let row = state.row?;
        if self.page != Page::Bots || self.terminal_row() != Some(row) {
            return None;
        }
        let panel = self.live_terminal.panels.get(&row)?;
        if panel.restricted || !panel.loaded || panel.tabs.is_empty() {
            return None;
        }
        Some(TerminalButton {
            row,
            open: state.open,
            password: state.password.is_some(),
            running: panel.tabs.iter().any(|tab| {
                tab.info.is_agent_exclusive() || (tab.info.busy && tab.info.exit_code.is_none())
            }),
            activity: state.activity,
            count: panel.tabs.len(),
        })
    }

    pub(crate) fn toggle_bot_terminal(&mut self, id: usize, cx: &mut Context<Self>) {
        if self
            .bot_terminal_button()
            .is_some_and(|button| button.row == id)
            && let Some(panel) = self.live_terminal.panels.get_mut(&id)
        {
            self.live_bots.terminal.toggle(panel);
            self.clear_terminal_selection(cx);
            cx.notify();
        }
    }
}
