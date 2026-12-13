//! `benilla-assets`: the WoW 1.12.1 MPQ patch chain as an `mpq://` Bevy asset source backed by
//! [`benilla_formats::Chain`], and the per-format loaders (BLP, M2, WMO, ADT, WDT) on top of it.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use benilla_formats::Chain;
use bevy::asset::io::{
    AssetReader, AssetReaderError, AssetSourceBuilder, ErasedAssetReader, PathStream, Reader,
    VecReader,
};
use bevy::asset::AssetApp;
use bevy::prelude::*;

pub mod column_grid;
pub mod coords;
pub mod materials;
pub mod minimap_grid;
mod spatial_cache;
pub mod trace;

mod anim_rng;
pub use anim_rng::AnimRng;
pub use spatial_cache::SpatialCache;
mod world_assets;
pub use world_assets::*;

mod model;
pub use model::{
    bone_target_id, merged_static_mesh_faded, submesh_to_skinned_mesh, submesh_to_static_mesh,
    AnimClip, BillboardInfo, ClipEvent, GlobalBone, GlobalSeqChannel, ModelAnimations,
    ModelAttachment, ModelJoint, ModelMarker, ModelSkeleton, ModelSubmesh, PoseBone, PoseClip,
    PoseNode, PoseSource, PoseTrack, Stage1, ATTRIBUTE_WOW_FADE_SPHERE, ATTRIBUTE_WOW_JOINT_INDEX,
    ATTRIBUTE_WOW_JOINT_WEIGHT, ATTRIBUTE_WOW_MERGED_SLOT,
};
mod adt;
mod terrain;
mod wdt;
pub use adt::{chunk_to_mesh, chunks_to_mesh, AdtLoader, AdtTile, ChunkShading};
pub use wdt::{WdtIndex, WdtIndexLoader};
mod blp;
mod tga_chain;
pub use blp::{BlpImageLoader, BlpLoaderSettings, BlpVariant};
/// Whether this GPU takes WoW's stored DXT blocks, and the chain form that follows.
mod gpu_blp;
pub use gpu_blp::{bc_supported, for_upload, publish_bc_support, BlpGpuSupportPlugin, UploadChain};
mod tex_filter;
pub use tex_filter::{publish_tex_filter, tex_filter, TexFilterSetting, ANISO_RANGE};
mod m2;
pub use m2::{
    EmitterBillboard, M2Model, M2ModelLoader, M2SequenceInfo, ModelEmitter, ModelLight,
    ModelRibbon, PortraitCamera,
};
mod wmo;
pub use benilla_formats::{WmoPortalInfo, WmoPortalRef};
pub use wmo::{
    cap96, collision_tri_bounds, collision_tri_grids, floor168, footprint_tri_bounds,
    footprint_tri_grids, DoodadBase, WmoGroupNav, WmoModel, WmoModelLoader,
};

/// The asset-source id for MPQ-backed assets: load paths look like `mpq://World/Azeroth/foo.adt`.
pub const MPQ_SOURCE: &str = "mpq";

/// A Bevy [`AssetReader`] over the MPQ patch chain; every clone shares the one open [`Chain`].
#[derive(Clone)]
pub struct MpqAssetReader {
    chain: Arc<Chain>,
}

impl MpqAssetReader {
    /// Open the patch chain from a `Data` directory or a single `.MPQ`.
    pub fn open(data_dir: &Path) -> Result<Self> {
        Ok(Self {
            chain: Arc::new(Chain::open(data_dir)?),
        })
    }
}

/// The archive files an asset path may name, in the order to try them: the sampler-mode marker
/// ([`texture_url`]) names the asset, not the archive file, and a `.blp` or `.tga` name is the
/// two-candidate chain of `TextureCreate` (`0x449d90`, [`sprite_candidates`]). Any other name is
/// itself.
fn archive_names(path: &Path) -> Result<Vec<String>, AssetReaderError> {
    let raw = path
        .to_str()
        .ok_or_else(|| AssetReaderError::NotFound(path.to_path_buf()))?;
    let (name, tga_first) = match parse_marker(raw) {
        Some(m) => (format!("{}.{}", m.base, m.ext), m.tga_first),
        None => (raw.to_string(), false),
    };
    // A `.tga` named outright (a mip file, `<name>_mip1.tga`) is that file alone.
    // Bytes, so a name ending in a multi-byte character is no slice to cut.
    let is_blp = name.len() >= 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".blp");
    if !is_blp && !tga_first {
        return Ok(vec![name]);
    }
    let probe = if tga_first {
        format!("{}.tga", &name[..name.len() - 4])
    } else {
        name
    };
    Ok(sprite_candidates(&probe).to_vec())
}

/// The `.tga` a texture URL's path names, cut at its last dot: the base of its `_mip<n>.tga` files
/// (`0x449550`).
fn tga_stem(path: &str) -> String {
    let path = path.replace('\\', "/");
    let name = parse_marker(&path).map_or(path, |m| format!("{}.{}", m.base, m.ext));
    name.rsplit_once('.')
        .map_or(name.clone(), |(stem, _)| stem.to_string())
}

