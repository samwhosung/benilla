//! [`WidgetArena`]'s mutators: propagation down the subtree, reparenting and the frame flags.

use crate::order::Strata;

use super::{ChildWalk, FrameHandle, KindState, RegionHandle, WidgetArena, SCALE_EPS};

impl WidgetArena {
    // ── Visibility ───────────────────────────────────────────────────────────────────────────────

    /// The show transition's own step (`0x76ae10` up to its child walk): nothing unless the frame
    /// is shown (`0x76ae1d`), its parent is visible or absent (`0x76ae35`) and it is not visible
    /// yet (`0x76ae43`); otherwise it marks itself visible (`0x76ae7b`), before any child or
    /// handler runs, and relinks at its bucket's tail (`0x764780`). Whether it transitioned.
    pub fn show_step(&mut self, h: FrameHandle) -> bool {
        if !self.show_gate(h) {
            return false;
        }
        self.show_mark(h);
        true
    }

    /// [`Self::show_step`]'s gate (`0x76ae1d`, `0x76ae35`, `0x76ae43`): shown, on a visible or
    /// absent parent, and not visible yet.
    pub fn show_gate(&self, h: FrameHandle) -> bool {
        matches!(self.frame(h), Some(f) if f.shown && !f.effective_visible)
            && self.parent_visible(h)
    }

    /// [`Self::show_step`]'s mark (`0x76ae7b`, `0x764780`), which follows the gate whatever ran
    /// between them. A character pane coming visible asks for a fresh copy of its subject first:
    /// its show hook builds one while the frame is not yet visible (`0x505d03`, `0x505d3c`,
    /// `0x505d56`), then chains to the base step (`0x505d44`).
    pub fn show_mark(&mut self, h: FrameHandle) {
        let Some(f) = self.frame_mut(h) else {
            return;
        };
        if let KindState::Model(m) = &mut f.kind_state {
            if let Some(c) = &mut m.character {
                c.request_build();
            }
        }
        f.effective_visible = true;
        self.resequence_to_tail(h);
        // The show registers each region in list order (`0x76ae8a`-`0x76aeac` → `0x77fcb0`), which
        // takes only the shown ones. Every attached region is re-stamped here, hidden ones too: a
        // hidden one is re-stamped again when it shows, so the drawn ones keep the same order.
        let regions = self.frame(h).map(|f| f.regions.clone()).unwrap_or_default();
        for rh in regions {
            if self.region(rh).is_some_and(|r| !r.detached) {
                self.restamp_region(rh);
            }
        }
    }

    /// The hide transition's own step (`0x76ad50` up to its child walk): nothing unless the frame
    /// is visible (`0x76ad5b`); otherwise it marks itself invisible (`0x76ad93`). The shown bit is
    /// not consulted. Whether it transitioned. A character pane releases what `+0x318` holds
    /// ([`super::ModelState::release_on_hide`]) and keeps the subject it was built from.
    pub fn hide_step(&mut self, h: FrameHandle) -> bool {
        match self.frame_mut(h) {
            Some(f) if f.effective_visible => {
                f.effective_visible = false;
                if let KindState::Model(m) = &mut f.kind_state {
                    m.release_on_hide();
                }
                self.order_changed();
                true
            }
            _ => false,
        }
    }

    /// The next child of `parent` in a live walk of its child list (`0x76aec7`, `0x76ade0`). The
    /// reference reads the next link from the current node after the call returns, so a child a
    /// handler adds or removes later in the list is seen. A walked child that was itself moved
    /// out leaves the walk at the child now in its place; the reference reads a stale link there.
    pub fn next_child(&self, parent: FrameHandle, walk: &mut ChildWalk) -> Option<FrameHandle> {
        let children = &self.frame(parent)?.children;
        let at = match walk.last {
            None => 0,
            Some(last) if children.get(walk.at) == Some(&last) => walk.at + 1,
            Some(last) => children
                .iter()
                .position(|&c| c == last)
                .map_or(walk.at, |i| i + 1),
        };
        let next = *children.get(at)?;
        walk.at = at;
        walk.last = Some(next);
        Some(next)
    }

