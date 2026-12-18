//! The retained pass's shared texture-array pool. A texture holds one (class, layer) slot, deduped
//! across cells and regions, while a cached region's items use it, and its layer copy is encoded
//! once. A slot no region holds keeps its texture for a revisit until a new texture needs the room.
//! A full class opens a sibling rather than growing, so no bind group goes stale.

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::platform::collections::HashMap;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;

/// Pooled textures of one (size, format, mips) key in one fixed-capacity `texture_2d_array`.
struct GxPoolClass {
    size: Extent3d,
    format: TextureFormat,
    mips: u32,
    array: Texture,
    view: TextureView,
    /// Queued (source, layer) copies, encoded once by [`GxTexturePool::drain_pending`].
    pending: Vec<(Texture, u32)>,
    layers: LayerSlots,
}

/// Which layers of one array are held, by whom, and which can be reused.
#[derive(Default)]
struct LayerSlots {
    capacity: u32,
    /// Per layer handed out, how many cached regions' items use it.
    refs: Vec<u32>,
    /// Per layer, the texture it holds (`None` for the white layer).
    owner: Vec<Option<AssetId<Image>>>,
    /// Layers whose count fell to zero, most recent last; an entry is stale once its count rose
    /// again. A free layer keeps its texture (a revisit reuses it) until a new one needs the room.
    free: Vec<u32>,
    in_free: Vec<bool>,
}

impl LayerSlots {
    fn has_room(&self) -> bool {
        self.refs.len() < self.capacity as usize
    }

    /// Append a fresh layer, held once (the caller checked [`Self::has_room`]).
    fn push(&mut self, owner: Option<AssetId<Image>>) -> u32 {
        let layer = self.refs.len() as u32;
        self.refs.push(1);
        self.owner.push(owner);
        self.in_free.push(false);
        layer
    }

    fn hold(&mut self, layer: u16) {
        self.refs[usize::from(layer)] += 1;
    }

    /// Give back one hold; at zero the layer becomes reusable.
    fn release(&mut self, layer: u16) {
        let li = usize::from(layer);
        let Some(refs) = self.refs.get_mut(li) else {
            return;
        };
        debug_assert!(*refs > 0, "a gx pool layer released more often than held");
        *refs = refs.saturating_sub(1);
        if *refs == 0 && !self.in_free[li] {
            self.in_free[li] = true;
            self.free.push(u32::from(layer));
        }
    }

    /// Hand a free layer to `id`, held once, with the texture it evicts; `None` with none free.
    fn reuse(&mut self, id: AssetId<Image>) -> Option<(u32, Option<AssetId<Image>>)> {
        while let Some(layer) = self.free.pop() {
            let li = layer as usize;
            self.in_free[li] = false;
            if self.refs[li] == 0 {
                self.refs[li] = 1;
                return Some((layer, self.owner[li].replace(id)));
            }
        }
        None
    }
}

/// A key's first capacity; each sibling opens at four times the largest, up to the layer limit
/// and [`POOL_CAP_BYTES`].
const POOL_BASE_CAPACITY: u32 = 8;

/// The most one sibling array may take, in bytes, at least one layer: a key's siblings grow 8, 32,
/// 128, 512, 2048 layers, and a 2048-layer sibling of 1024x1024 art is gigabytes.
const POOL_CAP_BYTES: u64 = 256 * 1024 * 1024;

/// One layer's bytes: BC at block rate else 4 B/texel, ×4/3 with mips.
fn layer_bytes(key: (Extent3d, TextureFormat, u32)) -> u64 {
    let texels = u64::from(key.0.width) * u64::from(key.0.height);
    let base = match key.1 {
        TextureFormat::Bc1RgbaUnorm | TextureFormat::Bc1RgbaUnormSrgb => texels / 2,
        TextureFormat::Bc2RgbaUnorm
        | TextureFormat::Bc2RgbaUnormSrgb
        | TextureFormat::Bc3RgbaUnorm
        | TextureFormat::Bc3RgbaUnormSrgb => texels,
        _ => texels * 4,
    };
    (if key.2 > 1 { base * 4 / 3 } else { base }).max(1)
}

/// The capacity of a key's next sibling, `largest` being its widest array so far.
fn sibling_capacity(largest: Option<u32>, per_layer: u64, max_layers: u32) -> u32 {
    let fits = u32::try_from((POOL_CAP_BYTES / per_layer).max(1)).unwrap_or(u32::MAX);
    largest
        .map_or(POOL_BASE_CAPACITY, |c| c.saturating_mul(4))
        .min(max_layers)
        .min(fits)
        .max(1)
}

