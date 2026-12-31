//! Rewrites glTF files that use extensions Bevy's loader refuses, such as compressed meshes, into
//! a plain `.glb` that it reads.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use base64::Engine;
use bevy::math::{Affine2, Vec2};
use meshopt::ffi;
use rmcp::serde_json::{self, Value, json};
use serde::Deserialize;
use serde::de::DeserializeOwned;

/// The most a file may unpack to, so a small one can't fill the memory.
const MAX_UNPACKED: usize = 1 << 30;

const MESHOPT: [&str; 2] = ["EXT_meshopt_compression", "KHR_meshopt_compression"];
const QUANTIZATION: &str = "KHR_mesh_quantization";
const BASISU: &str = "KHR_texture_basisu";
const WEBP: &str = "EXT_texture_webp";
const TRANSFORM: &str = "KHR_texture_transform";

type Result<T, E = String> = std::result::Result<T, E>;

/// Returns a file that uses none of the extensions as it is. `fetch` reads a file beside it.
pub fn unpack(file: Vec<u8>, fetch: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let Some((json, bin)) = split(&file) else {
        return Ok(file);
    };
    let Ok(json) = serde_json::from_slice::<Value>(json) else {
        return Ok(file);
    };
    let packed = list(&json, "extensionsUsed").iter().any(handled);
    if !packed && !list(&json, "images").iter().any(holds_ktx2) {
        return Ok(file);
    }
    let mut scene = Scene {
        json,
        data: Vec::new(),
    };
    scene.unpack_views(bin, &fetch)?;
    if !packed {
        scene.check_textures(&fetch)?;
        return Ok(file);
    }
    scene.check_indices()?;
    scene.use_float_vertices()?;
    scene.apply_texture_transforms()?;
    scene.use_plain_textures(&fetch);
    scene.check_textures(&fetch)?;
    scene.into_glb()
}

/// Why the graphics card can't take a KTX2 texture, if it can't. Bevy finds out only when it's
/// too late to fail the load.
pub fn check_ktx2(image: &[u8]) -> Result<()> {
    let field = |at: usize| {
        let bytes = image.get(at..at + 4).ok_or("cut-off KTX2 texture")?;
        Ok::<_, String>(u32::from_le_bytes(bytes.try_into().unwrap()))
    };
    let (format, width, height, supercompression) =
        (field(12)?, field(20)?, field(24)?, field(44)?);
    if supercompression == 1 {
        return Err("ETC1S KTX2 textures aren't supported, only UASTC".into());
    }
    // Vulkan's numbers for formats in blocks of pixels start at 131, and 0 is UASTC's.
    let blocks = format == 0 || format >= 131;
    if blocks && !(width.is_multiple_of(4) && height.is_multiple_of(4)) {
        return Err(format!(
            "KTX2 texture is {width} by {height}, not multiples of 4"
        ));
    }
    Ok(())
}

/// The JSON of a `.gltf` or `.glb` file, and the data in a `.glb`.
fn split(file: &[u8]) -> Option<(&[u8], &[u8])> {
    if !file.starts_with(b"glTF") {
        return Some((file, &[]));
    }
    let chunk = |at: usize| {
        let length = u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?) as usize;
        file.get(at + 8..)?.get(..length)
    };
    let json = chunk(12)?;
    Some((json, chunk(20 + json.len()).unwrap_or_default()))
}

fn handled(extension: &Value) -> bool {
    extension
        .as_str()
        .is_some_and(|name| MESHOPT.contains(&name) || [QUANTIZATION, BASISU, WEBP].contains(&name))
}