    /// The Lua `Show`/`Hide` (`0x7757f1`/`0x7757fb`, `0x7758b1`/`0x7758bb`) with no handler to
    /// fire: write the shown bit, then run the transition, which gates itself. Returns the frames
    /// that changed in the order their notifies run, children before their parent. A caller with
    /// handlers walks with [`Self::show_step`], [`Self::hide_step`] and [`Self::next_child`].
    pub fn set_shown(&mut self, h: FrameHandle, shown: bool) -> Vec<FrameHandle> {
        let mut changed = Vec::new();
        if let Some(f) = self.frame_mut(h) {
            f.shown = shown;
            self.cascade_silent(h, shown, &mut changed);
        }
        changed
    }

    fn cascade_silent(&mut self, h: FrameHandle, show: bool, changed: &mut Vec<FrameHandle>) {
        let stepped = if show {
            self.show_step(h)
        } else {
            self.hide_step(h)
        };
        if !stepped {
            return;
        }
        let mut walk = ChildWalk::default();
        while let Some(c) = self.next_child(h, &mut walk) {
            self.cascade_silent(c, show, changed);
        }
        changed.push(h);
    }

    // ── Strata ───────────────────────────────────────────────────────────────────────────────────

    /// Force `h` and its whole subtree to `strata` (`0x76a470`), moving each visible frame to the
    /// tail of its new bucket.
    pub fn set_frame_strata(&mut self, h: FrameHandle, strata: Strata) {
        let (visible, children) = match self.frame_mut(h) {
            Some(f) => {
                if f.strata == strata {
                    return;
                }
                f.strata = strata;
                (f.effective_visible, f.children.clone())
            }
            None => return,
        };
        self.order_changed();
        if visible {
            self.resequence_to_tail(h);
        }
        for c in children {
            self.set_frame_strata(c, strata);
        }
    }

    // ── Level ────────────────────────────────────────────────────────────────────────────────────

    /// Set `h`'s level (`0x76a4f0`); with `propagate`, same-strata children shift by the same
    /// delta. A same-value call returns before relinking (`0x76a509`).
    pub fn set_frame_level(&mut self, h: FrameHandle, level: u16, propagate: bool) {
        let (delta, strata, children) = match self.frame_mut(h) {
            Some(f) => {
                if f.level == level {
                    return;
                }
                let delta = i32::from(level) - i32::from(f.level);
                f.level = level;
                (delta, f.strata, f.children.clone())
            }
            None => return,
        };
        self.order_changed();
        // Only a visible frame relinks (`0x76a541`); a hidden one is in no bucket.
        if self.frame(h).is_some_and(|f| f.effective_visible) {
            self.resequence_to_tail(h);
        }
        if !propagate {
            return;
        }
        for c in children {
            let child_new = match self.frame(c) {
                Some(cf) if cf.strata == strata => {
                    (i32::from(cf.level) + delta).clamp(0, i32::from(u16::MAX)) as u16
                }
                _ => continue, // cross-strata or stale: untouched
            };
            self.set_frame_level(c, child_new, true);
        }
    }

