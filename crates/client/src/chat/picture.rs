//! Pictures in the agent's messages, which are files on this computer.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use bevy::asset::io::{
    AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, Reader, VecReader,
};
use bevy::prelude::*;

const SOURCE: &str = "chatpicture";

/// The most pixels every graphics card takes along a side. More would close the app.
const LARGEST: u32 = 8192;

/// The files the chat has shown. Only these load through the source, whose paths are their places
/// here, so that a Place can't name any other file.
static SHOWN: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

/// An `Image`'s `src` for a file, as it is now, and its width in pixels. `None` if it can't be shown.
pub fn open(path: &str) -> Option<(String, u32)> {
    let path = Path::new(path);
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "webp"].contains(&&*kind) {
        return None;
    }
    let (width, height) = image::image_dimensions(path).ok()?;
    if width.max(height) > LARGEST {
        return None;
    }
    let mut shown = SHOWN.write().unwrap();
    shown.push(path.into());
    Some((format!("{SOURCE}://{}.{kind}", shown.len() - 1), width))
}

/// Registers the source. Must run before `AssetPlugin`, so before `DefaultPlugins`.
pub fn register(app: &mut App) {
    app.register_asset_source(SOURCE, AssetSourceBuilder::new(|| Box::new(PictureReader)));
}

struct PictureReader;

impl AssetReader for PictureReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader>, AssetReaderError> {
        let at = path.file_stem().and_then(|at| at.to_str()?.parse().ok());
        let file = at.and_then(|at: usize| SHOWN.read().unwrap().get(at).cloned());
        let file = file.ok_or_else(|| AssetReaderError::NotFound(path.into()))?;
        Ok(Box::new(VecReader::new(std::fs::read(file)?)))
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.into()))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.into()))
    }

    async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}
