import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::view};

@if(TONEMAP_IN_SHADER)
import bevy_core_pipeline::tonemapping::tone_mapping;

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var image: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var image_sampler: sampler;

// The view was rendered from the viewer's own eye, so each point of the surface shows the pixel
// at the same place on screen.
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    var color = textureSample(image, image_sampler, uv);
@if(TONEMAP_IN_SHADER)
    color = tone_mapping(color, view.color_grading);
    return color;
}
