//! One channel of a running film in shades of grey (the keys R, G, B and A). It is made from the pictures that wait ready, a few frames
//! before they are due, so no file is read again and the colours are back at once.

use std::sync::Arc;

use gpui::{AppContext as _, Context, Task};

use super::player::Player;
use super::reader::{Found, Shot};

/// So many frames before it is due a picture is made: that takes a few hundredths of a second, several of them at the same time.
const AHEAD: usize = 8;

/// How many of them there may be at most, where the film's pictures of `bytes` each may take `budget`: an eighth of that beside them, and
/// never fewer than the one that is due and the next. (While the layer or the channel changes, both are made of every frame.)
pub(super) fn most(budget: usize, bytes: usize) -> usize {
    (budget / 8 / bytes.max(1)).clamp(2, AHEAD * 2)
}

struct Grey {
    of: Arc<Shot>,
    channel: usize,
    /// Once it is made.
    shot: Option<Arc<Shot>>,
    _making: Task<()>,
}

#[derive(Default)]
pub struct Greys {
    /// The channel of the layer that is read, and of the one that was on show when that was chosen: the same key stands for another place
    /// in another layer.
    wanted: Option<usize>,
    before: Option<usize>,
    /// The one that is shown until the first picture of the chosen one is.
    until: Option<Option<usize>>,
    list: Vec<Grey>,
}

impl Greys {
    fn made(&self, shot: &Arc<Shot>, channel: Option<usize>) -> Option<Arc<Shot>> {
        let Some(channel) = channel else { return Some(shot.clone()) };
        self.list.iter().find(|g| g.channel == channel && Arc::ptr_eq(&g.of, shot))?.shot.clone()
    }

    /// The picture came to the screen.
    pub fn shown(&mut self, shot: &Shot) {
        if self.until.is_some() && shot.channel == self.wanted {
            self.until = None;
        }
    }
}

impl Player {
    fn channel_of(&self, shot: &Shot) -> Option<usize> {
        if shot.pass == self.reader.pass() { self.greys.wanted } else { self.greys.before }
    }

    /// What there is of a slot, the way it is to be shown.
    pub(super) fn found(&self, slot: usize) -> Found {
        match self.reader.at(slot) {
            Found::Ready(shot) => {
                let made = self.greys.made(&shot, self.channel_of(&shot));
                made.or_else(|| self.greys.made(&shot, self.greys.until?)).map_or(Found::Waiting, Found::Ready)
            }
            other => other,
        }
    }

    /// The channel to show of the layer that is read; `None`: its colours. `layer_changes`: it goes with a layer that is about to be read.
    pub(super) fn show_channel(&mut self, channel: Option<usize>, layer_changes: bool) {
        let greys = &mut self.greys;
        if layer_changes {
            // (when two are chosen one after the other, the one on the screen is still the first)
            if self.shown.as_ref().is_none_or(|(_, shot)| shot.pass == self.reader.pass()) {
                greys.before = greys.wanted;
            }
            greys.until = None;
        } else if channel != greys.wanted {
            greys.until = Some(greys.wanted);
        }
        greys.wanted = channel;
    }

    /// Begins the pictures that will be due next, and lets go of the ones that will not.
    pub(super) fn make_greys(&mut self, cx: &mut Context<Self>) {
        if self.greys.wanted.is_none() && self.greys.before.is_none() && self.greys.until.is_none() {
            self.greys.list.clear();
            return;
        }
        let n = self.line.len();
        let ahead = if self.playing() { AHEAD } else { 1 };
        let mut wanted: Vec<(Arc<Shot>, usize)> = vec![];
        for slot in (0..ahead).filter_map(|d| self.route().after(self.slot, d as u64, n)).map(|p| p.slot) {
            for shot in self.reader.shots(slot) {
                for channel in [self.channel_of(&shot), self.greys.until.flatten()].into_iter().flatten() {
                    if !wanted.iter().any(|(s, c)| *c == channel && Arc::ptr_eq(s, &shot)) {
                        wanted.push((shot.clone(), channel));
                    }
                }
            }
        }
        // (the ones due first stand first)
        wanted.truncate(wanted.first().map_or(0, |(shot, _)| most(self.reader.memory().1, shot.bytes)));
        self.greys.list.retain(|g| wanted.iter().any(|(s, c)| *c == g.channel && Arc::ptr_eq(s, &g.of)));
        for (of, channel) in wanted {
            if self.greys.list.iter().any(|g| g.channel == channel && Arc::ptr_eq(&g.of, &of)) {
                continue;
            }
            let from = of.clone();
            let work = cx.background_spawn(async move { from.one_channel(channel) });
            let key = of.clone();
            let making = cx.spawn(async move |this, cx| {
                let made = work.await;
                let _ = this.update(cx, |p, cx| {
                    if let Some(g) = p.greys.list.iter_mut().find(|g| g.channel == channel && Arc::ptr_eq(&g.of, &key)) {
                        g.shot = made.map(Arc::new);
                        p.frames_came(cx);
                    }
                });
            });
            self.greys.list.push(Grey { of, channel, shot: None, _making: making });
        }
    }
}