    /// Level compaction (`0x764eb0`), run by `CSimpleTop::Raise` (`0x7650f0`) before it sets the
    /// raised frame's level to the stratum's level bound (`0x7651d0`/`0x7651d3`):
    /// renumber the occupied levels below the bound in order, hidden frames included (the scan
    /// tests only strata and level, `0x764f18`/`0x764f20`), and set the bound to the count. Only
    /// the levels below the bound are examined (`0x764f4c`) and moved (`0x764fcf`), so a frame
    /// given a level above it while hidden is neither counted nor moved. Each frame of a shifted
    /// level moves through [`Self::set_frame_level`] without propagating (`0x764faf`/`0x764fb6`),
    /// the levels from the bottom and each in creation order (`0x764f80`-`0x764fc9`), so a moved
    /// visible frame relinks and a shifted level's visible frames end in creation order. A frame
    /// whose level holds is not moved.
    ///
    /// Deviation: levels pack contiguously, because the reference's resuming cursor
    /// (`0x764fd3`/`0x764fd8`) leaves a hole past a wide gap ({0, 4, 6} at bound 7 gives {0, 1, 3}
    /// at bound 4). No draw or hit order sees the hole, but the raised frame takes the bound, so
    /// `GetFrameLevel` shows one level more there than here.
    pub fn compact_levels(&mut self, strata: Strata) -> u16 {
        let bound = self.level_bound[strata.index() as usize];
        let below = |f: &super::Frame| f.strata == strata && u32::from(f.level) < bound;
        let mut occupied: Vec<u16> = self
            .iter_frames()
            .filter(|(_, f)| below(f))
            .map(|(_, f)| f.level)
            .collect();
        occupied.sort_unstable();
        occupied.dedup();
        let mut moves: Vec<(u16, u64, FrameHandle, u16)> = self
            .iter_frames()
            .filter(|(_, f)| below(f))
            .filter_map(|(h, f)| {
                let idx = occupied.binary_search(&f.level).ok()? as u16;
                (idx != f.level).then_some((f.level, f.created, h, idx))
            })
            .collect();
        moves.sort_unstable_by_key(|&(from, created, ..)| (from, created));
        for (_, _, h, level) in moves {
            self.set_frame_level(h, level, false);
        }
        let count = occupied.len() as u16;
        self.level_bound[strata.index() as usize] = u32::from(count);
        count
    }

    // ── Toplevel ─────────────────────────────────────────────────────────────────────────────────

    /// `SetToplevel` (`0x775440`) via the bit-setter `0x76a3c0`: a flag write that raises nothing.
    pub fn set_toplevel(&mut self, h: FrameHandle, toplevel: bool) {
        if let Some(f) = self.frame_mut(h) {
            f.toplevel = toplevel;
        }
    }

    pub fn is_toplevel(&self, h: FrameHandle) -> bool {
        self.frame(h).is_some_and(|f| f.toplevel)
    }

    // ── Scale ────────────────────────────────────────────────────────────────────────────────────

    /// `0x76ac10` past its own gate: store `h`'s own scale (`+0xb8`) and recompute its layout
    /// scale ([`Self::apply_scale`]). Whether any frame's layout scale was stored.
    pub fn set_scale(&mut self, h: FrameHandle, scale: f32, force: bool) -> bool {
        let Some(f) = self.frame_mut(h) else {
            return false;
        };
        f.scale = scale;
        self.apply_scale(h, force)
    }

    /// `0x76ac50`: store the parent scale (`+0xbc`) the child walk passes, unless it moved less
    /// than [`SCALE_EPS`] and is not forced, and recompute the layout scale.
    fn set_parent_scale(&mut self, h: FrameHandle, parent_scale: f32, force: bool) -> bool {
        let Some(f) = self.frame_mut(h) else {
            return false;
        };
        if !force && (f64::from(parent_scale) - f64::from(f.parent_scale)).abs() < SCALE_EPS {
            return false;
        }
        f.parent_scale = parent_scale;
        self.apply_scale(h, force)
    }

