@group(0) @binding(0) var luma: texture_2d<u32>;
@group(0) @binding(1) var cb: texture_2d<u32>;
@group(0) @binding(2) var cr: texture_2d<u32>;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    let p = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(p[vertex], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let c = max(i32(textureLoad(luma, pixel, 0).r) - 16, 0);
    let d = i32(textureLoad(cb, pixel / 2, 0).r) - 128;
    let e = i32(textureLoad(cr, pixel / 2, 0).r) - 128;
    // Match the portable BT.601 limited-range converter byte for byte.
    let rgb = vec3(298 * c + 409 * e, 298 * c - 100 * d - 208 * e, 298 * c + 516 * d);
    let rgba = vec3<f32>(clamp((rgb + vec3(128)) >> vec3<u32>(8), vec3(0), vec3(255)));
    return vec4(rgba / 255.0, 1.0);
}
