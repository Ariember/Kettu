use gpui::{Context, Div, Window};
use serde_json::Value;

use crate::{Workbench, pages::overview::plugin_cards::CardSlotKind};

impl Workbench {
    pub(super) fn sync_usage_plugin_cards(&mut self, cx: &mut Context<Self>) {
        self.sync_plugin_cards(CardSlotKind::Usage, cx);
    }

    /// Wire into `receive_market` (before `receive_market_views`) to route `usage.card`
    /// `views.data` / `views.action` responses and observe `views.changed` broadcasts.
    pub(crate) fn receive_usage_plugin_cards(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.receive_plugin_cards_response(CardSlotKind::Usage, id, token, result, window, cx)
    }

    pub(crate) fn clear_usage_plugin_cards_on_disconnect(&mut self) {
        self.pages.usage.plugin_cards.clear_on_disconnect();
    }

    pub(super) fn render_usage_plugin_cards(
        &self,
        container_width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        self.render_plugin_card_slot(CardSlotKind::Usage, container_width, cx)
    }
}

#[cfg(test)]
mod tests {
    use crate::pages::overview::plugin_cards::CardSlotKind;

    #[test]
    fn usage_card_slot_name_matches_shared_contract() {
        assert_eq!(CardSlotKind::Usage.slot_name(), "usage.card");
        assert_eq!(CardSlotKind::Overview.slot_name(), "overview.card");
    }
}
