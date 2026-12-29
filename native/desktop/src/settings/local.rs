//! Live sections use the workbench's normal navigation, cards and controls.
//! Never seed account, usage or tool rows from the sample projects.
mod client;
pub(super) use client::browser;
mod controls;
pub(super) mod devtools;
pub(super) mod system;

use super::{
    SectionId, SubPage,
    controls::{empty_state_card, secondary_btn},
};
use crate::Workbench;
use gpui::{Context, Div, Entity, Window, prelude::*};
use gpui_component::input::InputState;

pub(super) fn connection(this: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let failed =
        this.live_settings.failed || this.live.as_ref().is_some_and(|live| live.error.is_some());
    let action = failed.then(|| {
        secondary_btn(
            t,
            "reload-settings",
            t.tr("Retry", "重试"),
            Some("RefreshIcon"),
            cx,
            |this, window, cx| {
                if this.services_ready() {
                    this.load_live_settings(cx);
                } else {
                    this.retry_live(this.active, window, cx);
                }
            },
        )
        .into_any_element()
    });
    empty_state_card(
        t,
        "Settings01Icon",
        t.tr("Settings", "设置"),
        if failed {
            t.tr(
                "Could not load settings from this computer.",
                "无法从本机读取设置。",
            )
        } else {
            t.tr("Loading settings…", "正在载入设置…")
        },
        action,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveRoute {
    Account,
    CloudSync,
    Browser,
    Hosts,
    Agents,
    Roles,
    Admin,
    Memory,
    Providers,
    Remote,
    SshServers,
    Workflows,
    Bots,
    Devtools,
    Advanced,
    Updates,
    About,
    SharedPage,
}

fn route_for(section: SectionId, subpage: Option<&SubPage>) -> LiveRoute {
    use SectionId::*;
    match section {
        Account if subpage == Some(&SubPage::CloudSync) => LiveRoute::CloudSync,
        Account => LiveRoute::Account,
        Browser => LiveRoute::Browser,
        Hosts => LiveRoute::Hosts,
        Agents => LiveRoute::Agents,
        Roles => LiveRoute::Roles,
        Harnesses | Permissions | Storage | Artifacts => LiveRoute::Admin,
        Memory => LiveRoute::Memory,
        Providers => LiveRoute::Providers,
        Remote => LiveRoute::Remote,
        SshServers => LiveRoute::SshServers,
        Workflows => LiveRoute::Workflows,
        Bots => LiveRoute::Bots,
        Devtools => LiveRoute::Devtools,
        Advanced => LiveRoute::Advanced,
        Updates => LiveRoute::Updates,
        About => LiveRoute::About,
        General | Appearance | Layout | Conversation | Notifications | Shortcuts => {
            LiveRoute::SharedPage
        }
    }
}

pub(super) fn section(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    match route_for(this.settings.section, this.settings.subpage.as_ref()) {
        LiveRoute::Account => Some(this.render_live_account(cx)),
        LiveRoute::CloudSync => Some(client::cloud_sync(this, cx)),
        LiveRoute::Browser => Some(client::browser(this, cx)),
        LiveRoute::Hosts => Some(this.render_live_hosts_settings(window, cx)),
        LiveRoute::Agents => Some(super::agents_page::render_live_agents_page(
            this,
            title_input,
            window,
            cx,
        )),
        LiveRoute::Roles => Some(this.render_live_roles_settings(window, cx)),
        LiveRoute::Admin => Some(this.render_live_admin_settings(window, cx)),
        LiveRoute::Memory => Some(this.render_live_memory_settings(window, cx)),
        LiveRoute::Providers => Some(this.render_live_providers_settings(window, cx)),
        LiveRoute::Remote => Some(this.render_live_access_settings(window, cx)),
        LiveRoute::SshServers => Some(this.render_live_ssh_section(window, cx)),
        LiveRoute::Workflows => Some(super::workflows::render(this, window, cx)),
        LiveRoute::Bots => Some(super::bots::render(this, window, cx)),
        LiveRoute::Devtools => Some(devtools::render(this, window, cx)),
        LiveRoute::Advanced => Some(system::advanced(this, window, cx)),
        LiveRoute::Updates => Some(system::updates(this, cx)),
        LiveRoute::About => Some(system::about(this, cx)),
        LiveRoute::SharedPage => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{LiveRoute, route_for};
    use crate::settings::{SectionId, SubPage, catalog::ALL_SECTIONS};

    #[test]
    fn live_routes_cover_every_host_app_and_isolated_section() {
        use SectionId::*;
        for &section in ALL_SECTIONS {
            let route = route_for(section, None);
            match section {
                Harnesses | Permissions | Storage | Artifacts => {
                    assert_eq!(route, LiveRoute::Admin);
                }
                General | Appearance | Layout | Conversation | Notifications | Shortcuts => {
                    assert_eq!(route, LiveRoute::SharedPage);
                }
                _ => {
                    assert_ne!(
                        route,
                        LiveRoute::SharedPage,
                        "live section {section:?} must not fall back to preview pages"
                    );
                }
            }
        }
        assert_eq!(route_for(Account, None), LiveRoute::Account);
        assert_eq!(
            route_for(Account, Some(&SubPage::CloudSync)),
            LiveRoute::CloudSync
        );
        assert_eq!(route_for(Browser, None), LiveRoute::Browser);
        assert_eq!(route_for(Hosts, None), LiveRoute::Hosts);
        assert_eq!(route_for(SshServers, None), LiveRoute::SshServers);
        assert_eq!(route_for(Devtools, None), LiveRoute::Devtools);
        assert_eq!(route_for(Bots, None), LiveRoute::Bots);
        assert_eq!(route_for(Advanced, None), LiveRoute::Advanced);
        assert_eq!(route_for(Updates, None), LiveRoute::Updates);
        assert_eq!(route_for(About, None), LiveRoute::About);
    }
}
