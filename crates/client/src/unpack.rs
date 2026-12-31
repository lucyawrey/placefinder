//! Rewrites glTF files that Bevy's loader refuses, such as ones with compressed meshes, into plain
//! ones that it reads.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use base64::Engine;
use bevy::gltf::gltf::accessor::{DataType, Dimensions, Item, Iter};
use bevy::gltf::gltf::json::extensions::texture::TextureTransform;
use bevy::gltf::gltf::{Accessor, Document, Glb, Semantic, binary::Header};
use bevy::math::{Affine2, Vec2};
use meshopt::ffi;
use rmcp::serde_json::{self, Value, json};
use serde::Deserialize;

/// The most a file may unpack to, so a small one can't fill the memory.
const MAX_UNPACKED: usize = 1 << 30;

const MESHOPT: [&str; 2] = ["EXT_meshopt_compression", "KHR_meshopt_compression"];
const TEXTURES: [&str; 2] = ["KHR_texture_basisu", "EXT_texture_webp"];
const QUANTIZATION: &str = "KHR_mesh_quantization";
const TRANSFORM: &str = "KHR_texture_transform";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Packing {
    byte_stride: usize,
    count: usize,
    mode: Mode,
    #[serde(default)]
    filter: Filter,
}

#[derive(PartialEq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Mode {
    Attributes,
    Triangles,
    Indices,
}

#[derive(PartialEq, Default, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Filter {
    #[default]
    None,
    Octahedral,
    Quaternion,
    Exponential,
    Color,
}

/// Returns a file that uses none of the extensions as it is. `fetch` reads a file beside it.
pub fn unpack(file: Vec<u8>, fetch: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let (json, bin) = match Glb::from_slice(&file) {
        Ok(glb) => (glb.json, glb.bin.unwrap_or_default()),
        Err(_) => (file.as_slice().into(), Cow::default()),
    };
    let mut json: Value = serde_json::from_slice(&json).unwrap_or_default();
    let handled = |name: &Value| {
        let mut names = MESHOPT.iter().chain(&TEXTURES).chain([&QUANTIZATION]);
        names.any(|handled| name == handled)
    };
    if !list(&mut json, "extensionsUsed").iter().any(handled) {
        return Ok(file);
    }
    for key in ["extensionsUsed", "extensionsRequired"] {
        if let Some(names) = json.get_mut(key).and_then(Value::as_array_mut) {
            names.retain(|name| !handled(name));
        }
    }

    let mut data = unpack_views(&mut json, bin, fetch)?;
    json["buffers"] = json!([{ "byteLength": data.len() }]);
    for texture in list(&mut json, "textures") {
        let source = |name| texture["extensions"][name].get("source").cloned();
        if texture.get("source").is_none()
            && let Some(source) = TEXTURES.into_iter().find_map(source)
        {
            texture["source"] = source;
        }
    }
    use_float_vertices(&mut json, &mut data)?;
    json["buffers"] = json!([{ "byteLength": data.len() }]);

    let glb = Glb {
        // Worked out again as it's written.
        header: Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: json.to_string().into_bytes().into(),
        bin: Some(data.into()),
    };
    Ok(glb.to_vec()?)
}

/// Gathers the buffer views in one buffer, with the compressed ones unpacked.
fn unpack_views(
    json: &mut Value,
    bin: Cow<[u8]>,
    fetch: impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<Vec<u8>> {
    let sources = list(json, "buffers").to_vec();
    // Read when a view first needs one: a packed file can also name its data unpacked.
    let mut buffers: HashMap<usize, Cow<[u8]>> = HashMap::new();
    let mut fetched = 0;
    let mut data = Vec::new();
    for json in list(json, "bufferViews") {
        let packed = MESHOPT.iter().find_map(|name| json["extensions"].get(name));
        let view = View::deserialize(packed.unwrap_or(json))?;
        let buffer = match buffers.entry(view.buffer) {
            Entry::Occupied(buffer) => buffer.into_mut(),
            Entry::Vacant(buffer) => {
                let source = sources.get(view.buffer).ok_or("a buffer is missing")?;
                let bytes = match source["uri"].as_str() {
                    Some(uri) => read_uri(uri, &fetch)?.into(),
                    None => bin.clone(),
                };
                fetched += room_for(fetched, bytes.len(), 1)?;
                buffer.insert(bytes)
            }
        };
        let bytes = buffer
            .get(view.byte_offset..)
            .and_then(|bytes| bytes.get(..view.byte_length))
            .ok_or("a buffer view is past its buffer's end")?;
        let (offset, length) = match packed {
            Some(packed) => append(
                &mut data,
                &decompress(Packing::deserialize(packed)?, bytes)?,
            )?,
            None => append(&mut data, bytes)?,
        };
        *json = json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": length,
            "byteStride": json["byteStride"],
        });
    }
    Ok(data)
}