    /// `0x76ac90`: the layout scale `parent · own`, stopped by a move below [`SCALE_EPS`] unless
    /// forced, then passed to each child as its parent scale (`0x76ad31`). An effective scale of 0
    /// is refused before the store (`0x768360`, error 0x57 at `0x768366`), so the frame keeps its
    /// layout scale and rect, but the walk goes on and the children are refused alike.
    fn apply_scale(&mut self, h: FrameHandle, force: bool) -> bool {
        let (eff, old, children) = {
            let f = self.frame(h).expect("live node in propagation");
            let eff = if f.ignore_parent_scale {
                f.scale
            } else {
                f.parent_scale * f.scale
            };
            (eff, f.effective_scale, f.children.clone())
        };
        if !force && (f64::from(eff) - f64::from(old)).abs() < SCALE_EPS {
            return false;
        }
        let stored = eff != 0.0;
        if stored {
            self.frame_mut(h).unwrap().effective_scale = eff;
        }
        let mut moved = stored;
        for c in children {
            moved |= self.set_parent_scale(c, eff, force);
        }
        moved
    }

    // ── Alpha ────────────────────────────────────────────────────────────────────────────────────

    /// The alpha walk (`0x76a690`, vtable slot 0x28): write the byte to `h` and every descendant
    /// frame (`+0xc8`), with no draw-time product, so a child's own later `SetAlpha` holds until an
    /// ancestor's next. A frame whose byte is already `alpha` ends the walk there, its subtree
    /// untouched (`0x76a69a`), at every level.
    pub fn set_alpha(&mut self, h: FrameHandle, alpha: u8) {
        let Some(f) = self.frame_mut(h) else { return };
        if f.alpha == alpha {
            return;
        }
        f.alpha = alpha;
        let children = self.frame(h).expect("just wrote it").children.clone();
        for c in children {
            self.set_alpha(c, alpha);
        }
    }

    // ── Reparenting ──────────────────────────────────────────────────────────────────────────────

    /// Phase 1 of `SetParent` (`0x76ab10`): the guards. `None` when the parent is unchanged
    /// (`0x76ab20` skips everything), the frame is dead, or the move would cycle (the Lua binding
    /// raises first, `0x7a177f`); otherwise whether the frame is visible (`0x76ab2b`), in which
    /// case the caller runs its hide transition under the old parent (`0x76ab41`) before
    /// [`Self::reparent_finish`], and its show transition after it (`0x76abfd`).
    ///
    /// Deviation: the frame is still in the old parent's child list during `OnHide`, unlike the
    /// reference (`0x76ab34` unlinks first), because a handler that itself reparents must not find
    /// the lists half-spliced.
    pub fn reparent_begin(
        &mut self,
        h: FrameHandle,
        new_parent: Option<FrameHandle>,
    ) -> Option<bool> {
        self.frame(h)?;
        let new_parent = new_parent.filter(|&p| self.frame(p).is_some());
        if let Some(np) = new_parent {
            if np == h || self.is_ancestor(h, np) {
                return None;
            }
        }
        let f = self.frame(h).unwrap();
        if f.parent == new_parent {
            return None;
        }
        Some(f.effective_visible)
    }

