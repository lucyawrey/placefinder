use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

use bevy::asset::AssetEventSystems;
use bevy::asset::io::{
    AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, Reader, VecReader,
};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task};
use place::Base;
use place::fetch::FetchError;
use tokio::sync::oneshot;

use crate::unpack;

/// The internal asset source every Place file loads through; only Bevy sees it.
pub const SOURCE: &str = "placeload";

/// Each visit to a Place gets a number, and its asset paths start with it:
/// `placeload://3/scene.gltf` reads `scene.gltf` from Place 3's base.
#[derive(Resource, Clone, Default)]
pub struct Bases(Arc<RwLock<HashMap<u32, (Base, Files)>>>);

impl Bases {
    /// `files` are those read from it so far.
    pub fn insert(&self, number: u32, base: Base, files: Files) {
        self.0.write().unwrap().insert(number, (base, files));
    }

    /// Returns the files read from it.
    pub fn remove(&self, number: u32) -> Files {
        let removed = self.0.write().unwrap().remove(&number);
        removed.map(|(_, files)| files).unwrap_or_default()
    }

    /// Takes these files as they are now for the ones a Place was read from.
    pub fn update(&self, number: u32, files: Files) {
        if let Some((_, known)) = self.0.write().unwrap().get_mut(&number) {
            known.0.extend(files.0);
        }
    }

    /// The files of each Place that have changed since they were read, as they are now.
    pub fn changed(&self) -> HashMap<u32, Files> {
        let read: Vec<(u32, Files)> = (self.0.read().unwrap().iter())
            .map(|(&number, (_, files))| (number, files.clone()))
            .collect();
        let changed = read.into_iter().map(|(number, mut files)| {
            files.0.retain(|path, was| {
                let now = Saved::of(path);
                std::mem::replace(was, now) != now
            });
            (number, files)
        });
        changed.filter(|(_, files)| !files.0.is_empty()).collect()
    }
}

/// When a file was saved and its size. `None` if it isn't there.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Saved(Option<(SystemTime, u64)>);

impl Saved {
    fn of(path: &Path) -> Self {
        let file = std::fs::metadata(path).ok();
        Saved(file.and_then(|file| Some((file.modified().ok()?, file.len()))))
    }
}

/// Files of a Place in a folder, each as it was just before it was first read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files(HashMap<PathBuf, Saved>);

impl Files {
    /// Called before the file at `path` in `base` is read.
    pub fn note(&mut self, base: &Base, path: &str) {
        if let Base::Folder(folder) = base {
            let path = folder.join(path);
            self.0
                .entry(path)
                .or_insert_with_key(|path| Saved::of(path));
        }
    }
}

/// Registers the source. Must run before `AssetPlugin`, so before `DefaultPlugins`.
pub fn register(app: &mut App) {
    let bases = Bases::default();
    let reader_bases = bases.clone();
    app.insert_resource(bases)
        .register_asset_source(
            SOURCE,
            AssetSourceBuilder::new(move || Box::new(PlaceReader(reader_bases.clone()))),
        )
        .add_systems(PostUpdate, blank_odd_sizes.after(AssetEventSystems));
}

/// A texture in blocks of pixels, such as KTX2, closes the app when it reaches the graphics card
/// if its size isn't a whole number of blocks.
fn blank_odd_sizes(
    mut changed: MessageReader<AssetEvent<Image>>,
    mut images: ResMut<Assets<Image>>,
) {
    for event in changed.read() {
        let AssetEvent::Added { id } = event else {
            continue;
        };
        let odd = images.get(*id).is_some_and(|image| {
            let (width, height) = image.texture_descriptor.format.block_dimensions();
            !image.width().is_multiple_of(width) || !image.height().is_multiple_of(height)
        });
        if odd {
            warn!("a texture's size isn't a multiple of 4, so it's blank");
            let _ = images.insert(*id, Image::default());
        }
    }
}

/// Runs `work`, which can wait on a server, on a thread of its own. On a pool's threads, a few slow
/// servers would hold up everything else that loads.
pub fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    let (send, done) = oneshot::channel();
    std::thread::spawn(move || _ = send.send(work()));
    AsyncComputeTaskPool::get().spawn(async { done.await.expect("the work doesn't panic") })
}

#[derive(Clone)]
struct PlaceReader(Bases);

