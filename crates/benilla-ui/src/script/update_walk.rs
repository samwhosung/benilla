//! The update walk (`0x765650`), each linked frame's per-frame update in the reference's order: the
//! nine strata from the bottom up (`0x7656c8`–`0x765793`), each stratum's levels from 0 up
//! (the bound re-read after each level, `0x765774`), and each level's list of linked frames from its
//! tail (`0x7656e5`–`0x765707`). Every link is a head insert (`0x7648c9`), so a level walks oldest
//! link first: the order of [`Frame::insertion_seq`](crate::widget::Frame::insertion_seq).
//!
//! The walk is live. It saves the next frame before each call (`0x765707`), and a hide that
//! unlinks that frame moves the cursor past it (`0x76498f`), so a frame hidden before its turn is
//! not updated. A frame linked while its own level is being walked is staged until that level
//! ends (`0x76489b`, spliced at `0x76573e`) and so waits a tick, as does one linked into a level
//! already walked; one linked into a level still ahead is updated there, after that level's
//! older links.
//!
//! A frame's turn is its kind's update (`vtable+0x38`, `0x765710`): the `OnUpdate`, then, for a
//! kind with a [`KindUpdate`], that kind's engine work, so whatever it fires runs in the frame's
//! place, ahead of every frame walked after it.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::fast_map::{FastHashMap, FastHashSet};
use crate::widget::{FrameHandle, KindUpdate};

use super::{editbox, event, messageframe, scrollframe, statusbar, tooltip, UiScript};

/// A place in the walk: stratum, level, then within the level the frames linked before the walk
/// began (0, by link stamp) ahead of those linked during it (1, by the order they linked).
type Place = (u8, u16, u8, u64);

/// Min-heap entry ordered solely by [`Place`], for frames linked or gaining `OnUpdate` mid-walk.
#[derive(Clone, Copy)]
struct HeapEntry(Place, FrameHandle);

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.cmp(&self.0)
    }
}

/// Reusable scratch buffers for [`UiScript::update_walk`] so steady-state frames allocate none.
#[derive(Default)]
struct UpdateWalkScratch {
    initial: Vec<(Place, FrameHandle)>,
    dynamic: BinaryHeap<HeapEntry>,
    plates: Vec<FrameHandle>,
    seen: FastHashSet<FrameHandle>,
    relinked: FastHashMap<FrameHandle, u64>,
    joined: Vec<FrameHandle>,
}

thread_local! {
    static UPDATE_WALK_SCRATCH: std::cell::RefCell<UpdateWalkScratch> =
        std::cell::RefCell::new(UpdateWalkScratch::default());
}