    /// Phase 2 of `SetParent` (`0x76ab10`): relink, strata := the parent's (`0x76ab5a`, MEDIUM for
    /// none), level := the parent's + 1 without propagating (`0x76ab65`, 0 for none), scale
    /// re-inherited; alpha is untouched. `h`'s own children keep their levels, so one can end up
    /// below `h`. The show half is the caller's, and runs only when phase 1 found the frame
    /// visible (`0x76abe3`), so a hidden frame moved under a visible parent keeps a stale
    /// effective visibility until something shows it.
    pub fn reparent_finish(&mut self, h: FrameHandle, new_parent: Option<FrameHandle>) {
        if self.frame(h).is_none() {
            return; // died inside an OnHide: nothing to move
        }
        let new_parent = new_parent.filter(|&p| self.frame(p).is_some());
        // Relink from the current parent: an `OnHide` may have reparented it, and the reference's
        // unconditional `+0x9c` store (`0x76ab49`) lets the outer call win.
        let old_parent = self.frame(h).unwrap().parent;
        if let Some(op) = old_parent {
            if let Some(of) = self.frame_mut(op) {
                of.children.retain(|&c| c != h);
            }
        }
        self.frame_mut(h).unwrap().parent = new_parent;
        if let Some(np) = new_parent {
            self.frame_mut(np).unwrap().children.push(h);
        }
        self.order_changed();

        let (pstrata, plevel) = match new_parent {
            Some(np) => {
                let pf = self.frame(np).expect("live new parent");
                (pf.strata, pf.level.saturating_add(1))
            }
            // `SetParent(nil)` resets to MEDIUM and level 0 (`0x76aba3`/`0x76abac`).
            None => (Strata::default(), 0),
        };
        self.set_frame_strata(h, pstrata);
        self.set_frame_level(h, plevel, false);
        // The parent's layout scale, or 1.0 for none, unforced (`0x76ab7c`, `0x76abb9`).
        let ps = self.parent_effective_scale(h);
        self.set_parent_scale(h, ps, false);
        // The subtree takes the new parent's scroll membership, none for no parent; the scroll
        // child mark stays (`0x76ab8c`–`0x76abcb`: `0x76a400(parent & 0x2000, -1)`).
        let member = new_parent.is_some_and(|np| self.frame(np).is_some_and(|f| f.scroll_member));
        self.set_scroll_flags(h, member, None);
    }

    /// `SetScrollChild` (`0x786ce0`) on the ScrollFrame `sf`: the old child's subtree leaves the
    /// scroll draw and the new one's joins it, old first, so the same child again stays in
    /// (`0x786cf4`, `0x786d0a`). Returns the old child; `None` changes nothing on a frame that is
    /// not a ScrollFrame.
    pub fn set_scroll_child(
        &mut self,
        sf: FrameHandle,
        child: Option<FrameHandle>,
    ) -> Option<Option<FrameHandle>> {
        let KindState::Scroll(s) = &mut self.frame_mut(sf)?.kind_state else {
            return None;
        };
        let old = std::mem::replace(&mut s.child, child);
        self.order_changed();
        if let Some(old) = old {
            self.set_scroll_flags(old, false, Some(false));
        }
        if let Some(new) = child {
            self.set_scroll_flags(new, true, Some(true));
        }
        Some(old)
    }

    /// `0x76a400`: set or clear the scroll membership (`0x2000`) on `h` and its whole subtree, and
    /// when `root` is given, the scroll child mark (`0x4000`) on `h` alone. `SetScrollChild`
    /// clears both on the old child and sets both on the new one (`0x786cf4`, `0x786d0a`).
    pub fn set_scroll_flags(&mut self, h: FrameHandle, member: bool, root: Option<bool>) {
        let Some(f) = self.frame_mut(h) else {
            return;
        };
        f.scroll_member = member;
        if let Some(root) = root {
            f.scroll_root = root;
        }
        let mut stack = f.children.clone();
        while let Some(c) = stack.pop() {
            if let Some(cf) = self.frame_mut(c) {
                cf.scroll_member = member;
                stack.extend_from_slice(&cf.children);
            }
        }
        self.order_changed();
    }

    /// `SetParent` whole, for a caller with no handler to fire: the frames that lost visibility,
    /// then those that gained it, each half in notify order.
    pub fn set_parent(
        &mut self,
        h: FrameHandle,
        new_parent: Option<FrameHandle>,
    ) -> Vec<FrameHandle> {
        let Some(was_visible) = self.reparent_begin(h, new_parent) else {
            return Vec::new();
        };
        let mut changed = Vec::new();
        if was_visible {
            self.cascade_silent(h, false, &mut changed);
        }
        self.reparent_finish(h, new_parent);
        if was_visible {
            self.cascade_silent(h, true, &mut changed);
        }
        changed
    }

