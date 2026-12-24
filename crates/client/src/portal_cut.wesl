struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vertex(@location(0) position: vec4<f32>, @location(1) color: vec4<f32>) -> Vertex {
    return Vertex(position, color);
}

@fragment
fn fragment(in: Vertex) -> @location(0) vec4<f32> {
    return in.color;
}