/// Whether an image is a KTX2 texture inside the glTF file.
fn holds_ktx2(image: &Value) -> bool {
    let labelled = image["mimeType"] == "image/ktx2";
    match image["uri"].as_str() {
        Some(uri) => uri.starts_with("data:") && (labelled || uri.starts_with("data:image/ktx2")),
        None => labelled,
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Compressed {
    #[serde(flatten)]
    view: View,
    count: usize,
    mode: Mode,
    #[serde(default)]
    filter: Filter,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Mode {
    Attributes,
    Triangles,
    Indices,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Filter {
    #[default]
    None,
    Octahedral,
    Quaternion,
    Exponential,
    Color,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    #[serde(flatten)]
    values: Option<Values>,
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    normalized: bool,
    sparse: Option<Sparse>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Values {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: usize,
}

#[derive(Deserialize)]
struct Sparse {
    count: usize,
    indices: SparseIndices,
    values: Values,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SparseIndices {
    #[serde(flatten)]
    values: Values,
    component_type: u32,
}

impl Accessor {
    fn width(&self) -> Result<usize> {
        Ok(match self.kind.as_str() {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            kind => return Err(format!("{kind} vertices")),
        })
    }
}

struct Scene {
    json: Value,
    /// Every buffer view's contents, each starting at a multiple of 4.
    data: Vec<u8>,
}

impl Scene {
    /// Gathers the buffer views in `data`, with the compressed ones unpacked.
    fn unpack_views(&mut self, bin: &[u8], fetch: &impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
        // Read when a view first needs one: a compressed file can name a buffer that has no data.
        let mut buffers: HashMap<usize, Cow<[u8]>> = HashMap::new();
        for index in 0..list(&self.json, "bufferViews").len() {
            let json = &self.json["bufferViews"][index];
            let extension = MESHOPT.iter().find_map(|name| json["extensions"].get(name));
            let compressed: Option<Compressed> = extension.map(read).transpose()?;
            let view = match &compressed {
                Some(compressed) => compressed.view,
                None => read(json)?,
            };
            let buffer = match buffers.entry(view.buffer) {
                Entry::Occupied(buffer) => buffer.into_mut(),
                Entry::Vacant(empty) => {
                    let buffer = &self.json["buffers"][view.buffer];
                    empty.insert(match buffer["uri"].as_str() {
                        Some(uri) => read_uri(uri, fetch)?.into(),
                        None if view.buffer == 0 => bin.into(),
                        None => return Err(format!("buffer {} has no data", view.buffer)),
                    })
                }
            };
            let bytes = buffer
                .get(view.byte_offset..)
                .and_then(|bytes| bytes.get(..view.byte_length))
                .ok_or_else(|| format!("buffer view {index} is past its buffer's end"))?;
            let (offset, length) = match compressed {
                Some(compressed) => self.decompress(&compressed, bytes)?,
                None => (self.append(bytes)?, bytes.len()),
            };
            let view = &mut self.json["bufferViews"][index];
            view["buffer"] = json!(0);
            view["byteOffset"] = json!(offset);
            view["byteLength"] = json!(length);
            remove_extensions(view, &MESHOPT);
        }
        Ok(())
    }

    fn decompress(&mut self, compressed: &Compressed, bytes: &[u8]) -> Result<(usize, usize)> {
        let &Compressed {
            view,
            count,
            mode,
            filter,
        } = compressed;
        let stride = view.byte_stride.ok_or("compressed view without a stride")?;
        // The decoders rely on these.
        let mode_fits = match mode {
            Mode::Attributes => stride.is_multiple_of(4) && (4..=256).contains(&stride),
            Mode::Triangles => matches!(stride, 2 | 4) && count.is_multiple_of(3),
            Mode::Indices => matches!(stride, 2 | 4),
        };
        let filter_fits = match filter {
            Filter::None | Filter::Exponential => true,
            Filter::Octahedral | Filter::Color => matches!(stride, 4 | 8),
            Filter::Quaternion => stride == 8,
        } && (filter == Filter::None || mode == Mode::Attributes);
        if !mode_fits || !filter_fits {
            return Err(format!("compressed view with a stride of {stride}"));
        }
        let length = self.room_for(count, stride)?;
        // As `u32`s, since the filters write 4 bytes at a time.
        let mut out = vec![0u32; length.div_ceil(4)];
        let to = out.as_mut_ptr().cast();
        let (from, size) = (bytes.as_ptr(), bytes.len());
        // Safety: `out` holds `count * stride` bytes, and the decoders check what they read.
        let out = unsafe {
            let failed = match mode {
                Mode::Attributes => ffi::meshopt_decodeVertexBuffer(to, count, stride, from, size),
                Mode::Triangles => ffi::meshopt_decodeIndexBuffer(to, count, stride, from, size),
                Mode::Indices => ffi::meshopt_decodeIndexSequence(to, count, stride, from, size),
            };
            if failed != 0 {
                return Err("damaged compressed data".into());
            }
            match filter {
                Filter::None => {}
                Filter::Octahedral => ffi::meshopt_decodeFilterOct(to, count, stride),
                Filter::Quaternion => ffi::meshopt_decodeFilterQuat(to, count, stride),
                Filter::Exponential => ffi::meshopt_decodeFilterExp(to, count, stride),
                Filter::Color => ffi::meshopt_decodeFilterColor(to, count, stride),
            }
            std::slice::from_raw_parts(out.as_ptr().cast(), length)
        };
        Ok((self.append(out)?, length))
    }

    /// The decoder can turn damaged data into indices of vertices that don't exist.
    fn check_indices(&self) -> Result<()> {
        for primitive in primitives(&self.json) {
            let (Some(indices), Some(positions)) = (
                primitive.get("indices"),
                primitive["attributes"].get("POSITION"),
            ) else {
                continue;
            };
            let accessor = self.accessor(indices)?;
            let vertices = self.accessor(positions)?.count;
            if let Some(values) = &accessor.values {
                let indices = self.integers(values, accessor.component_type, accessor.count)?;
                if indices.into_iter().any(|index| index >= vertices) {
                    return Err("an index is past the last vertex".into());
                }
            }
        }
        Ok(())
    }

    /// Bevy and the collision world take only 32-bit floats.
    fn use_float_vertices(&mut self) -> Result<()> {
        let mut quantized = Vec::new();
        for primitive in primitives(&self.json) {
            let targets = list(primitive, "targets").iter();
            for attributes in targets.chain(primitive.get("attributes")) {
                for (name, index) in attributes.as_object().into_iter().flatten() {
                    let shape = matches!(name.as_str(), "POSITION" | "NORMAL" | "TANGENT");
                    if (shape || name.starts_with("TEXCOORD_"))
                        && self.accessor(index)?.component_type != 5126
                    {
                        quantized.push(index.clone());
                    }
                }
            }
        }
        for index in quantized {
            // Shared by another primitive, and already done.
            if self.accessor(&index)?.component_type != 5126 {
                let floats = self.floats(&index)?;
                let accessor = self.float_accessor(&index, &floats)?;
                self.json["accessors"][position(&index)?] = accessor;
            }
        }
        Ok(())
    }

    /// Moves texture transforms into the texture coordinates. Packed coordinates need theirs to
    /// be right at all, and Bevy applies only the base color texture's.
    fn apply_texture_transforms(&mut self) -> Result<()> {
        let mut materials = Vec::new();
        let json = self.json.get_mut("materials").and_then(Value::as_array_mut);
        for material in json.into_iter().flatten() {
            // By texture coordinate set. A set can only be moved once, so the base color texture
            // decides, as it does in Bevy, or else the first texture. The rest keep theirs.
            let mut transforms: HashMap<u64, Affine2> = HashMap::new();
            if let Some(info) = material.pointer_mut("/pbrMetallicRoughness/baseColorTexture") {
                transforms.extend([texture_transform(info)]);
            }
            texture_infos(material, &mut |info| {
                let (set, transform) = texture_transform(info);
                if *transforms.entry(set).or_insert(transform) == transform {
                    remove_extensions(info, &[TRANSFORM]);
                }
            });
            transforms.retain(|_, transform| *transform != Affine2::IDENTITY);
            materials.push(transforms);
        }

        let mut moved: HashMap<(usize, [u32; 6]), Value> = HashMap::new();
        for mesh in 0..list(&self.json, "meshes").len() {
            for primitive in 0..list(&self.json["meshes"][mesh], "primitives").len() {
                let at = |json: &Value| json["meshes"][mesh]["primitives"][primitive].clone();
                let material = at(&self.json)["material"].as_u64();
                let Some(transforms) = material.and_then(|i| materials.get(i as usize)) else {
                    continue;
                };
                for (set, transform) in transforms {
                    let name = format!("TEXCOORD_{set}");
                    let Some(index) = at(&self.json)["attributes"].get(&name).cloned() else {
                        continue;
                    };
                    let key = (
                        position(&index)?,
                        transform.to_cols_array().map(f32::to_bits),
                    );
                    let index = match moved.get(&key) {
                        Some(index) => index.clone(),
                        None => {
                            let index = self.move_coordinates(&index, transform)?;
                            moved.insert(key, index.clone());
                            index
                        }
                    };
                    self.json["meshes"][mesh]["primitives"][primitive]["attributes"][&name] = index;
                }
            }
        }
        Ok(())
    }

    /// A copy of an accessor with a texture transform applied.
    fn move_coordinates(&mut self, index: &Value, transform: &Affine2) -> Result<Value> {
        let mut floats = self.floats(index)?;
        for point in floats.as_chunks_mut::<2>().0 {
            *point = transform.transform_point2(Vec2::from_array(*point)).into();
        }
        let accessor = self.float_accessor(index, &floats)?;
        let accessors = self.json["accessors"].as_array_mut().unwrap();
        accessors.push(accessor);
        Ok(json!(accessors.len() - 1))
    }

    /// Points textures at their KTX2 or WebP image. Bevy reads both, but not the extensions that
    /// name them.
    fn use_plain_textures(&mut self, fetch: &impl Fn(&str) -> Result<Vec<u8>>) {
        for index in 0..list(&self.json, "textures").len() {
            let texture = &self.json["textures"][index];
            let source = |name| texture["extensions"][name].get("source");
            let other = source(WEBP).or(texture.get("source"));
            let ktx2 = source(BASISU)
                .filter(|ktx2| other.is_none() || self.check_image(ktx2, fetch).is_ok());
            let chosen = ktx2.or(other).cloned();
            let texture = &mut self.json["textures"][index];
            if let Some(chosen) = chosen {
                texture["source"] = chosen;
            }
            remove_extensions(texture, &[BASISU, WEBP]);
        }
    }

    /// Images in their own files are checked when they're read.
    fn check_textures(&self, fetch: &impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
        for texture in list(&self.json, "textures") {
            if let Some(source) = texture.get("source")
                && holds_ktx2(&self.json["images"][position(source)?])
            {
                self.check_image(source, fetch)?;
            }
        }
        Ok(())
    }

    fn check_image(&self, index: &Value, fetch: &impl Fn(&str) -> Result<Vec<u8>>) -> Result<()> {
        let image = &self.json["images"][position(index)?];
        match image["uri"].as_str() {
            Some(uri) => check_ktx2(&read_uri(uri, fetch)?),
            None => check_ktx2(self.view(&image["bufferView"])?.0),
        }
    }

    fn into_glb(mut self) -> Result<Vec<u8>> {
        let root = self.json.as_object_mut().unwrap();
        for key in ["extensionsUsed", "extensionsRequired"] {
            if let Some(Value::Array(names)) = root.get_mut(key) {
                names.retain(|name| !handled(name));
                if names.is_empty() {
                    root.remove(key);
                }
            }
        }
        root.insert(
            "buffers".into(),
            json!([{ "byteLength": self.data.len().max(1) }]),
        );
        let mut json = self.json.to_string().into_bytes();
        json.resize(json.len().next_multiple_of(4), b' ');
        self.data.resize(self.data.len().max(4), 0);
        let length = |bytes: &[u8]| (bytes.len() as u32).to_le_bytes();
        let total = (28 + json.len() + self.data.len()) as u32;
        Ok([
            b"glTF".as_slice(),
            &2u32.to_le_bytes(),
            &total.to_le_bytes(),
            &length(&json),
            b"JSON",
            &json,
            &length(&self.data),
            b"BIN\0",
            &self.data,
        ]
        .concat())
    }

    /// How many bytes `count` items take, if there's room left for them.
    fn room_for(&self, count: usize, size: usize) -> Result<usize> {
        count
            .checked_mul(size)
            .filter(|bytes| *bytes <= MAX_UNPACKED - self.data.len())
            .ok_or_else(|| "the file unpacks to over 1 GB".into())
    }

    fn append(&mut self, bytes: &[u8]) -> Result<usize> {
        self.room_for(bytes.len(), 1)?;
        let offset = self.data.len();
        self.data.extend(bytes);
        self.data.resize(self.data.len().next_multiple_of(4), 0);
        Ok(offset)
    }

    fn view(&self, index: &Value) -> Result<(&[u8], Option<usize>)> {
        let view: View = read(&self.json["bufferViews"][position(index)?])?;
        Ok((
            &self.data[view.byte_offset..][..view.byte_length],
            view.byte_stride,
        ))
    }

    fn accessor(&self, index: &Value) -> Result<Accessor> {
        read(&self.json["accessors"][position(index)?])
    }

    /// The bytes of each of an accessor's items, `size` long.
    fn items(
        &self,
        values: &Values,
        size: usize,
        count: usize,
    ) -> Result<impl Iterator<Item = &[u8]>> {
        let (bytes, stride) = self.view(&json!(values.buffer_view))?;
        let stride = stride.unwrap_or(size);
        let bytes = bytes.get(values.byte_offset..).unwrap_or_default();
        let end = count
            .saturating_sub(1)
            .checked_mul(stride)
            .and_then(|start| start.checked_add(size));
        if stride < size || count > 0 && end.is_none_or(|end| end > bytes.len()) {
            return Err("an accessor is past its buffer view's end".into());
        }
        Ok(bytes
            .chunks(stride)
            .take(count)
            .map(move |item| &item[..size]))
    }

    fn integers(&self, values: &Values, component: u32, count: usize) -> Result<Vec<usize>> {
        let items = self.items(values, component_size(component)?, count)?;
        Ok(items
            .map(|item| item.iter().rev().fold(0, |n, byte| n << 8 | *byte as usize))
            .collect())
    }

    /// An accessor's numbers as the quantization extension reads them.
    fn floats(&self, index: &Value) -> Result<Vec<f32>> {
        let accessor = self.accessor(index)?;
        let (width, component) = (accessor.width()?, accessor.component_type);
        let size = component_size(component)?;
        let decode = |items: &mut dyn Iterator<Item = &[u8]>| -> Vec<f32> {
            items
                .flat_map(|item| item.chunks(size))
                .map(|bytes| float(bytes, component, accessor.normalized))
                .collect()
        };
        self.room_for(accessor.count, width * 4)?;
        let mut floats = match &accessor.values {
            Some(values) => decode(&mut self.items(values, width * size, accessor.count)?),
            None => vec![0.0; accessor.count * width],
        };
        if let Some(sparse) = &accessor.sparse {
            let changed = decode(&mut self.items(&sparse.values, width * size, sparse.count)?);
            let indices = &sparse.indices;
            let indices = self.integers(&indices.values, indices.component_type, sparse.count)?;
            for (index, changed) in indices.into_iter().zip(changed.chunks(width)) {
                let floats = floats.chunks_mut(width).nth(index);
                floats
                    .ok_or("a sparse index is past the last vertex")?
                    .copy_from_slice(changed);
            }
        }
        Ok(floats)
    }

    /// The same accessor with other numbers.
    fn float_accessor(&mut self, index: &Value, floats: &[f32]) -> Result<Value> {
        let width = self.accessor(index)?.width()?;
        let bytes: Vec<u8> = floats.iter().flat_map(|n| n.to_le_bytes()).collect();
        let offset = self.append(&bytes)?;
        let views = self.json["bufferViews"]
            .as_array_mut()
            .ok_or("no buffer views")?;
        views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": bytes.len() }));
        let view = views.len() - 1;
        let bound = |start: f32, pick: fn(f32, f32) -> f32| -> Vec<f32> {
            let column = |i| floats.iter().skip(i).step_by(width).copied();
            (0..width).map(|i| column(i).fold(start, pick)).collect()
        };
        let mut accessor = json!({
            "bufferView": view,
            "componentType": 5126,
            "count": floats.len() / width,
            "type": self.json["accessors"][position(index)?]["type"],
        });
        if !floats.is_empty() {
            accessor["min"] = json!(bound(f32::INFINITY, f32::min));
            accessor["max"] = json!(bound(f32::NEG_INFINITY, f32::max));
        }
        Ok(accessor)
    }
}

fn component_size(component: u32) -> Result<usize> {
    Ok(match component {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err(format!("unknown component type {component}")),
    })
}

fn float(bytes: &[u8], component: u32, normalized: bool) -> f32 {
    let (number, largest) = match (component, bytes) {
        (5120, &[a]) => (a as i8 as f32, i8::MAX as f32),
        (5121, &[a]) => (a as f32, u8::MAX as f32),
        (5122, &[a, b]) => (i16::from_le_bytes([a, b]) as f32, i16::MAX as f32),
        (5123, &[a, b]) => (u16::from_le_bytes([a, b]) as f32, u16::MAX as f32),
        (5125, &[a, b, c, d]) => (u32::from_le_bytes([a, b, c, d]) as f32, u32::MAX as f32),
        (_, &[a, b, c, d]) => return f32::from_le_bytes([a, b, c, d]),
        _ => unreachable!("sizes come from `component_size`"),
    };
    if normalized {
        (number / largest).max(-1.0)
    } else {
        number
    }
}

/// A file named in a glTF file, which can also be written into the name itself.
fn read_uri(uri: &str, fetch: &impl Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    if let Some((_, data)) = uri
        .strip_prefix("data:")
        .and_then(|d| d.split_once(";base64,"))
    {
        let engine = base64::engine::general_purpose::STANDARD;
        return engine.decode(data).map_err(|e| e.to_string());
    }
    let mut path = Vec::new();
    let mut rest = uri.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let hex = after.get(..2).filter(|_| byte == b'%');
        let escaped = hex
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        path.push(escaped.unwrap_or(byte));
        rest = if escaped.is_some() {
            &after[2..]
        } else {
            after
        };
    }
    fetch(&String::from_utf8(path).map_err(|e| e.to_string())?)
}

fn read<T: DeserializeOwned>(json: &Value) -> Result<T> {
    T::deserialize(json).map_err(|e| e.to_string())
}

fn position(index: &Value) -> Result<usize> {
    read(index)
}

fn list<'a>(json: &'a Value, key: &str) -> &'a [Value] {
    json[key].as_array().map_or(&[], Vec::as_slice)
}

fn primitives(json: &Value) -> impl Iterator<Item = &Value> {
    list(json, "meshes")
        .iter()
        .flat_map(|mesh| list(mesh, "primitives"))
}

fn remove_extensions(json: &mut Value, names: &[&str]) {
    let Some(object) = json.as_object_mut() else {
        return;
    };
    if let Some(Value::Object(extensions)) = object.get_mut("extensions") {
        extensions.retain(|name, _| !names.contains(&name.as_str()));
        if extensions.is_empty() {
            object.remove("extensions");
        }
    }
}

/// Calls `f` with each place a material uses a texture, its extensions' included.
fn texture_infos(json: &mut Value, f: &mut impl FnMut(&mut Value)) {
    for (key, value) in json.as_object_mut().into_iter().flatten() {
        if key.ends_with("Texture") && value.get("index").is_some() {
            f(value);
        } else {
            texture_infos(value, f);
        }
    }
}

/// The texture coordinate set a texture uses, and the transform for it. The transform can name
/// another set, which Bevy doesn't look for, so that moves to where it does.
fn texture_transform(info: &mut Value) -> (u64, Affine2) {
    let transform = info["extensions"][TRANSFORM].clone();
    if let Some(set) = transform.get("texCoord") {
        info["texCoord"] = set.clone();
        info["extensions"][TRANSFORM]
            .as_object_mut()
            .unwrap()
            .remove("texCoord");
    }
    let pair = |key, or| read::<[f32; 2]>(&transform[key]).map_or(or, Vec2::from_array);
    let rotation = transform["rotation"].as_f64().unwrap_or_default() as f32;
    let transform = Affine2::from_scale_angle_translation(
        pair("scale", Vec2::ONE),
        -rotation,
        pair("offset", Vec2::ZERO),
    );
    (info["texCoord"].as_u64().unwrap_or_default(), transform)
}

#[cfg(test)]
mod tests {
    use meshopt::EncodeExpMode;

    use super::*;

    const POINTS: [[f32; 4]; 3] = [
        [0.0, 0.6, 0.8, 1.0],
        [1.0, 0.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
    ];

    /// A `.gltf` with each buffer written into it. Views that name no buffer get their own.
    fn gltf(mut json: Value, buffers: &[Vec<u8>]) -> Vec<u8> {
        json["extensionsUsed"] = json!([MESHOPT[0], QUANTIZATION, BASISU, WEBP, TRANSFORM]);
        json["buffers"] = buffers
            .iter()
            .map(|bytes| {
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                json!({ "byteLength": bytes.len(), "uri": format!("data:;base64,{data}") })
            })
            .collect();
        json.to_string().into_bytes()
    }

    fn view(buffer: usize, length: usize) -> Value {
        json!({ "buffer": buffer, "byteLength": length })
    }

    fn compressed(buffer: usize, length: usize, stride: usize, count: usize, mode: &str) -> Value {
        let extension = json!({
            "buffer": buffer, "byteLength": length, "byteStride": stride, "count": count, "mode": mode,
        });
        json!({ "buffer": 9, "byteLength": 1, "extensions": { MESHOPT[0]: extension } })
    }

    fn unpacked(file: Vec<u8>) -> Result<Scene> {
        let file = unpack(file, |name| Err(format!("asked for {name}")))?;
        let (json, data) = split(&file).unwrap();
        Ok(Scene {
            json: serde_json::from_slice(json).unwrap(),
            data: data.into(),
        })
    }

    /// The numbers left after one compressed view of three points, with a filter.
    fn filtered(filter: &str, component: u32, stride: usize, bytes: Vec<u8>) -> Vec<f32> {
        let mut view = compressed(0, bytes.len(), stride, 3, "ATTRIBUTES");
        view["extensions"][MESHOPT[0]]["filter"] = json!(filter);
        let accessor = json!({
            "bufferView": 0, "componentType": component, "count": 3, "type": "VEC4",
            "normalized": component != 5126,
        });
        let file = gltf(
            json!({ "bufferViews": [view], "accessors": [accessor] }),
            &[bytes],
        );
        unpacked(file).unwrap().floats(&json!(0)).unwrap()
    }

    fn assert_close(numbers: &[f32], expected: &[f32]) {
        assert_eq!(numbers.len(), expected.len());
        for (a, b) in numbers.iter().zip(expected) {
            assert!((a - b).abs() < 0.01, "{numbers:?} isn't {expected:?}");
        }
    }

    #[test]
    fn unpacks_every_mode() {
        let points = meshopt::encode_vertex_buffer(&POINTS).unwrap();
        let triangles = meshopt::encode_index_buffer(&[0, 1, 2, 2, 1, 0], 3).unwrap();
        let strip = meshopt::encode_index_sequence(&[2, 1, 0, 0], 3).unwrap();
        let indices = |view, count| json!({ "bufferView": view, "componentType": 5123, "count": count, "type": "SCALAR" });
        let json = json!({
            "bufferViews": [
                compressed(0, points.len(), 16, 3, "ATTRIBUTES"),
                compressed(1, triangles.len(), 2, 6, "TRIANGLES"),
                compressed(2, strip.len(), 2, 4, "INDICES"),
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC4" },
                indices(1, 6),
                indices(2, 4),
            ],
        });
        let scene = unpacked(gltf(json, &[points, triangles, strip])).unwrap();
        assert_eq!(scene.floats(&json!(0)).unwrap(), POINTS.as_flattened());
        // The codec can start a triangle at another of its corners.
        let mut triangles = scene.floats(&json!(1)).unwrap();
        triangles[..3].sort_by(f32::total_cmp);
        assert_eq!(triangles[..3], [0.0, 1.0, 2.0]);
        assert_eq!(scene.floats(&json!(2)).unwrap(), [2.0, 1.0, 0.0, 0.0]);
        assert_eq!(scene.json["extensionsUsed"], json!([TRANSFORM]));
    }

    #[test]
    fn unpacks_every_filter() {
        let points = meshopt::encode_filter_oct::<i8>(&POINTS, 8);
        let points = meshopt::encode_vertex_buffer(&points).unwrap();
        assert_close(
            &filtered("OCTAHEDRAL", 5120, 4, points),
            POINTS.as_flattened(),
        );

        let turns = [
            [0.0, 0.6, 0.0, 0.8],
            [0.0, 0.0, 0.0, 1.0],
            [0.6, 0.0, 0.0, 0.8],
        ];
        let encoded = meshopt::encode_vertex_buffer(&meshopt::encode_filter_quat(&turns, 16));
        assert_close(
            &filtered("QUATERNION", 5122, 8, encoded.unwrap()),
            turns.as_flattened(),
        );

        let encoded = meshopt::encode_filter_exp(&POINTS, 15, EncodeExpMode::Separate);
        let encoded = meshopt::encode_vertex_buffer(&encoded).unwrap();
        assert_close(
            &filtered("EXPONENTIAL", 5126, 16, encoded),
            POINTS.as_flattened(),
        );

        let colors = [
            [1.0, 0.5, 0.0, 1.0],
            [0.2, 0.2, 0.9, 0.5],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let encoded = meshopt::encode_filter_color::<u16>(&colors, 16);
        let encoded = meshopt::encode_vertex_buffer(&encoded).unwrap();
        assert_close(&filtered("COLOR", 5123, 8, encoded), colors.as_flattened());
    }

    #[test]
    fn quantized_vertices_become_floats_with_the_same_values() {
        let positions = [[-300i16, 5, 40, 0], [20, 60, -7, 0]];
        let normals = [[-128i8, 0, 127, 0], [0, 127, 0, 0]];
        let json = json!({
            "bufferViews": [
                { "buffer": 0, "byteLength": 16, "byteStride": 8 },
                { "buffer": 1, "byteLength": 8, "byteStride": 4 },
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5122, "count": 2, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5120, "count": 2, "type": "VEC3", "normalized": true },
            ],
            "meshes": [{ "primitives": [
                { "attributes": { "POSITION": 0, "NORMAL": 1 }, "targets": [{ "POSITION": 0 }] },
            ] }],
        });
        let positions = positions
            .as_flattened()
            .iter()
            .flat_map(|n| n.to_le_bytes());
        let normals = normals.as_flattened().iter().map(|n| *n as u8);
        let scene = unpacked(gltf(json, &[positions.collect(), normals.collect()])).unwrap();
        assert_eq!(
            scene.floats(&json!(0)).unwrap(),
            [-300.0, 5.0, 40.0, 20.0, 60.0, -7.0]
        );
        assert_eq!(
            scene.floats(&json!(1)).unwrap(),
            [-1.0, 0.0, 1.0, 0.0, 1.0, 0.0]
        );
        let accessor = &scene.json["accessors"][0];
        assert_eq!(accessor["componentType"], 5126);
        assert_eq!(accessor["min"], json!([-300.0, 5.0, -7.0]));
        assert_eq!(accessor["max"], json!([20.0, 60.0, 40.0]));
    }

    #[test]
    fn a_shared_texture_transform_moves_into_the_coordinates() {
        let transform =
            |scale: f32| json!({ TRANSFORM: { "scale": [scale, scale], "offset": [0.5, 0.0] } });
        let json = json!({
            "bufferViews": [view(0, 8)],
            "accessors": [
                { "bufferView": 0, "componentType": 5123, "count": 2, "type": "VEC2", "normalized": true },
            ],
            "materials": [
                {
                    "emissiveTexture": { "index": 0, "extensions": transform(2.0) },
                    "normalTexture": { "index": 0, "extensions": transform(2.0) },
                    "occlusionTexture": { "index": 0, "extensions": transform(3.0) },
                },
                { "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } },
            ],
            "meshes": [{ "primitives": [
                { "attributes": { "TEXCOORD_0": 0 }, "material": 0 },
                { "attributes": { "TEXCOORD_0": 0 }, "material": 1 },
            ] }],
        });
        let points = [0u16, 0, u16::MAX, u16::MAX];
        let points = points.iter().flat_map(|n| n.to_le_bytes()).collect();
        let scene = unpacked(gltf(json, &[points])).unwrap();
        let coordinates = |primitive: usize| {
            let primitive = &scene.json["meshes"][0]["primitives"][primitive];
            scene
                .floats(&primitive["attributes"]["TEXCOORD_0"])
                .unwrap()
        };
        assert_eq!(coordinates(0), [0.5, 0.0, 2.5, 2.0]);
        assert_eq!(coordinates(1), [0.0, 0.0, 1.0, 1.0]);
        let material = &scene.json["materials"][0];
        assert_eq!(material["emissiveTexture"], json!({ "index": 0 }));
        assert_eq!(material["normalTexture"], json!({ "index": 0 }));
        assert_eq!(material["occlusionTexture"]["extensions"], transform(3.0));
    }

    fn ktx2(width: u32, supercompression: u32) -> Vec<u8> {
        let mut header = [0u32; 20];
        (header[5], header[6], header[11]) = (width, 4, supercompression);
        header.iter().flat_map(|n| n.to_le_bytes()).collect()
    }

    fn textures(textures: Value, image: Vec<u8>) -> Result<Value> {
        let images = json!([{ "uri": "old.png" }, { "bufferView": 0, "mimeType": "image/ktx2" }, { "uri": "new.webp" }]);
        let json = json!({ "bufferViews": [view(0, 80)], "images": images, "textures": textures });
        Ok(unpacked(gltf(json, &[image]))?.json["textures"].take())
    }

    #[test]
    fn textures_use_the_best_image_there_is() {
        let all = json!([
            { "source": 0, "extensions": { BASISU: { "source": 1 }, WEBP: { "source": 2 } } },
            { "source": 0, "extensions": { WEBP: { "source": 2 } } },
            { "source": 0, "extensions": { BASISU: { "source": 1 } } },
        ]);
        let sources = |a, b, c| json!([{ "source": a }, { "source": b }, { "source": c }]);
        assert_eq!(textures(all.clone(), ktx2(4, 0)), Ok(sources(1, 2, 1)));
        assert_eq!(textures(all, ktx2(4, 1)), Ok(sources(2, 2, 0)), "ETC1S");
    }

    #[test]
    fn refuses_textures_the_graphics_card_cannot_take() {
        let only = json!([{ "extensions": { BASISU: { "source": 1 } } }]);
        assert!(textures(only.clone(), ktx2(4, 0)).is_ok());
        assert!(textures(only.clone(), ktx2(5, 0)).is_err(), "size");
        assert!(textures(only, ktx2(4, 1)).is_err(), "ETC1S");

        let plain = |width| {
            let mut json: Value = serde_json::from_slice(&gltf(
                json!({
                    "bufferViews": [view(0, 80)],
                    "images": [{ "bufferView": 0, "mimeType": "image/ktx2" }],
                    "textures": [{ "source": 0 }],
                }),
                &[ktx2(width, 0)],
            ))
            .unwrap();
            json["extensionsUsed"] = json!([]);
            let file = json.to_string().into_bytes();
            (unpack(file.clone(), |_| Err(String::new())), file)
        };
        let (unpacked, file) = plain(4);
        assert_eq!(unpacked, Ok(file));
        assert!(plain(5).0.is_err(), "a plain file");
    }

    #[test]
    fn plain_files_come_back_unchanged() {
        for file in [
            include_bytes!("../../../places/materials/texture-transform/TextureTransformTest.gltf")
                .as_slice(),
            include_bytes!("../../../places/materials/unlit/scene.glb"),
            b"not glTF",
        ] {
            assert_eq!(unpack(file.into(), |_| Err(String::new())).unwrap(), file);
        }
    }

    #[test]
    fn damaged_files_are_errors() {
        let points = meshopt::encode_vertex_buffer(&POINTS).unwrap();
        let indices = meshopt::encode_index_buffer(&[0, 1, 9], 10).unwrap();
        let (size, index_size) = (points.len(), indices.len());
        let load = |points_view: Value, indices_view: Value, count: usize| {
            let json = json!({
                "bufferViews": [points_view, indices_view],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": count, "type": "VEC3" },
                    { "bufferView": 1, "componentType": 5125, "count": 3, "type": "SCALAR" },
                ],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            });
            unpacked(gltf(json, &[points.clone(), indices.clone()]))
                .err()
                .unwrap_or_default()
        };
        let attributes = |size, stride, count| compressed(0, size, stride, count, "ATTRIBUTES");
        let triangles = || compressed(1, index_size, 4, 3, "TRIANGLES");
        let good = || attributes(size, 16, 3);
        assert_eq!(load(good(), triangles(), 10), "");
        assert!(load(good(), triangles(), 3).contains("last vertex"));
        assert!(load(attributes(size - 1, 16, 3), triangles(), 10).contains("damaged"));
        assert!(load(attributes(size + 1, 16, 3), triangles(), 10).contains("end"));
        assert!(load(attributes(size, 6, 3), triangles(), 10).contains("stride"));
        assert!(load(attributes(size, 16, usize::MAX), triangles(), 10).contains("1 GB"));
        let odd = compressed(1, index_size, 4, 4, "TRIANGLES");
        assert!(load(good(), odd, 10).contains("stride"));
        let mut filtered = triangles();
        filtered["extensions"][MESHOPT[0]]["filter"] = json!("COLOR");
        assert!(load(good(), filtered, 10).contains("stride"));
    }
}