fn decompress(packing: Packing, bytes: &[u8]) -> Result<Vec<u8>> {
    let Packing {
        byte_stride: stride,
        count,
        mode,
        filter,
    } = packing;
    // The decoders rely on these.
    let mode_fits = match mode {
        Mode::Attributes => stride.is_multiple_of(4) && (4..=256).contains(&stride),
        Mode::Triangles => matches!(stride, 2 | 4) && count.is_multiple_of(3),
        Mode::Indices => matches!(stride, 2 | 4),
    };
    let filter_fits = match filter {
        Filter::None => true,
        _ if mode != Mode::Attributes => false,
        Filter::Octahedral | Filter::Color => matches!(stride, 4 | 8),
        Filter::Quaternion => stride == 8,
        Filter::Exponential => true,
    };
    if !mode_fits || !filter_fits {
        return Err(format!("compressed view with a stride of {stride}").into());
    }
    let mut out = vec![0; room_for(0, count, stride)?];
    let to = out.as_mut_ptr().cast();
    let (from, size) = (bytes.as_ptr(), bytes.len());
    // Safety: `out` holds `count * stride` bytes, and the decoders check what they read.
    unsafe {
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
    }
    Ok(out)
}

/// Turns quantized vertices into 32-bit floats, since Bevy and the collision world take no others.
fn use_float_vertices(json: &mut Value, data: &mut Vec<u8>) -> Result<()> {
    let scene = Document::from_json(serde_json::from_value(json.clone())?)?;
    for accessor in scene.accessors() {
        if accessor.count() == 0 {
            return Err("an accessor is empty".into());
        }
        room_for(0, accessor.count(), accessor.size())?;
    }
    for primitive in scene.meshes().flat_map(|mesh| mesh.primitives()) {
        let vertices = primitive.get(&Semantic::Positions).map_or(0, |p| p.count());
        let indices = primitive.reader(|_| Some(data)).read_indices();
        // The decoder can turn damaged data into indices of vertices that don't exist.
        if indices.is_some_and(|i| i.into_u32().any(|i| i as usize >= vertices)) {
            return Err("an index is past the last vertex".into());
        }
    }

    let transforms: Vec<_> = list(json, "materials")
        .iter()
        .map(missed_transform)
        .collect();
    let (mut views, mut accessors) = (Vec::new(), Vec::new());
    let mut converted: HashMap<(u64, Option<[u32; 6]>), Value> = HashMap::new();
    let mut convert = |name: &str, index: &mut Value, transform: Option<Affine2>| -> Result<()> {
        let coordinates = name.starts_with("TEXCOORD_");
        let transform = transform.filter(|_| coordinates);
        let number = index.as_u64().unwrap_or_default();
        let accessor = scene.accessors().nth(number as usize).unwrap();
        let shape = matches!(name, "POSITION" | "NORMAL" | "TANGENT");
        if !(shape || coordinates) || accessor.data_type() == DataType::F32 && transform.is_none() {
            return Ok(());
        }
        let key = (
            number,
            transform.map(|t| t.to_cols_array().map(f32::to_bits)),
        );
        if let Some(done) = converted.get(&key) {
            *index = done.clone();
            return Ok(());
        }
        let width = accessor.dimensions().multiplicity();
        room_for(data.len(), accessor.count(), width * size_of::<f32>())?;
        let mut floats = floats(accessor, data).ok_or("damaged vertices")?;
        if let Some(transform) = transform {
            for point in floats.as_chunks_mut::<2>().0 {
                *point = transform.transform_point2(Vec2::from_array(*point)).into();
            }
        }
        let bytes: Vec<u8> = floats.iter().flat_map(|n| n.to_le_bytes()).collect();
        let (offset, length) = append(data, &bytes)?;
        let bound = |pick: fn(f32, f32) -> f32| -> Vec<Option<f32>> {
            let column = |i| floats.iter().skip(i).step_by(width).copied();
            (0..width).map(|i| column(i).reduce(pick)).collect()
        };
        accessors.push(json!({
            "bufferView": scene.views().len() + views.len(),
            "componentType": 5126,
            "count": floats.len() / width,
            "type": format!("VEC{width}"),
            "min": bound(f32::min),
            "max": bound(f32::max),
        }));
        views.push(json!({ "buffer": 0, "byteOffset": offset, "byteLength": length }));
        *index = json!(scene.accessors().len() + accessors.len() - 1);
        converted.insert(key, index.clone());
        Ok(())
    };
    for mesh in list(json, "meshes") {
        for primitive in list(mesh, "primitives") {
            let material = primitive["material"].as_u64();
            let transform = material.and_then(|index| *transforms.get(index as usize)?);
            for (name, index) in entries(primitive.get_mut("attributes")) {
                convert(name, index, transform)?;
            }
            for (name, index) in list(primitive, "targets")
                .iter_mut()
                .map(Some)
                .flat_map(entries)
            {
                convert(name, index, None)?;
            }
        }
    }
    for (key, new) in [("bufferViews", views), ("accessors", accessors)] {
        json[key] = [list(json, key).to_vec(), new].concat().into();
    }
    Ok(())
}

