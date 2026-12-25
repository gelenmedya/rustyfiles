//! A provider gets one attempt per selection. Keeping a failed attempt in
//! the slot lets the built-in preview take over without a render/retry loop.
use super::*;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

#[derive(Default)]
pub(super) struct Slot {
    current: Option<Attempt>,
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    tab: EntityId,
    epoch: u64,
}

struct Attempt {
    #[cfg(windows)]
    source: Source,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
    image: Option<Arc<RenderImage>>,
}

impl Drop for Attempt {
    fn drop(&mut self) { self.cancel.store(true, Ordering::Release); }
}

impl Slot {
    pub(super) fn clear(&mut self, cx: &mut App) {
        if let Some(mut old) = self.current.take() && let Some(image) = old.image.take() {
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    pub(super) fn active(&self) -> bool {
        self.current.as_ref().is_some_and(|a| a.task.is_some() || a.image.is_some())
    }

    pub(super) fn image(&self) -> Option<Arc<RenderImage>> { self.current.as_ref()?.image.clone() }
}

#[cfg(windows)]
impl Preview {
    pub fn has_addon_request(&self) -> bool { self.addon.current.is_some() }

    pub fn request_addon(&mut self, tab: Option<EntityId>, cx: &mut Context<Self>) {
        use crate::addons::preview_provider as provider;
        use std::sync::atomic::AtomicU64;
        static NEXT: AtomicU64 = AtomicU64::new(1);

        let choice = cx.global::<crate::settings::Settings>().preview_provider.as_ref();
        let source = tab.filter(|_| !self.large && !self.in_archive && self.pair.is_none() && self.diff.is_none())
            .filter(|_| self.target.as_ref().is_some_and(|(_, e)| !e.is_dir() && !e.is_symlink() && !e.is_cloud_placeholder()
                && choice.is_some_and(|v| v.extensions.iter().any(|ext| ext.eq_ignore_ascii_case(&e.ext)))))
            .map(|tab| Source { tab, epoch: provider::epoch() });
        if self.addon.current.as_ref().map(|a| a.source) == source { return; }
        let choice = choice.cloned();
        self.addon.clear(cx);
        cx.notify();
        let (Some(source), Some(choice), Some((path, _))) = (source, choice, &self.target) else { return };
        let path = path.clone();
        self._autoplay_task = None;
        self.hide_host();
        let pane = cx.entity_id().as_u64();
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let interest = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
            let flag = interest.clone();
            let image = cx.background_spawn(async move {
                let rgba = provider::load(&choice, &path, pane, seq, source.epoch, &flag)?;
                let frame = ImageFrame::from_rgba(rgba, std::time::Duration::ZERO).ok()?;
                Some(Arc::new(RenderImage::from_frames([frame])))
            }).await;
            let _ = this.update(cx, |pv, cx| {
                let Some(a) = &mut pv.addon.current else { return };
                // A -> B -> A has the same path twice but never the same interest.
                if !Arc::ptr_eq(&a.cancel, &interest) { return; }
                a.task = None;
                if source.epoch == provider::epoch() {
                    a.image = image;
                }
                cx.notify();
            });
        });
        self.addon.current = Some(Attempt { source, cancel, task: Some(task), image: None });
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::{Arc, AtomicBool, Attempt, EntityId, Ordering, Slot, Source};

    #[test]
    fn dropping_a_selection_cancels_its_worker_even_if_the_same_file_is_selected_again() {
        let source = Source { tab: EntityId::from(1), epoch: 0 };
        let attempt = || Attempt { source, cancel: Arc::new(AtomicBool::new(false)), task: None, image: None };
        let mut slot = Slot { current: Some(attempt()) };
        let old = slot.current.as_ref().unwrap().cancel.clone();
        slot.current = None;
        assert!(old.load(Ordering::Acquire));
        slot.current = Some(attempt());
        let new = &slot.current.as_ref().unwrap().cancel;
        assert!(!Arc::ptr_eq(&old, new));
        assert!(!new.load(Ordering::Acquire));
    }
}
