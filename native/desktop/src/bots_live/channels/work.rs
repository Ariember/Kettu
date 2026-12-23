//! Bridge exposing live Bot channel pending replies and asking groups for the Work tab.
//! Reuses `channels::State::pending_summary_for` and `Workbench::ensure_bot_channels` without
//! duplicating snapshot state or channel RPCs.

use gpui::Context;

use super::{BotChannelPendingSummary, LiveBotMode};
use crate::{Page, Workbench};

impl Workbench {
    /// Ensures channel pending-reply and asking-group state is loaded for `bot_id` when the user
    /// is viewing that Bot on the `Work` (or `Overview`) tab. Deduplicates against in-flight
    /// requests inside `ensure_bot_channels`.
    pub(crate) fn ensure_bot_channels_for_work(&mut self, bot_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.page != Page::Bots
            || self.live_bots.mode != LiveBotMode::Browse
        {
            return;
        }
        if self
            .live_bots
            .selected_bot()
            .is_some_and(|bot| bot.id == bot_id)
        {
            self.ensure_bot_channels(cx);
        }
    }

    /// Returns the loaded channel pending summary for `bot_id`, if the current channel snapshot
    /// belongs to `bot_id`.
    pub(crate) fn bot_channel_pending_for(&self, bot_id: &str) -> Option<BotChannelPendingSummary> {
        self.live_bots.channel_settings.pending_summary_for(bot_id)
    }
}