/// An accessor's numbers, as the quantization extension reads them.
fn floats(accessor: Accessor, data: &[u8]) -> Option<Vec<f32>> {
    fn read<T: Item + Copy + Into<f32>>(
        accessor: Accessor,
        data: &[u8],
        largest: f32,
    ) -> Option<Vec<f32>> {
        let (width, normalized) = (accessor.dimensions(), accessor.normalized());
        let bytes = |_| Some(data);
        let numbers: Vec<T> = match width {
            Dimensions::Vec2 => Iter::<[T; 2]>::new(accessor, bytes)?.flatten().collect(),
            Dimensions::Vec3 => Iter::<[T; 3]>::new(accessor, bytes)?.flatten().collect(),
            Dimensions::Vec4 => Iter::<[T; 4]>::new(accessor, bytes)?.flatten().collect(),
            _ => return None,
        };
        let numbers = numbers.into_iter().map(Into::into);
        Some(match normalized {
            true => numbers.map(|n: f32| (n / largest).max(-1.0)).collect(),
            false => numbers.collect(),
        })
    }
    match accessor.data_type() {
        DataType::I8 => read::<i8>(accessor, data, i8::MAX.into()),
        DataType::U8 => read::<u8>(accessor, data, u8::MAX.into()),
        DataType::I16 => read::<i16>(accessor, data, i16::MAX.into()),
        DataType::U16 => read::<u16>(accessor, data, u16::MAX.into()),
        DataType::F32 => read::<f32>(accessor, data, 1.0),
        DataType::U32 => None,
    }
}

/// The texture transform Bevy would miss: it applies only the base color texture's, to every
/// texture. Packed coordinates need theirs to be right at all.
fn missed_transform(material: &Value) -> Option<Affine2> {
    fn first(json: &Value) -> Option<&Value> {
        let own = json.get("extensions").and_then(|e| e.get(TRANSFORM));
        own.or_else(|| json.as_object()?.values().find_map(first))
    }
    if material["pbrMetallicRoughness"]["baseColorTexture"].is_object() {
        return None;
    }
    let transform = TextureTransform::deserialize(first(material)?).ok()?;
    Some(Affine2::from_scale_angle_translation(
        transform.scale.0.into(),
        -transform.rotation.0,
        transform.offset.0.into(),
    ))
}

/// How many bytes `count` items take, if they fit beside those already used.
fn room_for(used: usize, count: usize, size: usize) -> Result<usize> {
    let bytes = count.checked_mul(size);
    let bytes = bytes.filter(|bytes| *bytes <= MAX_UNPACKED.saturating_sub(used));
    Ok(bytes.ok_or("the file unpacks to over 1 GB")?)
}

/// Adds bytes at the next multiple of 4. Returns where they are, and how many.
fn append(data: &mut Vec<u8>, bytes: &[u8]) -> Result<(usize, usize)> {
    room_for(data.len(), bytes.len(), 1)?;
    data.resize(data.len().next_multiple_of(4), 0);
    data.extend(bytes);
    Ok((data.len() - bytes.len(), bytes.len()))
}

