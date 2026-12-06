//! Back and forward through the conversations opened, as a browser does, driven
//! by the mouse's side buttons.

use twilight_model::id::{
    Id,
    marker::{ChannelMarker, GuildMarker},
};

/// Older places are forgotten past this.
const MAX_HISTORY: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Location {
    Guild {
        guild: Id<GuildMarker>,
        channel: Id<ChannelMarker>,
    },
    Dm(Id<ChannelMarker>),
    Friends,
}

#[derive(Default)]
pub(super) struct Navigation {
    back: Vec<Location>,
    forward: Vec<Location>,
    current: Option<Location>,
}

impl Navigation {
    /// A place the user went to; going anywhere new drops what was ahead.
    pub fn visit(&mut self, location: Location) {
        if self.current == Some(location) {
            return;
        }
        if let Some(previous) = self.current.replace(location) {
            self.back.push(previous);
            if self.back.len() > MAX_HISTORY {
                self.back.remove(0);
            }
        }
        self.forward.clear();
    }

    /// Entries `valid` rejects (a guild left since) are skipped and forgotten.
    pub fn back(&mut self, valid: impl Fn(&Location) -> bool) -> Option<Location> {
        let target = pop_valid(&mut self.back, valid)?;
        if let Some(current) = self.current.replace(target) {
            self.forward.push(current);
        }
        Some(target)
    }

    pub fn forward(&mut self, valid: impl Fn(&Location) -> bool) -> Option<Location> {
        let target = pop_valid(&mut self.forward, valid)?;
        if let Some(current) = self.current.replace(target) {
            self.back.push(current);
        }
        Some(target)
    }

    /// Where a step actually landed, which may not be where it aimed, without
    /// recording it as a visit.
    pub fn settle(&mut self, location: Option<Location>) {
        if location.is_some() {
            self.current = location;
        }
    }
}

fn pop_valid(stack: &mut Vec<Location>, valid: impl Fn(&Location) -> bool) -> Option<Location> {
    while let Some(location) = stack.pop() {
        if valid(&location) {
            return Some(location);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dm(id: u64) -> Location {
        Location::Dm(Id::new(id))
    }

    #[test]
    fn steps_back_and_forward() {
        let mut nav = Navigation::default();
        nav.visit(dm(1));
        nav.visit(dm(2));
        nav.visit(dm(3));
        assert_eq!(nav.back(|_| true), Some(dm(2)));
        assert_eq!(nav.back(|_| true), Some(dm(1)));
        assert_eq!(nav.back(|_| true), None);
        assert_eq!(nav.forward(|_| true), Some(dm(2)));
        assert_eq!(nav.forward(|_| true), Some(dm(3)));
        assert_eq!(nav.forward(|_| true), None);
    }

    #[test]
    fn a_new_visit_drops_forward() {
        let mut nav = Navigation::default();
        nav.visit(dm(1));
        nav.visit(dm(2));
        nav.back(|_| true);
        nav.visit(dm(3));
        assert_eq!(nav.forward(|_| true), None);
        assert_eq!(nav.back(|_| true), Some(dm(1)));
    }

    #[test]
    fn invalid_entries_are_skipped() {
        let mut nav = Navigation::default();
        nav.visit(dm(1));
        nav.visit(dm(2));
        nav.visit(dm(3));
        assert_eq!(nav.back(|location| *location != dm(2)), Some(dm(1)));
        assert_eq!(nav.forward(|_| true), Some(dm(3)));
    }

    #[test]
    fn history_is_capped() {
        let mut nav = Navigation::default();
        for id in 1..=(MAX_HISTORY as u64 + 10) {
            nav.visit(dm(id));
        }
        let mut steps = 0;
        while nav.back(|_| true).is_some() {
            steps += 1;
        }
        assert_eq!(steps, MAX_HISTORY);
    }
}
