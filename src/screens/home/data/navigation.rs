use gpui_kit::*;

use crate::screens::home::navigation::Location;
use crate::screens::home::{HomeScreen, View};

impl HomeScreen {
    /// Where the screen is, or `None` while a guild's channel list is still
    /// coming and nothing is open in it yet.
    fn location(&self) -> Option<Location> {
        match self.view {
            View::DirectMessages => Some(match self.selected_channel {
                Some(channel) => Location::Dm(channel),
                None => Location::Friends,
            }),
            View::Guild => Some(Location::Guild {
                guild: self.selected_guild?,
                channel: self.selected_channel?,
            }),
        }
    }

    /// Called each frame, so every way of getting somewhere (clicks, links, the
    /// quick switcher, notifications) is recorded without each having to.
    pub(in crate::screens::home) fn sync_navigation(&mut self) {
        if let Some(location) = self.location() {
            self.navigation.visit(location);
        }
    }

    pub(in crate::screens::home) fn navigate_back(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_navigation();
        let guilds = &self.guilds;
        let target = self.navigation.back(|location| can_open(guilds, location));
        if let Some(target) = target {
            self.open_location(target, window, cx);
        }
    }

    pub(in crate::screens::home) fn navigate_forward(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_navigation();
        let guilds = &self.guilds;
        let target = self
            .navigation
            .forward(|location| can_open(guilds, location));
        if let Some(target) = target {
            self.open_location(target, window, cx);
        }
    }

    fn open_location(&mut self, location: Location, window: &mut Window, cx: &mut Context<Self>) {
        match location {
            Location::Friends => self.show_friends(window, cx),
            Location::Dm(channel) => self.open_dm(channel, window, cx),
            Location::Guild { guild, channel } => {
                // Opening the guild reopens its last channel, so this one opens even
                // if its list has yet to arrive. A voice channel is passed over there.
                self.last_guild_channel.insert(guild, channel);
                self.select_guild(guild, window, cx);
                match self.channel_info(channel).map(|info| info.kind.is_voice()) {
                    // A call's stage only exists while in it.
                    Some(true) if self.in_voice_channel(channel) => {
                        self.show_voice_channel(channel, window, cx)
                    }
                    Some(false) => self.select_channel(channel, window, cx),
                    _ => {}
                }
            }
        }
        self.navigation.settle(self.location());
        cx.notify();
    }
}

fn can_open(guilds: &[crate::discord::Guild], location: &Location) -> bool {
    match location {
        Location::Guild { guild, .. } => guilds.iter().any(|g| g.id == *guild),
        Location::Dm(_) | Location::Friends => true,
    }
}