impl UiScript {
    /// Run the walk: each frame's `OnUpdate(self, elapsed)` (`0x76b2c0`, reading the handler when
    /// its turn comes), then its kind's own update ([`Self::kind_update`]).
    pub(super) fn update_walk(&mut self, elapsed: f32) {
        UPDATE_WALK_SCRATCH.with(|cell| {
            let mut fallback = None;
            let mut guard = cell.try_borrow_mut().ok();
            let sc = match guard.as_deref_mut() {
                Some(sc) => sc,
                None => fallback.get_or_insert_with(UpdateWalkScratch::default),
            };
            sc.initial.clear();
            sc.dynamic.clear();
            sc.plates.clear();
            sc.seen.clear();
            sc.relinked.clear();

            let (renumbers, mut joins) = {
                let mut model = self.model_mut();
                // `SetScript` keeps the OnUpdate list; a destroyed frame's handle compacts out here.
                if model
                    .on_update_frames
                    .iter()
                    .any(|&h| model.arena.frame(h).is_none())
                {
                    let arena = &model.arena;
                    let live: Vec<FrameHandle> = model
                        .on_update_frames
                        .iter()
                        .copied()
                        .filter(|&h| arena.frame(h).is_some())
                        .collect();
                    model.on_update_frames = live;
                }
                // Only frames with an `OnUpdate` or a kind's own update do anything when walked.
                // The plates' own update (`0x7cb950`) runs whether or not an addon set an `OnUpdate`.
                sc.plates.extend(model.nameplates.frames());
                for &h in model
                    .on_update_frames
                    .iter()
                    .chain(model.arena.walked_kinds())
                    .chain(&sc.plates)
                {
                    if let Some(f) = model.arena.frame(h).filter(|f| f.effective_visible) {
                        if sc.seen.insert(h) {
                            let place = (f.strata as u8, f.level, 0, u64::from(f.insertion_seq));
                            sc.initial.push((place, h));
                        }
                    }
                }
                model.arena.open_link_log();
                (model.arena.renumbers(), model.on_update_joins)
            };
            sc.initial.sort_unstable_by_key(|&(place, _)| place);

            let mut cursor = 0usize;
            let mut links = 0u64;
            while let Some((place, h)) = match (sc.initial.get(cursor), sc.dynamic.peek()) {
                (Some(&(ip, ih)), Some(&HeapEntry(dp, dh))) => {
                    if ip <= dp {
                        cursor += 1;
                        Some((ip, ih))
                    } else {
                        sc.dynamic.pop();
                        Some((dp, dh))
                    }
                }
                (Some(&(ip, ih)), None) => {
                    cursor += 1;
                    Some((ip, ih))
                }
                (None, Some(_)) => sc.dynamic.pop().map(|HeapEntry(p, h)| (p, h)),
                (None, None) => None,
            } {
                let (on_update, kind_update, fire_scroll_only) = {
                    let mut model = self.model_mut();
                    let Some(f) = model.arena.frame(h) else {
                        continue;
                    };
                    // Still at this place: linked, and not relinked since the place was taken.
                    let here = f.effective_visible
                        && match place.2 {
                            0 => sc.relinked.is_empty() || !sc.relinked.contains_key(&h),
                            _ => sc.relinked.get(&h) == Some(&place.3),
                        };
                    // Fixed before the `OnUpdate` runs: one virtual call does both, so a frame that
                    // hides itself in its `OnUpdate` still takes its kind's update.
                    let kind_update = f.kind.kind_update().filter(|_| here);
                    let on_update = here && f.has_on_update;
                    // The plate's override runs first and tail-calls the script (`0x7cb950`).
                    if here && !sc.plates.is_empty() && f.strata == crate::order::Strata::World {
                        super::nameplate::update(&mut model, h, elapsed);
                    }
                    // Fast paths: when a frame has no `OnUpdate`, run pure-state updates or skip
                    // no-op kind updates inline under this borrow, avoiding two extra `model_mut()`
                    // locks and a link-log drain.
                    let mut fire_scroll_only = false;
                    if !on_update {
                        match kind_update {
                            Some(KindUpdate::StatusBar) => {
                                statusbar::update(&mut model, h);
                                continue;
                            }
                            Some(KindUpdate::Tooltip) => {
                                if matches!(
                                    model.arena.frame(h).map(|f| &f.kind_state),
                                    Some(crate::widget::KindState::Tooltip(t))
                                        if t.fade_left.is_none()
                                ) {
                                    continue;
                                }
                            }
                            Some(KindUpdate::EditBox) => {
                                if model.focused_editbox != Some(h)
                                    && matches!(
                                        model.arena.frame(h).map(|f| &f.kind_state),
                                        Some(crate::widget::KindState::EditBox(eb))
                                            if eb.dirty == 0 && !eb.relayout_owed
                                    )
                                {
                                    continue;
                                }
                            }
                            Some(KindUpdate::ScrollFrame) => {
                                let rect = model.frame_rects.get(&h).copied();
                                if let Some(crate::widget::KindState::Scroll(s)) =
                                    model.arena.frame_mut(h).map(|f| &mut f.kind_state)
                                {
                                    if let Some(r) = rect {
                                        let size = [r.width(), r.height()];
                                        let eps = crate::layout::SIZE_EPS;
                                        if (f64::from(size[0]) - f64::from(s.seen_size[0])).abs()
                                            >= eps
                                            || (f64::from(size[1]) - f64::from(s.seen_size[1]))
                                                .abs()
                                                >= eps
                                        {
                                            s.range_dirty = true;
                                        }
                                        s.seen_size = size;
                                    }
                                    if !s.range_dirty {
                                        continue;
                                    }
                                }
                            }
                            Some(KindUpdate::Model) => {
                                let dt_ms = crate::widget::pane_clock_step_ms(elapsed);
                                if let Some(crate::widget::KindState::Model(m)) =
                                    model.arena.frame_mut(h).map(|f| &mut f.kind_state)
                                {
                                    // Unarmed or already-finished cooldown/model panes only advance
                                    // `clock_ms`: skip `advance_pane` (which allocates 3 Strings
                                    // in `model_key()` and re-locks `model_mut()`).
                                    if dt_ms == 0 || m.armed.as_ref().is_none_or(|a| a.finished) {
                                        m.clock_ms += dt_ms;
                                        continue;
                                    }
                                }
                            }
                            Some(KindUpdate::MessageFrame | KindUpdate::ScrollingMessageFrame) => {
                                messageframe::update(&mut model, h, elapsed);
                                let pending_scroll = matches!(
                                    model.arena.frame(h).map(|f| &f.kind_state),
                                    Some(crate::widget::KindState::ScrollingMessage(smf))
                                        if smf.scroll_changes != 0
                                );
                                if !pending_scroll {
                                    continue;
                                }
                                fire_scroll_only = true;
                            }
                            _ => {}
                        }
                    }
                    (
                        on_update.then(|| model.frame_id(h)),
                        (!fire_scroll_only).then_some(kind_update).flatten(),
                        fire_scroll_only,
                    )
                };
                if on_update.is_none() && kind_update.is_none() && !fire_scroll_only {
                    continue;
                }
                if let Some(id) = on_update {
                    if let Err(e) = event::fire_update_handler(&self.lua, id, elapsed) {
                        self.push_error(e);
                    }
                }
                if fire_scroll_only {
                    messageframe::fire_scroll_changes(&self.lua, h);
                } else if let Some(k) = kind_update {
                    self.kind_update(k, h, elapsed);
                }
                let mut model = self.model_mut();
                for linked in model.arena.take_linked() {
                    links += 1;
                    sc.relinked.insert(linked, links);
                    let Some(f) = model.arena.frame(linked) else {
                        continue;
                    };
                    if (f.strata as u8, f.level) > (place.0, place.1) {
                        sc.dynamic
                            .push(HeapEntry((f.strata as u8, f.level, 1, links), linked));
                    }
                }
                // A frame that gained an `OnUpdate` keeps its place if the walk has not passed it. Its
                // stamp compares with the walk's only while no renumber came between; else it waits.
                if model.on_update_joins != joins {
                    joins = model.on_update_joins;
                    if model.arena.renumbers() == renumbers {
                        sc.joined.clear();
                        sc.joined.extend(
                            model
                                .on_update_frames
                                .iter()
                                .copied()
                                .filter(|h| !sc.seen.contains(h) && !sc.relinked.contains_key(h)),
                        );
                        for j in sc.joined.drain(..) {
                            sc.seen.insert(j);
                            let Some(f) = model.arena.frame(j).filter(|f| f.effective_visible)
                            else {
                                continue;
                            };
                            let at = (f.strata as u8, f.level, 0, u64::from(f.insertion_seq));
                            if at > place {
                                sc.dynamic.push(HeapEntry(at, j));
                            }
                        }
                    }
                }
            }
            self.model_mut().arena.close_link_log();
        });
    }