/// Whether a candidate that opened makes a texture: a `.tga` needs a header the device takes
/// (`0x448450`), else the next candidate is tried (`0x44a140`).
fn opens_as_texture(name: &str, bytes: &[u8]) -> bool {
    !name.ends_with(".tga") || benilla_formats::tga_texture_size(bytes).is_some()
}

/// The bytes of the first of `path`'s candidate files that `open` gives and that makes a texture.
/// A candidate that is not there, or whose `.tga` header makes no texture, is passed over for the
/// next, as the reference's two loaders fail silently (`0x44a169`, `0x44a399`).
fn first_candidate(
    path: &Path,
    mut open: impl FnMut(&str) -> Result<Option<Vec<u8>>, AssetReaderError>,
) -> Result<Vec<u8>, AssetReaderError> {
    for name in archive_names(path)? {
        if let Some(bytes) = open(&name)? {
            if opens_as_texture(&name, &bytes) {
                return Ok(bytes);
            }
        }
    }
    Err(AssetReaderError::NotFound(path.to_path_buf()))
}

impl MpqAssetReader {
    /// The chain's file `name`, or `None` where it holds none.
    fn read_candidate(&self, name: &str) -> Result<Option<Vec<u8>>, AssetReaderError> {
        if !self.chain.contains(name) {
            return Ok(None);
        }
        self.chain
            .read(name)
            .map(Some)
            .map_err(|e| AssetReaderError::Io(Arc::new(std::io::Error::other(format!("{e:#}")))))
    }

    /// The bytes of the first of `path`'s candidate archive files that opens.
    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
        first_candidate(path, |name| self.read_candidate(name))
    }
}

/// `CM2Scene::CreateModel` (`0x707350`) opens [`ERROR_CUBE`] when the requested model fails to
/// open (`0x70737f`), for every lane that creates through it (units `0x613e43`, GameObjects
/// `0x5f7bde`, items, spell effects, `Model:SetModel` `0x76cd01`). So a model path whose file is
/// missing reads the cube's bytes, from the archives with open flag 0; any other miss, and the
/// cube's own, stays a miss.
fn or_error_cube(
    path: &Path,
    read: Result<Vec<u8>, AssetReaderError>,
    cube: impl FnOnce(&str) -> Result<Option<Vec<u8>>, AssetReaderError>,
) -> Result<Vec<u8>, AssetReaderError> {
    let Err(AssetReaderError::NotFound(_)) = &read else {
        return read;
    };
    let is_m2 = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("m2"));
    let Some(file) = benilla_formats::m2_file_name(ERROR_CUBE) else {
        return read;
    };
    if !is_m2
        || path
            .to_str()
            .is_some_and(|p| p.eq_ignore_ascii_case(&file.replace('\\', "/")))
    {
        return read;
    }
    match cube(&file) {
        Ok(Some(bytes)) => Ok(bytes),
        _ => read,
    }
}

impl AssetReader for MpqAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let bytes = or_error_cube(path, self.read_bytes(path), |cube| {
            self.read_candidate(cube)
        })?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        // MPQ assets carry no sidecar `.meta`; Bevy falls back to default meta on `NotFound`.
        Err::<VecReader, _>(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        // Loads are by explicit path; there is no directory listing.
        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}

/// The asset-source id for a model opened with the loose flag and its textures: load paths look
/// like `mpq-loose://interface/glues/models/ui_human/ui_human.m2`.
pub const MPQ_LOOSE_SOURCE: &str = "mpq-loose";

/// A Bevy [`AssetReader`] over the install's loose files, then the patch chain: the open of a
/// model whose creation passes flags bit 2 (`0x707368` keeps `flags & 4` for the `.m2`'s open at
/// `0x706afd`, `0x71d4fa` keeps it for its textures, pushed at `0x71da64`), as a model frame's
/// `SetModel` (5, at `0x76ccf5`) and the minimap's arrows (4, at `0x4ee181`) create theirs.
#[derive(Clone)]
pub struct LooseAssetReader {
    mpq: MpqAssetReader,
    loose: LooseFiles,
}

impl AssetReader for LooseAssetReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        // The URL holds `/` where the model's name held `\` ([`m2_url`] writes every separator
        // as `/`), so it is turned back for the index.
        let found = first_candidate(path, |name| {
            let name = name.replace('/', "\\");
            match self.loose.find(&name, LooseOpen::Index) {
                // A loose file that will not open is a miss, with no turn to the chain
                // (`0x647865`), and the next candidate is tried.
                Some(file) => Ok(file.read()),
                None => self.mpq.read_candidate(&name),
            }
        });
        let bytes = or_error_cube(path, found, |cube| self.mpq.read_candidate(cube))?;
        Ok(VecReader::new(bytes))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        Err::<VecReader, _>(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}

/// The sampler-mode marker in an `mpq://` texture URL.
const SAMPLER_MARKER: char = '@';

/// The `mpq://` URL of a model texture at a sampler address mode. Bevy keys the sampler to the
/// `Image` and the `Image` to its path, so a mode other than repeat/repeat marks the path before
/// the extension (`…/leaves01@cc.blp`), which must stay `.blp` to pick the loader.
pub fn texture_url(internal: &str, wrap: (bool, bool)) -> String {
    texture_url_on(MPQ_SOURCE, internal, wrap)
}