/// The render-world pool: a texture id keeps its (class, layer) while a cached region holds it,
/// and after, until a new texture needs the layer or the map clears.
#[derive(bevy::prelude::Resource, Default)]
pub(super) struct GxTexturePool {
    classes: Vec<GxPoolClass>,
    assigned: HashMap<AssetId<Image>, (u16, u16)>,
}

impl GxTexturePool {
    /// The pool slot for `id`, assigning one (and queueing its layer copy) on first sight. Each
    /// call holds the slot once; the caller gives it back with [`Self::release`].
    pub(super) fn assign(
        &mut self,
        id: AssetId<Image>,
        g: &GpuImage,
        render_device: &RenderDevice,
    ) -> (u16, u16) {
        if let Some(&slot) = self.assigned.get(&id) {
            self.classes[usize::from(slot.0)].layers.hold(slot.1);
            return slot;
        }
        let sz = g.texture.size();
        let size = Extent3d {
            width: sz.width,
            height: sz.height,
            depth_or_array_layers: 1,
        };
        let key = (size, g.texture.format(), g.texture.mip_level_count());
        // Spare room in an open array first, then a layer no cached region uses any more
        // (evicting its old texture), and only then a new sibling: a texture unloaded and loaded
        // again comes back under a new id, so layers that are never given back fill the card
        // over a long session on one map.
        let of_key = |c: &GxPoolClass| (c.size, c.format, c.mips) == key;
        let spare = self
            .classes
            .iter()
            .any(|c| of_key(c) && c.layers.has_room());
        let reused = (!spare)
            .then(|| {
                let classes = self.classes.iter_mut().enumerate();
                classes
                    .filter(|(_, c)| of_key(c))
                    .find_map(|(ci, c)| c.layers.reuse(id).map(|(l, old)| (ci, l, old)))
            })
            .flatten();
        let (ci, layer, evicted) = reused.unwrap_or_else(|| {
            let ci = self.class_with_room(key, render_device);
            (ci, self.classes[ci].layers.push(Some(id)), None)
        });
        if let Some(old) = evicted {
            self.assigned.remove(&old);
        }
        self.classes[ci].pending.push((g.texture.clone(), layer));
        let slot = (
            u16::try_from(ci).expect("gx pool under u16 classes"),
            u16::try_from(layer).expect("layer under u16 (device limit is 2048)"),
        );
        self.assigned.insert(id, slot);
        slot
    }

    /// Give back one hold on `slot` taken by [`Self::assign`]; at zero the layer becomes reusable.
    pub(super) fn release(&mut self, slot: (u16, u16)) {
        if let Some(class) = self.classes.get_mut(usize::from(slot.0)) {
            class.layers.release(slot.1);
        }
    }

    /// Layers in use and layers free (count zero), across all classes, for `WOW_GX_PERF`.
    pub(super) fn layer_census(&self) -> (u64, u64) {
        let mut used = 0;
        let mut free = 0;
        for c in &self.classes {
            for &r in &c.layers.refs {
                if r == 0 {
                    free += 1;
                } else {
                    used += 1;
                }
            }
        }
        (used, free)
    }

    /// The 1×1 white class untextured items bind: never sampled, but the bind group needs a view.
    pub(super) fn white(
        &mut self,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) -> u16 {
        let key = (
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureFormat::Rgba8UnormSrgb,
            1,
        );
        if let Some(ci) = self
            .classes
            .iter()
            .position(|c| (c.size, c.format, c.mips) == key)
        {
            return u16::try_from(ci).unwrap();
        }
        let ci = self.class_with_room(key, render_device);
        let class = &mut self.classes[ci];
        // layer 0: white, written directly (no GpuImage source); held for good, never reused.
        class.layers.push(None);
        render_queue.write_texture(
            class.array.as_image_copy(),
            &[255, 255, 255, 255],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            key.0,
        );
        u16::try_from(ci).unwrap()
    }

    /// The array view a bind group binds for `class`.
    pub(super) fn view(&self, class: u16) -> &TextureView {
        &self.classes[usize::from(class)].view
    }