/// A file named in a glTF file, which can also be written into the name itself.
fn read_uri(uri: &str, fetch: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let data = uri.strip_prefix("data:");
    if let Some((_, data)) = data.and_then(|data| data.split_once(";base64,")) {
        return Ok(base64::engine::general_purpose::STANDARD.decode(data)?);
    }
    let mut parts = uri.split('%');
    let mut path = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let hex = part.get(..2).ok_or("a file name has a stray %")?;
        path.push(u8::from_str_radix(hex, 16)?);
        path.extend(part[2..].bytes());
    }
    fetch(&String::from_utf8(path)?)
}

fn list<'a>(json: &'a mut Value, key: &str) -> &'a mut [Value] {
    let list = json.get_mut(key).and_then(Value::as_array_mut);
    list.map(Vec::as_mut_slice).unwrap_or_default()
}

fn entries(json: Option<&mut Value>) -> impl Iterator<Item = (&String, &mut Value)> {
    json.and_then(Value::as_object_mut).into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_2;

    use meshopt::EncodeExpMode;

    use super::*;

    const POINTS: [[f32; 4]; 3] = [
        [0.0, 0.6, 0.8, 1.0],
        [1.0, 0.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
    ];

    /// Unpacks a scene given each buffer's contents.
    fn unpacked(mut json: Value, buffers: &[Vec<u8>]) -> Result<Unpacked> {
        json["asset"] = json!({ "version": "2.0" });
        json["extensionsUsed"] = json!([MESHOPT[0], QUANTIZATION, TEXTURES[0], TRANSFORM]);
        let engine = base64::engine::general_purpose::STANDARD;
        let buffers = buffers.iter().map(|bytes| {
            let uri = format!("data:;base64,{}", engine.encode(bytes));
            json!({ "byteLength": bytes.len(), "uri": uri })
        });
        // No view needs the last one, so it's never asked for.
        json["buffers"] = buffers.chain([json!({ "uri": "unpacked.bin" })]).collect();
        let file = unpack(json.to_string().into_bytes(), |name| {
            Err(format!("asked for {name}").into())
        })?;
        let glb = Glb::from_slice(&file)?;
        let json = serde_json::from_slice(&glb.json)?;
        Ok(Unpacked(json, glb.bin.unwrap().into()))
    }

    struct Unpacked(Value, Vec<u8>);

    impl Unpacked {
        fn numbers(&self, accessor: &Value) -> Vec<f32> {
            let scene = Document::from_json(serde_json::from_value(self.0.clone()).unwrap());
            let index = accessor.as_u64().unwrap() as usize;
            floats(scene.unwrap().accessors().nth(index).unwrap(), &self.1).unwrap()
        }
    }

    fn packed(buffer: usize, bytes: &[u8], stride: usize, count: usize, mode: &str) -> Value {
        packed_as(
            "EXT_meshopt_compression",
            buffer,
            bytes,
            stride,
            count,
            mode,
        )
    }

    fn packed_as(
        name: &str,
        buffer: usize,
        bytes: &[u8],
        stride: usize,
        count: usize,
        mode: &str,
    ) -> Value {
        let extension = json!({
            "buffer": buffer,
            "byteLength": bytes.len(),
            "byteStride": stride,
            "count": count,
            "mode": mode,
        });
        json!({ "buffer": 9, "byteLength": 1, "extensions": { name: extension } })
    }

    #[test]
    fn unpacks_every_mode() {
        let points = meshopt::encode_vertex_buffer(&POINTS).unwrap();
        let triangle = meshopt::encode_index_buffer(&[0, 1, 2], 3).unwrap();
        let strip = meshopt::encode_index_sequence(&[2, 1, 0, 0], 3).unwrap();
        let views = json!([
            packed(0, &points, 16, 3, "ATTRIBUTES"),
            packed_as("KHR_meshopt_compression", 1, &triangle, 4, 3, "TRIANGLES"),
            packed(2, &strip, 4, 4, "INDICES"),
        ]);
        let Unpacked(json, data) =
            unpacked(json!({ "bufferViews": views }), &[points, triangle, strip]).unwrap();
        let points = POINTS.as_flattened().iter().flat_map(|n| n.to_le_bytes());
        let indices = [0u32, 1, 2, 2, 1, 0, 0].into_iter();
        let expected: Vec<u8> = points.chain(indices.flat_map(u32::to_le_bytes)).collect();
        assert_eq!(data, expected);
        assert_eq!(json["extensionsUsed"], json!([TRANSFORM]));
    }

    #[test]
    fn unpacks_every_filter() {
        fn check<T>(filter: &str, kind: u32, encoded: &[T], expected: &[[f32; 4]]) {
            let bytes = meshopt::encode_vertex_buffer(encoded).unwrap();
            let mut view = packed(0, &bytes, size_of::<T>(), 3, "ATTRIBUTES");
            view["extensions"][MESHOPT[0]]["filter"] = json!(filter);
            let accessor = json!({
                "bufferView": 0,
                "componentType": kind,
                "count": 3,
                "type": "VEC4",
                "normalized": kind != 5126,
            });
            let json = json!({ "bufferViews": [view], "accessors": [accessor] });
            let numbers = unpacked(json, &[bytes]).unwrap().numbers(&json!(0));
            let mut pairs = numbers.iter().zip(expected.as_flattened());
            assert!(
                pairs.all(|(a, b)| (a - b).abs() < 0.01),
                "{filter}: {numbers:?}"
            );
        }
        let normals = meshopt::encode_filter_oct::<i8>(&POINTS, 8);
        check("OCTAHEDRAL", 5120, &normals, &POINTS);
        let floats = meshopt::encode_filter_exp(&POINTS, 15, EncodeExpMode::Separate);
        check("EXPONENTIAL", 5126, &floats, &POINTS);
        let turns = [
            [0.0, 0.6, 0.0, 0.8],
            [0.0, 0.0, 0.0, 1.0],
            [0.6, 0.0, 0.0, 0.8],
        ];
        check(
            "QUATERNION",
            5122,
            &meshopt::encode_filter_quat(&turns, 16),
            &turns,
        );
        let colors = [
            [1.0, 0.5, 0.0, 1.0],
            [0.2, 0.2, 0.9, 0.5],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let encoded = meshopt::encode_filter_color::<u16>(&colors, 16);
        check("COLOR", 5123, &encoded, &colors);
    }

    #[test]
    fn quantized_vertices_become_floats_with_the_same_values() {
        let positions = [-300i16, 5, 40, 0, 20, 60, -7, 0];
        let normals = [-128i8, 0, 127, 0, 0, 127, 0, 0];
        let json = json!({
            "bufferViews": [
                { "buffer": 0, "byteLength": 16, "byteStride": 8 },
                { "buffer": 1, "byteLength": 8, "byteStride": 4 },
            ],
            "accessors": [
                {
                    "bufferView": 0, "componentType": 5122, "count": 2, "type": "VEC3",
                    "min": [-300, 5, -7], "max": [20, 60, 40],
                },
                { "bufferView": 1, "componentType": 5120, "count": 2, "type": "VEC3", "normalized": true },
            ],
            "meshes": [{ "primitives": [
                { "attributes": { "POSITION": 0, "NORMAL": 1 }, "targets": [{ "POSITION": 0 }] },
            ] }],
        });
        let positions = positions.iter().flat_map(|n| n.to_le_bytes()).collect();
        let normals = normals.iter().map(|n| *n as u8).collect();
        let scene = unpacked(json, &[positions, normals]).unwrap();
        let primitive = &scene.0["meshes"][0]["primitives"][0];
        let position = &primitive["attributes"]["POSITION"];
        assert_eq!(&primitive["targets"][0]["POSITION"], position);
        assert_eq!(
            scene.numbers(position),
            [-300.0, 5.0, 40.0, 20.0, 60.0, -7.0]
        );
        let normals = scene.numbers(&primitive["attributes"]["NORMAL"]);
        assert_eq!(normals, [-1.0, 0.0, 1.0, 0.0, 1.0, 0.0]);
        let accessor = &scene.0["accessors"][position.as_u64().unwrap() as usize];
        assert_eq!(accessor["componentType"], 5126);
        assert_eq!(accessor["min"], json!([-300.0, 5.0, -7.0]));
        assert_eq!(accessor["max"], json!([20.0, 60.0, 40.0]));
    }

    #[test]
    fn texture_transforms_bevy_would_miss_move_into_the_coordinates() {
        let texture = json!({
            "index": 0,
            "extensions": { TRANSFORM: {
                "scale": [2.0, 2.0], "rotation": FRAC_PI_2, "offset": [0.5, 0.0],
            } },
        });
        let primitive = |material| json!({ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": material });
        let json = json!({
            "bufferViews": [{ "buffer": 0, "byteLength": 24 }, { "buffer": 1, "byteLength": 8 }],
            "accessors": [
                {
                    "bufferView": 0, "componentType": 5126, "count": 2, "type": "VEC3",
                    "min": [0, 0, 0], "max": [0, 0, 0],
                },
                { "bufferView": 1, "componentType": 5123, "count": 2, "type": "VEC2", "normalized": true },
            ],
            "images": [{ "uri": "a.png" }],
            "textures": [{ "source": 0 }],
            "materials": [
                { "emissiveTexture": texture },
                { "pbrMetallicRoughness": { "baseColorTexture": texture } },
            ],
            "meshes": [{ "primitives": [primitive(0), primitive(1)] }],
        });
        let points = [0u16, 0, u16::MAX, 0];
        let points = points.iter().flat_map(|n| n.to_le_bytes()).collect();
        let scene = unpacked(json, &[vec![0; 24], points]).unwrap();
        let coordinates = |index: usize| {
            let primitive = &scene.0["meshes"][0]["primitives"][index];
            scene.numbers(&primitive["attributes"]["TEXCOORD_0"])
        };
        // Turned a quarter, the way Bevy turns the ones it applies itself.
        let moved = coordinates(0).into_iter().zip([0.5, 0.0, 0.5, -2.0]);
        assert!(moved.into_iter().all(|(a, b)| (a - b).abs() < 0.001));
        assert_eq!(coordinates(1), [0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn textures_without_a_plain_image_use_their_packed_one() {
        let packed = |name: &str| json!({ "extensions": { name: { "source": 1 } } });
        let mut both = packed(TEXTURES[0]);
        both["source"] = json!(0);
        let json = json!({
            "images": [{ "uri": "old.png" }, { "uri": "new" }],
            "textures": [packed(TEXTURES[0]), packed(TEXTURES[1]), both],
        });
        let Unpacked(json, _) = unpacked(json, &[]).unwrap();
        let sources = [0, 1, 2].map(|index| json["textures"][index]["source"].clone());
        assert_eq!(sources, [1, 1, 0]);
    }

    #[test]
    fn plain_files_come_back_unchanged() {
        for file in [
            include_bytes!("../../../places/materials/texture-transform/TextureTransformTest.gltf")
                .as_slice(),
            include_bytes!("../../../places/materials/unlit/scene.glb"),
            b"not glTF",
        ] {
            assert_eq!(unpack(file.into(), |_| Err("".into())).unwrap(), file);
        }
    }

    #[test]
    fn damaged_files_are_errors() {
        let points = meshopt::encode_vertex_buffer(&POINTS).unwrap();
        let indices = meshopt::encode_index_buffer(&[0, 1, 9], 10).unwrap();
        let load = |points_view: Value, indices_view: Value, count: usize| {
            let json = json!({
                "bufferViews": [points_view, indices_view],
                "accessors": [
                    {
                        "bufferView": 0, "componentType": 5126, "count": count, "type": "VEC3",
                        "min": [0, 0, 0], "max": [0, 0, 0],
                    },
                    { "bufferView": 1, "componentType": 5125, "count": 3, "type": "SCALAR" },
                ],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            });
            let error = unpacked(json, &[points.clone(), indices.clone()]).err();
            error.map(|e| e.to_string()).unwrap_or_default()
        };
        let good = || packed(0, &points, 16, 3, "ATTRIBUTES");
        let triangles = |count| packed(1, &indices, 4, count, "TRIANGLES");
        assert_eq!(load(good(), triangles(3), 10), "");
        assert!(load(good(), triangles(3), 3).contains("last vertex"));
        assert!(load(good(), triangles(4), 10).contains("stride"));
        let cut_off = packed(0, &points[1..], 16, 3, "ATTRIBUTES");
        assert!(load(cut_off, triangles(3), 10).contains("damaged"));
        let past_the_end = packed(0, &[0; 999], 16, 3, "ATTRIBUTES");
        assert!(load(past_the_end, triangles(3), 10).contains("end"));
        let huge = packed(0, &points, 16, usize::MAX, "ATTRIBUTES");
        assert!(load(huge, triangles(3), 10).contains("1 GB"));
        assert!(load(good(), triangles(3), 1 << 40).contains("1 GB"));
        assert!(load(good(), triangles(3), 0).contains("empty"));
        let mut filtered = triangles(3);
        filtered["extensions"][MESHOPT[0]]["filter"] = json!("COLOR");
        assert!(load(good(), filtered, 10).contains("stride"));
    }
}