/// [`texture_url`] on the asset source `source`: a model's textures are read from the source its
/// `.m2` was, as they open with the model's flag (`0x71da64`).
///
/// The name is `TextureCreate`'s (`0x449d90`): [`sprite_key`] strips an extension of three
/// characters (`0x449590`), so `Foo`, `Foo.blp` and `Foo.tga` are one URL, and the archive file is
/// the first of [`sprite_candidates`] that opens. The URL always ends `.blp`, which picks the
/// loader; a `.tga` name, whose candidates run `.tga` first, carries that in the marker. The
/// reference caches one texture by stripped name and flags (`0x449eb0`), so where both `Foo.tga` and
/// `Foo.blp` exist, the two URLs are two handles here and can differ from it.
pub fn texture_url_on(source: &str, internal: &str, wrap: (bool, bool)) -> String {
    let stem = sprite_key(internal).replace('\\', "/");
    let tga_first = sprite_candidates(internal)[0].ends_with(".tga");
    if wrap == (true, true) && !tga_first {
        return format!("{source}://{stem}.blp");
    }
    let tag = match wrap {
        (true, true) => "rr",
        (true, false) => "rc",
        (false, true) => "cr",
        (false, false) => "cc",
    };
    let t = if tga_first { "t" } else { "" };
    format!("{source}://{stem}{SAMPLER_MARKER}{tag}{t}.blp")
}

/// The `Map.dbc` [`MapCatalog`] (`mapId` to directory and `LoadingScreenID`) as a Bevy resource; a
/// newtype because the orphan rule forbids `Resource` on a foreign type.
#[derive(Resource)]
pub struct MapCatalogRes(pub benilla_formats::MapCatalog);

/// A model reference path (`.mdx`/`.mdl`, any case, backslashes) as its lowercase `mpq://…m2` URL:
/// the archive file is `.m2`, and one spelling per model keeps the handle dedup working.
pub fn m2_url(raw: &str) -> String {
    m2_url_on(MPQ_SOURCE, raw)
}

pub use benilla_formats::ERROR_CUBE;

/// [`m2_url`] on the asset source `source`: [`MPQ_LOOSE_SOURCE`] for a model created with the
/// loose flag. The file is the cache's ([`benilla_formats::m2_file_name`]); a path it refuses
/// stands [`ERROR_CUBE`] with open flag 0, off the archives (`0x70737f`).
pub fn m2_url_on(source: &str, raw: &str) -> String {
    match benilla_formats::m2_file_name(raw) {
        Some(file) => format!("{source}://{}", file.replace('\\', "/")),
        None => m2_url_on(MPQ_SOURCE, ERROR_CUBE),
    }
}

/// A WMO root path as its `mpq://…wmo` URL, lowercased for handle dedup.
pub fn wmo_url(raw: &str) -> String {
    format!("mpq://{}", raw.to_ascii_lowercase().replace('\\', "/"))
}

/// A creature skin variation's `mpq://` URL, `<model-dir>/<name>.blp`: the `Monster1/2/3` skins
/// live beside the model.
pub fn skin_url(model_dir: &str, name: &str) -> String {
    let dir = model_dir.replace('\\', "/").to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    if dir.is_empty() {
        format!("mpq://{name}.blp")
    } else {
        format!("mpq://{dir}/{name}.blp")
    }
}

/// A texture URL's marker, parsed.
struct Marker {
    /// The path before the marker.
    base: String,
    ext: String,
    wrap: (bool, bool),
    /// The reference's `.tga`-first candidate order ([`texture_url_on`]).
    tga_first: bool,
}

fn parse_marker(path: &str) -> Option<Marker> {
    let (stem, ext) = path.rsplit_once('.')?;
    let (base, tag) = stem.rsplit_once(SAMPLER_MARKER)?;
    let (mode, tga_first) = match tag.strip_suffix('t') {
        Some(mode) => (mode, true),
        None => (tag, false),
    };
    let wrap = match mode {
        "rr" => (true, true),
        "rc" => (true, false),
        "cr" => (false, true),
        "cc" => (false, false),
        _ => return None,
    };
    Some(Marker {
        base: base.to_string(),
        ext: ext.to_string(),
        wrap,
        tga_first,
    })
}

/// The address mode encoded in an asset path by [`texture_url`]; repeat/repeat when unmarked.
pub fn sampler_mode_of(path: &str) -> (bool, bool) {
    parse_marker(path).map_or((true, true), |m| m.wrap)
}

/// The archive path under a [`texture_url`] marker; `None` when unmarked.
#[cfg(test)]
fn strip_sampler_marker(path: &str) -> Option<String> {
    parse_marker(path).map(|m| format!("{}.{}", m.base, m.ext))
}

/// Register the `mpq://` source on `app`, backed by the patch chain at `data_dir`, and the
/// `mpq-loose://` source over the install's loose files and the same chain. Call it before
/// `AssetPlugin` builds (before `DefaultPlugins`), which reads the sources.
pub fn register_mpq_source(app: &mut App, data_dir: &Path) -> Result<()> {
    let reader = MpqAssetReader::open(data_dir)?;
    let loose = LooseAssetReader {
        mpq: reader.clone(),
        loose: LooseFiles::install(),
    };
    app.register_asset_source(
        MPQ_SOURCE,
        AssetSourceBuilder::new(move || -> Box<dyn ErasedAssetReader> { Box::new(reader.clone()) }),
    );
    app.register_asset_source(
        MPQ_LOOSE_SOURCE,
        AssetSourceBuilder::new(move || -> Box<dyn ErasedAssetReader> { Box::new(loose.clone()) }),
    );
    Ok(())
}