fn failed(error: String) -> AssetReaderError {
    AssetReaderError::Io(Arc::new(std::io::Error::other(error)))
}

impl PlaceReader {
    fn fetch(&self, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
        let not_found = || AssetReaderError::NotFound(path.to_path_buf());
        let mut parts = path.components().map(|c| c.as_os_str().to_str());
        let number: u32 = parts
            .next()
            .flatten()
            .and_then(|n| n.parse().ok())
            .ok_or_else(not_found)?;
        let rest = parts
            .collect::<Option<Vec<_>>>()
            .ok_or_else(not_found)?
            .join("/");
        let base = (self.0.0.read().unwrap().get(&number))
            .map(|(base, _)| base.clone())
            .ok_or_else(not_found)?;
        let fetch = |path: &str| {
            if let Some((_, files)) = self.0.0.write().unwrap().get_mut(&number) {
                files.note(&base, path);
            }
            base.fetch(path)
        };
        let file = fetch(&rest).map_err(|e| match e {
            FetchError::NotFound(_) | FetchError::OutsidePlace(_) => not_found(),
            FetchError::Failed(e) => failed(e),
        })?;
        let name = rest.to_ascii_lowercase();
        if !name.ends_with(".glb") && !name.ends_with(".gltf") {
            return Ok(file);
        }
        let folder = rest.rfind('/').map_or("", |slash| &rest[..=slash]);
        let beside = |name: &str| {
            let file = fetch(&format!("{folder}{name}"));
            file.map_err(|e| e.to_string().into())
        };
        // The glTF package panics on some damaged files. Bevy catches that in its loader, not here.
        catch_unwind(AssertUnwindSafe(|| unpack::unpack(file, beside)))
            .unwrap_or_else(|_| Err("damaged glTF file".into()))
            .map_err(|e| failed(e.to_string()))
    }
}

impl AssetReader for PlaceReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader>, AssetReaderError> {
        let (reader, path) = (self.clone(), path.to_path_buf());
        let file = apart(move || reader.fetch(&path)).await?;
        Ok(Box::new(VecReader::new(file)))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.to_path_buf()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        Err(AssetReaderError::NotFound(PathBuf::from(path)))
    }

    async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use bevy::render::render_resource::TextureFormat;

    use super::*;

    fn load(folder: &str, scene: &str) -> Result<Vec<u8>, AssetReaderError> {
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(folder.join("models")).unwrap();
        std::fs::write(folder.join("models/a (mesh).bin"), b"some data...").unwrap();
        std::fs::write(folder.join("models/Scene.GLTF"), scene).unwrap();
        let bases = Bases::default();
        bases.insert(3, Base::Folder(folder), Files::default());
        PlaceReader(bases).fetch(Path::new("3/models/Scene.GLTF"))
    }

    #[test]
    fn a_compressed_scene_finds_the_buffer_beside_it() {
        let scene = r#"{
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_mesh_quantization"],
            "buffers": [{ "byteLength": 12, "uri": "a%20%28mesh%29.bin" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 12 }]
        }"#;
        let file = load("placefinder-compressed-scene", scene);
        assert!(file.unwrap().ends_with(b"some data..."));
    }

    /// The items are longer than the steps between them, which the glTF package panics on.
    #[test]
    fn a_damaged_scene_is_an_error() {
        let scene = r#"{
            "asset": { "version": "2.0" },
            "extensionsUsed": ["KHR_mesh_quantization"],
            "buffers": [{ "byteLength": 12, "uri": "a%20%28mesh%29.bin" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 12, "byteStride": 4 }],
            "accessors": [{
                "bufferView": 0, "componentType": 5122, "count": 2, "type": "VEC3",
                "min": [0, 0, 0], "max": [0, 0, 0]
            }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
        }"#;
        assert!(load("placefinder-damaged-scene", scene).is_err());
    }

    #[test]
    fn a_texture_with_part_of_a_block_is_blanked() {
        let mut app = App::new();
        register(&mut app);
        app.add_plugins(AssetPlugin::default())
            .init_asset::<Image>();
        let mut image = Image::default();
        image.texture_descriptor.format = TextureFormat::Bc7RgbaUnorm;
        image.texture_descriptor.size.width = 6;
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(image);
        app.update();
        let image = app.world().resource::<Assets<Image>>().get(&image).unwrap();
        assert!(!image.is_compressed());
    }
}