    /// A kind's engine work after its `OnUpdate`, in its place in the walk.
    fn kind_update(&mut self, kind: KindUpdate, h: FrameHandle, elapsed: f32) {
        match kind {
            // The flush (`0x77a7a1`), so the events an edit raised fire in the box's place, then
            // the caret blink.
            KindUpdate::EditBox => editbox::update(&self.lua, h, elapsed),
            // The fade (`0x530b9c`), whose end hides the tooltip in its place.
            KindUpdate::Tooltip => tooltip::update(&self.lua, h, elapsed),
            // The scene clock (`0x76d843`), whose completions fire `OnAnimFinished` here.
            KindUpdate::Model => self.advance_pane(h, elapsed),
            // The line fades (`0x7862b0`, `0x788476`), counted only while the frame is shown.
            KindUpdate::MessageFrame | KindUpdate::ScrollingMessageFrame => {
                messageframe::update(&mut self.model_mut(), h, elapsed);
                messageframe::fire_scroll_changes(&self.lua, h);
            }
            // A marked range's recompute (`0x787152`), whose change fires `OnScrollRangeChanged`.
            KindUpdate::ScrollFrame => scrollframe::update(&self.lua, h),
            // The fill (`0x783449`), the bar texture's coordinates written in the frame's place.
            KindUpdate::StatusBar => statusbar::update(&mut self.model_mut(), h),
        }
    }
}