    /// `Region:SetParent` for a texture or font string; `None` detaches. The client re-links in
    /// full (`0x7733d0` → `0x77fd10`): out of the old parent's layer (`0x77fc60`) and list, into
    /// the new parent's list (`0x76a750`) and layer (`0x77fcb0`), its layer kept, so the region
    /// takes the tail `decl_seq`. Readers resolve through `owner`, so nothing propagates. A
    /// same-owner call is a no-op, as in the reference (`0x77fd33`).
    pub fn set_region_owner(&mut self, rh: RegionHandle, new_owner: Option<FrameHandle>) -> bool {
        let Some(region) = self.region(rh) else {
            return false;
        };
        let (old_owner, was_detached) = (region.owner, region.detached);
        // No cycle check: the client's (`0x7a177f`) looks for the receiver in the new parent's
        // frame chain, and a region is never a frame.
        let new_owner = new_owner.filter(|&f| self.frame(f).is_some());
        match new_owner {
            Some(f) if f == old_owner && !was_detached => return false,
            None if was_detached => return false,
            _ => {}
        }
        // Leaving its parent runs the parent's region-removed hook (`0x77fd55`); a detached
        // region already left.
        if !was_detached {
            if let Some(of) = self.frame_mut(old_owner) {
                of.kind_state.region_removed(rh);
            }
        }
        let Some(new_owner) = new_owner else {
            self.detach_region(rh);
            return true;
        };
        if let Some(of) = self.frame_mut(old_owner) {
            of.regions.retain(|&r| r != rh);
        }
        let decl_seq = self.take_decl(new_owner).expect("live new owner");
        if let Some(r) = self.region_mut(rh) {
            r.owner = new_owner;
            r.decl_seq = decl_seq;
            r.detached = false;
        }
        self.frame_mut(new_owner)
            .expect("live new owner")
            .regions
            .push(rh);
        true
    }

    // ── Frame flags ──────────────────────────────────────────────────────────────────────────────

    /// `EnableMouse` (`0x76af00(2)`, `0x76af50(2)`): a bit newly set on a visible frame enters
    /// the mouse list now (`0x764aa0`), behind the equal levels there (`0x764b2d`).
    pub fn set_mouse_enabled(&mut self, h: FrameHandle, enabled: bool) {
        let stamp = self.next_kb_stamp;
        let mut joined = false;
        if let Some(f) = self.frame_mut(h) {
            joined = enabled && !f.mouse_enabled && f.effective_visible;
            f.mouse_enabled = enabled;
            if joined {
                f.mouse_stamp = stamp;
            }
        }
        self.next_kb_stamp += u64::from(joined);
        if joined {
            self.order_changed();
        }
    }

    /// `EnableKeyboard` (`0x776ec0`): the char and key bits the key walks filter on, both.
    pub fn set_keyboard_enabled(&mut self, h: FrameHandle, enabled: bool) {
        self.set_char_enabled(h, enabled);
        self.set_key_enabled(h, enabled);
    }

    /// The input mask's char bit alone (`0x76af00(0)`, `0x76af50(0)`), which the XML walker sets
    /// for `OnChar` (`0x769f6b`). A bit newly set on a linked frame inserts it into the bucket
    /// now, so it walks after the frames already there.
    pub fn set_char_enabled(&mut self, h: FrameHandle, enabled: bool) {
        let stamp = self.next_kb_stamp;
        let mut joined = false;
        if let Some(f) = self.frame_mut(h) {
            joined = enabled && !f.char_enabled && f.effective_visible;
            f.char_enabled = enabled;
            if joined {
                f.char_stamp = stamp;
            }
        }
        self.next_kb_stamp += u64::from(joined);
    }

    /// The mask's key bit alone (`0x76af00(1)`), which the XML walker sets for `OnKeyDown` and
    /// `OnKeyUp` (`0x769fa4`).
    pub fn set_key_enabled(&mut self, h: FrameHandle, enabled: bool) {
        let stamp = self.next_kb_stamp;
        let mut joined = false;
        if let Some(f) = self.frame_mut(h) {
            joined = enabled && !f.key_enabled && f.effective_visible;
            f.key_enabled = enabled;
            if joined {
                f.key_stamp = stamp;
            }
        }
        self.next_kb_stamp += u64::from(joined);
    }

