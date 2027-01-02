import bevy_render::globals::Globals;
@if(UI)
import bevy_ui_render::ui_vertex_output::UiVertexOutput;
@if(!UI)
import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::{globals, view}};

@if(UI)
@group(0) @binding(1) var<uniform> globals: Globals;
/// Which face, and the Portal's width and height.
@if(UI)
@group(1) @binding(0) var<uniform> shown: vec3<f32>;
@if(!UI)
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> shown: vec3<f32>;

const FAR = 0;
const LOADING = 1;
const FAILED = 2;
const OPEN = 3;

/// How far apart the rings are, in metres.
const GAP = 0.6;

fn ramp(dark: vec3<f32>, middle: vec3<f32>, light: vec3<f32>, v: f32) -> vec3<f32> {
    let at = saturate(v) * 2.0;
    return mix(mix(dark, middle, min(at, 1.0)), light, max(at - 1.0, 0.0));
}

/// The void behind a Portal, with rings as big as the Portal hanging in it, as an eye `away` metres
/// from `p` sees it along `dir`. Both are to the right, up and in, in metres, from the middle of the
/// opening. A pixel is about `fine` wide at a distance of 1.
fn face(p: vec2<f32>, dir: vec3<f32>, away: f32, fine: f32) -> vec3<f32> {
    let half_size = shown.yz / 2.0;
    let kind = i32(shown.x);
    let inward = max(dir.z, 0.0001);
    let rim = half_size - abs(p);
    let on_rim = 1.0 - smoothstep(0.008, 0.016, min(rim.x, rim.y));
    let drift = select(0.55, fract(globals.time * 0.58), kind == OPEN);
    let count = array(1, 7, 5, 9)[kind];
    let end = f32(count) * GAP;
    var v = array(0.3, 0.45, 0.5, 0.8)[kind] * on_rim;
    for (var i = 0; i < count; i++) {
        let z = (f32(i) + drift) * GAP;
        let q = p + dir.xy * z / inward;
        let out = abs(q) - (half_size - 0.03);
        let off = abs(length(max(out, vec2(0.0))) + min(max(out.x, out.y), 0.0));
        // A Portal seen at a low angle squeezes a ring's sides, so they blur instead of flicker.
        let pixel = fine * (away + z / inward);
        let squeezed = pixel * select(length(dir.yz), length(dir.xz), out.x > out.y) / inward;
        let width = 0.009 + squeezed;
        let line = (0.009 + pixel) / width * exp(-off * off / (width * width)) + 0.22 * exp(-off / 0.07);
        var light = 0.0;
        if kind == FAR {
            light = 0.8;
            // A wall fills the ring, so there's no way in.
            v += 0.3 * (1.0 - smoothstep(-squeezed, squeezed, max(out.x, out.y)));
        } else if kind == LOADING {
            let lit = pow(0.5 + 0.5 * cos(6.2832 * (f32(i) / 4.0 - globals.time * 0.45)), 5.0);
            light = (0.22 + 0.85 * lit) * exp(-0.22 * z);
        } else if kind == FAILED {
            light = select(0.3 * exp(-0.9 * z), 1.0, i == 0);
        } else {
            light = 0.95 * exp(-0.3 * z) * smoothstep(0.0, 0.25, z) * smoothstep(end, end - 1.0, z);
        }
        v += light * line;
        if kind == FAILED && i == 0 {
            let aspect = shown.y / shown.z;
            let m = q / half_size * vec2(aspect, 1.0) / min(aspect / 0.75, 1.0);
            let arm = min(abs(m.x - m.y), abs(m.x + m.y));
            let soft = squeezed / half_size.y;
            v += (1.0 - smoothstep(0.027 - soft, 0.027 + soft, arm)) * f32(length(m) < 0.27);
        }
    }
    if kind == OPEN {
        let q = (p + dir.xy * end / inward) / half_size;
        let breath = 0.5 + 0.5 * sin(globals.time * 1.6);
        v += (0.58 + 0.08 * breath) * exp(-dot(q, q) / 1.5);
    }
    if kind == FAR {
        return ramp(vec3(0.16, 0.17, 0.18), vec3(0.34, 0.36, 0.35), vec3(0.66, 0.69, 0.62), v);
    }
    if kind == FAILED {
        return ramp(vec3(0.0), vec3(0.43, 0.17, 0.15), vec3(1.0, 0.48, 0.42), v);
    }
    return ramp(vec3(0.0), vec3(0.2, 0.52, 0.36), vec3(0.78, 0.99, 0.83), v);
}

@if(UI)
@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    // As seen from 3 metres in front of its middle.
    let p = vec2(in.uv.x - 0.5, 0.5 - in.uv.y) * shown.yz;
    let from_eye = vec3(p, 3.0);
    let away = length(from_eye);
    let color = face(p, from_eye / away, away, fwidth(p.y) / away);
    return vec4(pow(color, vec3(2.2)), 1.0);
}

@if(!UI)
fn seen(in: VertexOutput) -> vec3<f32> {
    let front = normalize(in.world_normal);
    let right = cross(vec3(0.0, 1.0, 0.0), front);
    let from_eye = in.world_position.xyz - view.world_position;
    let dir = normalize(from_eye);
    let p = vec2(in.uv.x - 0.5, 0.5 - in.uv.y) * shown.yz;
    return face(p, vec3(dot(dir, right), dir.y, -dot(dir, front)), length(from_eye), 0.0012);
}

@if(!UI)
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = pow(seen(in), vec3(2.2));
    let brightest = max(color.r, max(color.g, color.b));
    // Tonemapping dulls bright colors, so they start brighter.
    return vec4(color * (1.0 + 2.0 * brightest * brightest), 1.0);
}