/// Register benilla's asset loaders on `app`, after `AssetPlugin`, into its live `AssetServer`.
pub fn register_asset_loaders(app: &mut App) {
    app.init_asset::<M2Model>();
    app.init_asset::<WmoModel>();
    app.init_asset::<AdtTile>();
    app.init_asset::<WdtIndex>();
    // A plugin: whether the device takes DXT blocks is known only after `RenderPlugin::finish`.
    app.add_plugins(BlpGpuSupportPlugin);
    app.register_asset_loader(BlpImageLoader);
    app.register_asset_loader(M2ModelLoader);
    app.register_asset_loader(WmoModelLoader);
    app.register_asset_loader(AdtLoader);
    app.register_asset_loader(WdtIndexLoader);
    // The materials' WGSL, compiled in; it too needs `AssetPlugin` first.
    materials::register_shaders(app);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::primitives::MeshAabb;
    use bevy::tasks::block_on;

    /// `0x70737f`: a model that fails to open stands the error cube; nothing else does.
    #[test]
    fn a_missing_model_reads_the_error_cube() {
        let missing = || Err(AssetReaderError::NotFound("x".into()));
        let cube = |name: &str| {
            assert_eq!(name, "spells\\errorcube.m2");
            Ok(Some(vec![7u8]))
        };
        let m2 = Path::new("creature/crystalspider/crystalspider.m2");
        assert_eq!(or_error_cube(m2, missing(), cube).unwrap(), vec![7u8]);
        assert_eq!(
            or_error_cube(m2, Ok(vec![1u8]), cube).unwrap(),
            vec![1u8],
            "a model that opens is its own"
        );
        assert!(
            or_error_cube(Path::new("creature/x/x.blp"), missing(), cube).is_err(),
            "a texture miss is not a model miss"
        );
        assert!(
            or_error_cube(Path::new("spells/errorcube.m2"), missing(), cube).is_err(),
            "no cube behind the cube"
        );
        assert!(
            or_error_cube(m2, missing(), |_| Ok(None)).is_err(),
            "an install without the cube keeps the miss"
        );
    }

    /// `0x706a50`'s extension rule: the last dot's `.mdx`/`.mdl` in any case is `.m2`, `.m2`
    /// stands, and anything else stands the error cube from the archives (`0x70737f`).
    #[test]
    fn a_model_path_is_taken_by_its_last_extension() {
        assert_eq!(
            m2_url_on(MPQ_LOOSE_SOURCE, "Creature\\Wolf\\Wolf.MDX"),
            "mpq-loose://creature/wolf/wolf.m2"
        );
        assert_eq!(
            m2_url("Creature\\Wolf\\Wolf.Mdl"),
            "mpq://creature/wolf/wolf.m2"
        );
        assert_eq!(
            m2_url("Creature\\Wolf\\Wolf.M2"),
            "mpq://creature/wolf/wolf.m2"
        );
        let cube = "mpq://spells/errorcube.m2";
        for refused in [
            "Creature\\Wolf\\Wolf",
            "Creature\\Wolf\\Wolf.blp",
            "Creature\\Wolf\\Wolf.mdx.bak",
            "World\\a.mdx\\Wolf",
            "",
        ] {
            assert_eq!(m2_url(refused), cube, "{refused}");
            assert_eq!(m2_url_on(MPQ_LOOSE_SOURCE, refused), cube, "{refused}");
        }
    }

    #[test]
    fn sampler_mode_rides_the_asset_path_and_round_trips() {
        let tex = "World\\KhazModan\\Ironforge\\PassiveDoodads\\Trees\\IronForgeleaves01.blp";
        let repeat = texture_url(tex, (true, true));
        assert_eq!(
            repeat,
            "mpq://world/khazmodan/ironforge/passivedoodads/trees/ironforgeleaves01.blp"
        );
        assert_eq!(sampler_mode_of(&repeat), (true, true));
        // Every other mode marks the stem, so `.blp` still picks the loader.
        for wrap in [(false, false), (true, false), (false, true)] {
            let url = texture_url(tex, wrap);
            assert!(url.ends_with(".blp"), "extension must survive: {url}");
            assert_ne!(url, repeat, "a marked mode is a distinct asset path");
            assert_eq!(sampler_mode_of(&url), wrap, "round-trip {wrap:?}");
            assert_eq!(
                strip_sampler_marker(url.strip_prefix("mpq://").unwrap()).as_deref(),
                Some("world/khazmodan/ironforge/passivedoodads/trees/ironforgeleaves01.blp"),
            );
        }
        // A bare path has nothing to strip, and an unrelated `@` is not a marker.
        assert_eq!(strip_sampler_marker("world/foo.blp"), None);
        assert_eq!(strip_sampler_marker("world/foo@bar.blp"), None);
        assert_eq!(sampler_mode_of("world/foo@bar.blp"), (true, true));
    }

    /// `TextureCreate` (`0x449d90`) strips a three-character extension, so a model texture named
    /// `Foo`, `Foo.blp` or `Foo.tga` is one asset; only a `.tga` name tries `.tga` first.
    #[test]
    fn a_model_texture_name_resolves_as_texturecreate_resolves_it() {
        let stem = "world/azeroth/trees/canopy";
        for raw in [
            "World\\Azeroth\\Trees\\Canopy",
            "World\\Azeroth\\Trees\\Canopy.BLP",
        ] {
            assert_eq!(texture_url(raw, (true, true)), format!("mpq://{stem}.blp"));
            assert_eq!(
                archive_names(Path::new(
                    texture_url(raw, (true, true))
                        .strip_prefix("mpq://")
                        .unwrap()
                ))
                .unwrap(),
                [
                    format!("{}.blp", stem.replace('/', "\\")),
                    format!("{}.tga", stem.replace('/', "\\"))
                ]
            );
        }
        // A `.tga` name asks `.tga` first, at any sampler mode, and the marker carries it.
        let tga = "World\\Azeroth\\Trees\\Canopy.tga";
        for wrap in [(true, true), (true, false), (false, true), (false, false)] {
            let url = texture_url(tga, wrap);
            assert!(url.ends_with(".blp"), "{url}");
            assert_eq!(sampler_mode_of(&url), wrap);
            let names = archive_names(Path::new(url.strip_prefix("mpq://").unwrap())).unwrap();
            assert_eq!(names[0], "world\\azeroth\\trees\\canopy.tga", "{url}");
            assert_eq!(names[1], "world\\azeroth\\trees\\canopy.blp", "{url}");
        }
        // The same texture at a mode is one URL whatever extension the model spelled.
        assert_eq!(
            texture_url("Foo\\Bar", (false, false)),
            texture_url("Foo\\Bar.blp", (false, false))
        );
        // A name that is not a three-character extension keeps it.
        assert_eq!(
            texture_url("Foo\\Bar.jpeg", (true, true)),
            "mpq://foo/bar.jpeg.blp"
        );
        // A name ending in a multi-byte character is no texture name either, and no panic.
        assert_eq!(
            archive_names(Path::new("interface/x/图标")).unwrap(),
            ["interface/x/图标"]
        );
        // A path that is no texture stands as itself.
        assert_eq!(
            archive_names(Path::new("world/maps/azeroth/azeroth.wdt")).unwrap(),
            ["world/maps/azeroth/azeroth.wdt"]
        );
    }

    /// Against the chain: the extension a model spells does not matter, and a name the chain
    /// holds under `.blp` answers a `.tga` spelling.
    #[test]
    fn a_model_texture_reads_whichever_extension_the_chain_holds() {
        let data = benilla_formats::wow_data_or_skip!();
        let reader = MpqAssetReader::open(&data).expect("open mpq reader");
        let name = "World\\KhazModan\\Ironforge\\PassiveDoodads\\Trees\\IronForgeleaves01";
        let read = |raw: &str, wrap| {
            let url = texture_url(raw, wrap);
            reader.read_bytes(Path::new(url.strip_prefix("mpq://").unwrap()))
        };
        let blp = read(&format!("{name}.blp"), (true, true)).expect("the stock spelling reads");
        assert_eq!(&blp[..4], b"BLP2");
        for raw in [
            name.to_string(),
            format!("{name}.tga"),
            format!("{name}.BLP"),
        ] {
            for wrap in [(true, true), (false, false)] {
                assert_eq!(read(&raw, wrap).as_ref().ok(), Some(&blp), "{raw} {wrap:?}");
            }
        }
        assert!(read("World\\No\\Such\\Texture", (true, true)).is_err());
    }

    /// A candidate that is missing, or a `.tga` that makes no texture, is passed over for the next.
    #[test]
    fn a_candidate_that_makes_no_texture_falls_through_to_the_next() {
        let tga_first = Path::new("tex/a@cct.blp");
        let blp_first = Path::new("tex/a.blp");
        let mut asked = Vec::new();
        let got = first_candidate(tga_first, |name| {
            asked.push(name.to_string());
            // The `.tga` opens but its header makes no texture (a 4x4 size).
            Ok(Some(if name.ends_with(".tga") {
                vec![0u8; 40]
            } else {
                b"BLP2".to_vec()
            }))
        })
        .unwrap();
        assert_eq!(got, b"BLP2");
        assert_eq!(asked, ["tex\\a.tga", "tex\\a.blp"]);
        // A missing `.blp` tries the `.tga`, whose header here makes no texture.
        let mut asked = Vec::new();
        let got = first_candidate(blp_first, |name| {
            asked.push(name.to_string());
            Ok(name.ends_with(".tga").then(|| vec![1u8; 4]))
        });
        assert!(matches!(got, Err(AssetReaderError::NotFound(_))));
        assert_eq!(asked, ["tex\\a.blp", "tex\\a.tga"]);
        assert!(matches!(
            first_candidate(blp_first, |_| Ok(None)),
            Err(AssetReaderError::NotFound(_))
        ));
    }

    /// The loose source passes a candidate over per file: a `.tga` that makes no texture falls to
    /// the `.blp`, and a loose file that will not open falls to the next candidate.
    #[test]
    fn the_loose_source_falls_through_per_candidate() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let data = benilla_formats::wow_data_or_skip!();
        let install =
            std::env::temp_dir().join(format!("benilla-loose-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&install);
        let dir = install.join("Data/zzfall");
        std::fs::create_dir_all(&dir).unwrap();
        // `a`: a `.tga` with no texture header, then the `.blp`.
        std::fs::write(dir.join("a.tga"), [0u8; 40]).unwrap();
        std::fs::write(dir.join("a.blp"), b"BLP2-a").unwrap();
        // `b`: a `.blp` that will not read, then a `.tga` whose header makes a texture.
        let mut good_tga = vec![0u8; 18];
        good_tga[2] = 2;
        good_tga[12] = 8;
        good_tga[14] = 8;
        good_tga[16] = 32;
        std::fs::write(dir.join("b.tga"), &good_tga).unwrap();
        std::fs::write(dir.join("b.blp"), b"BLP2-b").unwrap();
        // Unreadable by mode on unix alone; elsewhere the `.blp` stays readable and the second
        // half's assertion is skipped below.
        #[cfg(unix)]
        std::fs::set_permissions(dir.join("b.blp"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let root = install.clone();
        let cell = LooseIndexCell::new(move || LooseIndex::build(Some(&root), &root.join("Data")));
        let reader = LooseAssetReader {
            mpq: MpqAssetReader::open(&data).expect("open mpq reader"),
            loose: LooseFiles {
                addons: None,
                install: Some(Arc::new(cell)),
            },
        };
        let read = |url: &str| {
            let url = url.strip_prefix("mpq://").unwrap().to_string();
            block_on(async {
                let mut out = AssetReader::read(&reader, Path::new(&url)).await.ok()?;
                let mut buf = Vec::new();
                out.read_to_end(&mut buf).await.ok()?;
                Some(buf)
            })
        };
        assert_eq!(
            read(&texture_url("zzfall\\a.tga", (true, true))).as_deref(),
            Some(&b"BLP2-a"[..]),
            "the .tga without a header is passed over"
        );
        let got = read(&texture_url("zzfall\\b", (true, true)));
        let readable = std::fs::read(dir.join("b.blp")).is_ok();
        #[cfg(unix)]
        let _ = std::fs::set_permissions(dir.join("b.blp"), std::fs::Permissions::from_mode(0o600));
        let _ = std::fs::remove_dir_all(&install);
        if !readable {
            assert_eq!(
                got.as_deref(),
                Some(&good_tga[..]),
                "the unreadable .blp falls to the .tga"
            );
        }
    }

    /// The loose source answers a model or texture loose in the install ahead of the chain, by its
    /// lowercased `/` URL, and falls through to the chain for the rest; the plain source never
    /// sees the loose file.
    #[test]
    fn the_loose_source_reads_the_install_before_the_chain() {
        let data = benilla_formats::wow_data_or_skip!();
        let mpq = MpqAssetReader::open(&data).expect("open mpq reader");
        let install =
            std::env::temp_dir().join(format!("benilla-loose-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&install);
        let shadow = install.join("Data/DBFilesClient/Spell.dbc");
        std::fs::create_dir_all(shadow.parent().unwrap()).unwrap();
        std::fs::write(&shadow, b"loose").unwrap();
        let root = install.clone();
        let cell = LooseIndexCell::new(move || LooseIndex::build(Some(&root), &root.join("Data")));
        let reader = LooseAssetReader {
            mpq: mpq.clone(),
            loose: LooseFiles {
                addons: None,
                install: Some(Arc::new(cell)),
            },
        };
        let read = |r: &dyn ErasedAssetReader, path: &str| {
            block_on(async {
                let mut out = r.read(Path::new(path)).await.ok()?;
                let mut buf = Vec::new();
                out.read_to_end(&mut buf).await.ok()?;
                Some(buf)
            })
        };
        assert_eq!(
            read(&reader, "dbfilesclient/spell.dbc").as_deref(),
            Some(&b"loose"[..])
        );
        assert_eq!(
            &read(&mpq, "dbfilesclient/spell.dbc").unwrap()[..4],
            b"WDBC"
        );
        assert_eq!(
            &read(&reader, "DBFilesClient/Map.dbc").unwrap()[..4],
            b"WDBC"
        );
        let _ = std::fs::remove_dir_all(&install);
    }

    #[test]
    fn mpq_reader_loads_real_client_bytes_through_the_assetreader() {
        let data = benilla_formats::wow_data_or_skip!();
        let reader = MpqAssetReader::open(&data).expect("open mpq reader");

        let bytes = block_on(async {
            let mut r = AssetReader::read(&reader, Path::new("DBFilesClient/Spell.dbc"))
                .await
                .expect("read Spell.dbc via AssetReader");
            let mut buf = Vec::new();
            r.read_to_end(&mut buf).await.expect("drain reader");
            buf
        });
        assert_eq!(&bytes[..4], b"WDBC", "Spell.dbc starts with the WDBC magic");
        assert!(bytes.len() > 1_000_000, "Spell.dbc should be sizable");

        // A missing path is `NotFound`, which Bevy's meta fallback relies on.
        let missing = block_on(AssetReader::read(&reader, Path::new("does/not/exist.blp")));
        assert!(
            matches!(missing, Err(AssetReaderError::NotFound(_))),
            "missing path should be NotFound"
        );
    }

    #[test]
    fn loads_a_blp_image_through_the_full_mpq_pipeline() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        register_asset_loaders(&mut app);

        let handle: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("mpq://Interface/Icons/Spell_Holy_ArcaneIntellect.blp");

        let mut got = None;
        // A generous ceiling: a parallel gate run starves the IO pool.
        for _ in 0..15_000 {
            app.update();
            if let Some(img) = app.world().resource::<Assets<Image>>().get(&handle) {
                got = Some((
                    img.width(),
                    img.height(),
                    img.texture_descriptor.mip_level_count,
                ));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (w, h, mips) =
            got.expect("the spell icon should load via mpq:// + BlpImageLoader within 300 ticks");
        assert_eq!((w, h), (64, 64), "spell icon is 64x64");
        assert!(
            mips >= 1,
            "authored mip levels should be present, got {mips}"
        );
    }

    /// The minimap streams its tiles with `load_with_settings(Sprite)`; the UI pass wants sRGB, and
    /// the `WorldArt` default would draw every tile about twice as bright.
    #[test]
    fn minimap_tile_settings_reach_the_async_loader() {
        use bevy::render::render_resource::TextureFormat;
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        register_asset_loaders(&mut app);

        // In isolation: a bare `load()` of the same path would share the handle and its settings.
        let tile = "mpq://textures/Minimap/ea283abc0bf9637c3fad5e840a65b38b.blp";
        let server = app.world().resource::<AssetServer>().clone();
        let sprite_h: Handle<Image> =
            server.load_with_settings(tile, |s: &mut BlpLoaderSettings| {
                s.variant = BlpVariant::Sprite;
            });

        let mut sprite_fmt = None;
        // A generous ceiling: a parallel gate run starves the IO pool.
        for _ in 0..15_000 {
            app.update();
            if let Some(img) = app.world().resource::<Assets<Image>>().get(&sprite_h) {
                sprite_fmt = Some(img.texture_descriptor.format);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        eprintln!("Sprite settings (isolated) -> {sprite_fmt:?}");
        assert_eq!(
            sprite_fmt,
            Some(TextureFormat::Rgba8UnormSrgb),
            "load_with_settings(Sprite) must produce an sRGB tile on the async mpq:// path"
        );
    }

    /// Ironforge's interior minimap tile counts per group, against `md5translate.trs`.
    #[test]
    fn ironforge_group_grid_matches_trs() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("mpq");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Mesh>();
        register_asset_loaders(&mut app);
        let h: Handle<WmoModel> = app
            .world()
            .resource::<AssetServer>()
            .load("mpq://World/wmo/KhazModan/Cities/Ironforge/Ironforge.wmo");
        let mut model = None;
        // About 30 s, though a healthy run takes under one: a parallel gate run starves IO.
        for _ in 0..15_000 {
            app.update();
            if let Some(m) = app.world().resource::<Assets<WmoModel>>().get(&h) {
                model = Some(m.clone());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let m = model.expect("Ironforge loads");
        // (group, X tiles, Y tiles), read off the trs tile names.
        let grid = |ext: f32| crate::minimap_grid::group_axis_grid(ext).0;
        for &(g, ex_n, ey_n) in &[
            (1, 1, 1),
            (2, 1, 1),
            (10, 1, 1),
            (44, 1, 2),
            (66, 2, 2),
            (89, 2, 1),
        ] {
            let gn = m.group_nav.get(g).expect("group present");
            let nx = grid(gn.bbox_max[0] - gn.bbox_min[0]);
            let ny = grid(gn.bbox_max[1] - gn.bbox_min[1]);
            assert_eq!((nx, ny), (ex_n, ey_n), "group {g} grid");
        }
    }

    #[test]
    fn loads_an_m2_model_through_the_pipeline() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Mesh>();
        // The M2 loader emits inverse bind poses, an `AnimationClip` and an `AnimationGraph`, which
        // `DefaultPlugins` would register.
        app.init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>();
        app.init_asset::<bevy::animation::AnimationClip>();
        app.init_asset::<bevy::animation::graph::AnimationGraph>();
        register_asset_loaders(&mut app);

        // The campfire: a doodad with embedded textures.
        let handle: Handle<M2Model> = app
            .world()
            .resource::<AssetServer>()
            .load("mpq://World/Azeroth/Elwynn/PassiveDoodads/Campfire/ElwynnCampfire.m2");

        let mut info = None;
        for _ in 0..600 {
            app.update();
            if let Some(m) = app.world().resource::<Assets<M2Model>>().get(&handle) {
                let geometries: Vec<_> = m.submeshes.iter().map(|s| s.geometry.clone()).collect();
                let textured = m.submeshes.iter().filter(|s| s.texture.is_some()).count();
                info = Some((geometries, textured, m.bounds.is_some()));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (geometries, textured, has_bounds) =
            info.expect("the campfire M2 should load via mpq:// + M2ModelLoader within 600 ticks");
        assert!(
            !geometries.is_empty(),
            "campfire should have render batches"
        );
        assert!(has_bounds, "M2 carries authored bounds");
        assert!(textured > 0, "campfire batches reference embedded textures");

        // The loader ships geometry; the spawn side inserts the static form's Aabb itself, as
        // `RENDER_WORLD` meshes race `calculate_bounds`.
        for g in &geometries {
            let mesh = submesh_to_static_mesh(g);
            assert!(mesh.count_vertices() > 0, "submesh has vertices");
            assert!(mesh.compute_aabb().is_some(), "static form yields an Aabb");
            let skinned = submesh_to_skinned_mesh(g);
            assert_eq!(
                skinned.count_vertices(),
                mesh.count_vertices(),
                "the skinned twin bakes the same geometry"
            );
        }
    }

    #[test]
    fn loads_a_wmo_model_through_the_pipeline() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Mesh>();
        register_asset_loaders(&mut app);

        // The Goldshire Inn: a root and its group files.
        let handle: Handle<WmoModel> = app
            .world()
            .resource::<AssetServer>()
            .load("mpq://World/wmo/Azeroth/Buildings/GoldshireInn/GoldshireInn.wmo");

        let mut info = None;
        for _ in 0..600 {
            app.update();
            if let Some(m) = app.world().resource::<Assets<WmoModel>>().get(&handle) {
                let geometries: Vec<_> = m.submeshes.iter().map(|s| s.geometry.clone()).collect();
                let textured = m.submeshes.iter().filter(|s| s.texture.is_some()).count();
                info = Some((geometries, textured));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (geometries, textured) =
            info.expect("the Goldshire Inn WMO should load via mpq:// + WmoModelLoader");
        assert!(
            !geometries.is_empty(),
            "the inn has render batches across its groups"
        );
        assert!(textured > 0, "WMO batches reference textures");

        for g in &geometries {
            let mesh = submesh_to_static_mesh(g);
            assert!(mesh.count_vertices() > 0, "group submesh has vertices");
            assert!(mesh.compute_aabb().is_some(), "static form yields an Aabb");
        }
    }

    #[test]
    fn loads_an_adt_terrain_tile_through_the_pipeline() {
        let data = benilla_formats::wow_data_or_skip!();
        let reader = benilla_formats::Chain::open(&data).expect("open chain");
        let mut url = None;
        'find: for tx in 28..36u32 {
            for ty in 46..52u32 {
                if reader.contains(&format!("World\\Maps\\Azeroth\\Azeroth_{tx}_{ty}.adt")) {
                    url = Some(format!("mpq://World/Maps/Azeroth/Azeroth_{tx}_{ty}.adt"));
                    break 'find;
                }
            }
        }
        let url = url.expect("an Azeroth ADT tile should exist near Elwynn");

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        register_mpq_source(&mut app, &data).expect("register mpq source");
        app.add_plugins(bevy::asset::AssetPlugin::default());
        app.init_asset::<Image>();
        app.init_asset::<Mesh>();
        register_asset_loaders(&mut app);

        let handle: Handle<AdtTile> = app.world().resource::<AssetServer>().load(url);
        let mut info = None;
        for _ in 0..2000 {
            app.update();
            if let Some(t) = app.world().resource::<Assets<AdtTile>>().get(&handle) {
                info = Some((
                    t.chunks
                        .iter()
                        .zip(&t.shading)
                        .map(|(c, s)| (c.clone(), *s))
                        .collect::<Vec<_>>(),
                    t.shading.len(),
                    t.layer_array.clone(),
                    t.alpha_array.clone(),
                    t.shadow_array.clone(),
                    t.doodads.len(),
                ));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (cells, n_shading, layer_h, alpha_h, shadow_h, n_doodads) =
            info.expect("the ADT tile should load via mpq:// + AdtLoader");

        // One mesh per drawn MCNK chunk, a 145-vertex 9×9 + 8×8 grid.
        assert_eq!(n_shading, cells.len(), "one ChunkShading per decoded chunk");
        let drawn: Vec<Mesh> = cells
            .iter()
            .filter_map(|(c, s)| chunk_to_mesh(c, s))
            .collect();
        assert!(
            (1..=256).contains(&drawn.len()),
            "a tile draws as its MCNK cells, got {} meshes",
            drawn.len()
        );
        for mesh in &drawn {
            assert_eq!(
                mesh.count_vertices(),
                145,
                "an MCNK cell is 9×9 + 8×8 vertices"
            );
            assert!(
                mesh.compute_aabb().is_some(),
                "a cell mesh must yield the Aabb the exterior cull fails open without"
            );
        }

        let images = app.world().resource::<Assets<Image>>();
        let layer = images.get(&layer_h).expect("layer array present");
        assert_eq!(
            layer.texture_descriptor.size.width, 256,
            "layer array packed at LAYER_TEX_SIZE"
        );
        assert!(
            layer.texture_descriptor.mip_level_count > 1,
            "layer array carries the authored mip chain"
        );
        assert!(images.get(&alpha_h).is_some(), "alpha array present");
        assert!(images.get(&shadow_h).is_some(), "shadow array present");
        // Some tiles have no placements, so the count is only printed.
        eprintln!(
            "ADT tile loaded: {} MCNK cells, {n_doodads} doodad placements",
            drawn.len()
        );
    }
}