    /// `IsKeyboardEnabled` (`0x776f90`): either bit.
    pub fn is_keyboard_enabled(&self, h: FrameHandle) -> bool {
        self.frame(h)
            .is_some_and(|f| f.char_enabled || f.key_enabled)
    }

    /// `EnableMouseWheel`, the wheel's own bit, separate from the mouse's. A bit newly set on a
    /// visible frame enters the wheel list now (`0x76af00`), behind the equal levels there.
    pub fn set_mouse_wheel_enabled(&mut self, h: FrameHandle, enabled: bool) {
        let stamp = self.next_kb_stamp;
        let mut joined = false;
        if let Some(f) = self.frame_mut(h) {
            joined = enabled && !f.mouse_wheel_enabled && f.effective_visible;
            f.mouse_wheel_enabled = enabled;
            if joined {
                f.wheel_stamp = stamp;
            }
        }
        self.next_kb_stamp += u64::from(joined);
    }

    pub fn is_mouse_wheel_enabled(&self, h: FrameHandle) -> bool {
        self.frame(h).is_some_and(|f| f.mouse_wheel_enabled)
    }

    pub fn is_mouse_enabled(&self, h: FrameHandle) -> bool {
        self.frame(h).map(|f| f.mouse_enabled).unwrap_or(false)
    }

    /// `SetClampedToScreen` (`0x776c00`).
    pub fn set_clamped_to_screen(&mut self, h: FrameHandle, clamp: bool) {
        if let Some(f) = self.frame_mut(h) {
            f.clamped_to_screen = clamp;
        }
    }

    /// `IsClampedToScreen` (`0x776cb0`).
    pub fn is_clamped_to_screen(&self, h: FrameHandle) -> bool {
        self.frame(h).map(|f| f.clamped_to_screen).unwrap_or(false)
    }

    /// `SetHitRectInsets`, `[left, right, top, bottom]`.
    pub fn set_hit_rect_insets(&mut self, h: FrameHandle, insets: [crate::layout::Len; 4]) {
        if let Some(f) = self.frame_mut(h) {
            f.hit_rect_insets = insets;
        }
    }

    /// `GetHitRectInsets`, `[left, right, top, bottom]`.
    pub fn hit_rect_insets(&self, h: FrameHandle) -> [crate::layout::Len; 4] {
        self.frame(h)
            .map(|f| f.hit_rect_insets)
            .unwrap_or([crate::layout::Len::Script(0.0); 4])
    }

    // ── Small helpers ────────────────────────────────────────────────────────────────────────────

    /// Whether `maybe_ancestor` is on `node`'s parent chain (`0x767010`, read the other way round).
    pub fn is_ancestor(&self, maybe_ancestor: FrameHandle, node: FrameHandle) -> bool {
        let mut cur = self.frame(node).and_then(|f| f.parent);
        let mut guard = 0usize;
        while let Some(c) = cur {
            if c == maybe_ancestor {
                return true;
            }
            cur = self.frame(c).and_then(|f| f.parent);
            guard += 1;
            if guard > self.frames.slots.len() {
                break; // a well-formed tree never loops
            }
        }
        false
    }

    fn parent_visible(&self, h: FrameHandle) -> bool {
        match self.frame(h).and_then(|f| f.parent) {
            Some(p) => self.frame(p).is_none_or(|pf| pf.effective_visible),
            None => true,
        }
    }

    fn parent_effective_scale(&self, h: FrameHandle) -> f32 {
        match self.frame(h).and_then(|f| f.parent) {
            Some(p) => self.frame(p).map_or(1.0, |pf| pf.effective_scale),
            None => 1.0,
        }
    }
}