    pub(super) fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// A key's class with a free layer, opening a new sibling when every one is full.
    fn class_with_room(
        &mut self,
        key: (Extent3d, TextureFormat, u32),
        render_device: &RenderDevice,
    ) -> usize {
        let max_layers = render_device.limits().max_texture_array_layers;
        if let Some(ci) = self
            .classes
            .iter()
            .position(|c| (c.size, c.format, c.mips) == key && c.layers.has_room())
        {
            return ci;
        }
        let largest = self
            .classes
            .iter()
            .filter(|c| (c.size, c.format, c.mips) == key)
            .map(|c| c.layers.capacity)
            .max();
        let per_layer = layer_bytes(key);
        let capacity = sibling_capacity(largest, per_layer, max_layers);
        // `GX_VRAM`: the array at capacity.
        if super::gx_perf_enabled() {
            let bytes = per_layer * u64::from(capacity);
            super::GX_VRAM.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        }
        let array = render_device.create_texture(&TextureDescriptor {
            label: Some("static_gx_pool_array"),
            size: Extent3d {
                width: key.0.width,
                height: key.0.height,
                depth_or_array_layers: capacity,
            },
            mip_level_count: key.2,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: key.1,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = array.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.classes.push(GxPoolClass {
            size: key.0,
            format: key.1,
            mips: key.2,
            array,
            view,
            pending: Vec::new(),
            layers: LayerSlots {
                capacity,
                ..Default::default()
            },
        });
        self.classes.len() - 1
    }

    /// Encode and submit every queued layer copy, emptying the queue; submissions are ordered, so
    /// the copies land before the frame's render-graph submit.
    pub(super) fn drain_pending(
        &mut self,
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) {
        if self.classes.iter().all(|c| c.pending.is_empty()) {
            return;
        }
        let mut encoder = render_device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("static_gx_pool_copies"),
        });
        for class in &mut self.classes {
            for (src, layer) in class.pending.drain(..) {
                let (block_w, block_h) = class.format.block_dimensions();
                for mip in 0..class.mips.min(src.mip_level_count()) {
                    let mut dst = class.array.as_image_copy();
                    dst.mip_level = mip;
                    dst.origin.z = layer;
                    let mut s = src.as_image_copy();
                    s.mip_level = mip;
                    encoder.copy_texture_to_texture(
                        s,
                        dst,
                        // Rounded up to whole blocks: wgpu-core's `validate_texture_copy_range`
                        // rejects a partial block even for a whole mip, and a BLP chain ends at
                        // 1x1, under one BC block. Uncompressed blocks are 1x1.
                        Extent3d {
                            width: (class.size.width >> mip).max(1).div_ceil(block_w) * block_w,
                            height: (class.size.height >> mip).max(1).div_ceil(block_h) * block_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
        }
        render_queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> AssetId<Image> {
        AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(n),
        }
    }

    /// Two regions share a layer, so it is reusable only once both gave it back; until a new
    /// texture takes it, it keeps the old one.
    #[test]
    fn a_layer_is_reused_only_after_its_last_hold() {
        let mut l = LayerSlots {
            capacity: 1,
            ..Default::default()
        };
        assert!(l.has_room());
        assert_eq!(l.push(Some(id(1))), 0);
        assert!(!l.has_room());
        l.hold(0);
        l.release(0);
        assert_eq!(l.reuse(id(2)), None, "one region still draws it");
        l.release(0);
        assert_eq!(l.owner[0], Some(id(1)), "kept for a revisit");
        assert_eq!(l.reuse(id(2)), Some((0, Some(id(1)))));
        assert_eq!(l.reuse(id(3)), None, "the new texture holds it");
    }

    /// A revisit holds a free layer again without taking its entry off the free list.
    #[test]
    fn a_layer_held_again_is_not_handed_out() {
        let mut l = LayerSlots {
            capacity: 1,
            ..Default::default()
        };
        l.push(Some(id(1)));
        l.release(0);
        l.hold(0);
        assert_eq!(l.reuse(id(2)), None);
        l.release(0);
        assert_eq!(l.reuse(id(2)), Some((0, Some(id(1)))));
    }

    #[test]
    fn a_sibling_grows_four_times_up_to_the_byte_cap() {
        let mib = 1024 * 1024;
        assert_eq!(sibling_capacity(None, mib, 2048), 8);
        assert_eq!(sibling_capacity(Some(8), mib, 2048), 32);
        assert_eq!(sibling_capacity(Some(128), mib, 2048), 256);
        assert_eq!(sibling_capacity(Some(512), 1024, 1024), 1024);
        assert_eq!(sibling_capacity(None, 2 * POOL_CAP_BYTES, 2048), 1);
    }
}
