import bevy_render::globals::Globals;
@if(UI)
import bevy_ui_render::ui_vertex_output::UiVertexOutput;
@if(!UI)
import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::globals};

@if(UI)
@group(0) @binding(1) var<uniform> globals: Globals;
/// Which face, and the Portal's width over its height.
@if(UI)
@group(1) @binding(0) var<uniform> shown: vec2<f32>;
@if(!UI)
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> shown: vec2<f32>;

const FAR = 0;
const LOADING = 1;
const FAILED = 2;

/// Edges per unit of depth, where each is the one before it seen from as far again.
const SPACING = 0.42;

fn ramp(dark: vec3<f32>, middle: vec3<f32>, light: vec3<f32>, v: f32) -> vec3<f32> {
    let at = saturate(v) * 2.0;
    return mix(mix(dark, middle, min(at, 1.0)), light, max(at - 1.0, 0.0));
}

/// The glow of the edge nearest to depth `z`. Edges too small for the screen blur into one.
fn edge(z: f32, d: f32, width: f32, blur: f32) -> f32 {
    let across = abs(z - round(z)) * SPACING * d / (width * (d + 0.05));
    return mix(exp(-across * across), 0.2, blur);
}

fn face(uv: vec2<f32>) -> vec3<f32> {
    let p = (uv - 0.5) * 2.0;
    // 1 at the Portal's edge, and 0 at the far end.
    let d = max(max(abs(p.x), abs(p.y)), 0.015);
    let z = -log(d) / SPACING;
    let blur = smoothstep(0.3, 0.9, fwidth(z));
    let time = globals.time;
    let kind = i32(shown.x);
    if kind == FAR {
        let v = 0.16 + 0.1 * d + 0.42 * edge(z, d, 0.022, blur) * d;
        return ramp(vec3(0.14, 0.15, 0.165), vec3(0.3, 0.32, 0.3), vec3(0.66, 0.69, 0.62), v);
    }
    if kind == LOADING {
        let lit = pow(0.5 + 0.5 * cos(6.2832 * (round(z) / 4.0 - time * 0.45)), 5.0);
        let v = 0.07 + (0.3 + 0.8 * lit) * edge(z, d, 0.03, blur) + 0.3 * lit * edge(z, d, 0.1, blur);
        return ramp(vec3(0.05, 0.11, 0.08), vec3(0.17, 0.45, 0.31), vec3(0.69, 0.95, 0.75), v);
    }
    if kind == FAILED {
        let first = f32(round(z) == 1.0);
        let q = p * vec2(shown.y, 1.0) / min(shown.y / 0.75, 1.0);
        let arm = min(abs(q.x - q.y), abs(q.x + q.y));
        let soft = fwidth(arm);
        let cross_mark = (1.0 - smoothstep(0.027 - soft, 0.027 + soft, arm)) * f32(length(q) < 0.27);
        let v = 0.07 + 0.2 * edge(z, d, 0.02, blur) * d + cross_mark
            + first * (0.9 * edge(z, d, 0.035, blur) + 0.3 * edge(z, d, 0.12, blur));
        return ramp(vec3(0.11, 0.07, 0.065), vec3(0.43, 0.17, 0.15), vec3(1.0, 0.48, 0.42), v);
    }
    let breath = 0.5 + 0.5 * sin(time * 1.6);
    let end = d / (0.25 + 0.05 * breath);
    let v = 0.2 + 0.15 * (1.0 - d) + (0.55 + 0.3 * breath) * exp((d - 1.0) * 9.0) + 0.5 * step(0.985, d)
        + (0.3 + 0.1 * breath) * edge(z, d, 0.024, blur) + (1.0 + 0.15 * breath) * exp(-end * end);
    return ramp(vec3(0.06, 0.17, 0.115), vec3(0.2, 0.52, 0.36), vec3(0.78, 0.99, 0.83), v);
}

@if(UI)
@fragment
fn fragment(in: UiVertexOutput) -> @location(0) vec4<f32> {
    return vec4(pow(face(in.uv), vec3(2.2)), 1.0);
}

@if(!UI)
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = pow(face(in.uv), vec3(2.2));
    let brightest = max(color.r, max(color.g, color.b));
    // Tonemapping dulls bright colors, so they start brighter.
    return vec4(color * (1.0 + 2.0 * brightest * brightest), 1.0);
}
