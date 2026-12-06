struct Filter {
    viewport: vec4<f32>,
    color: vec4<i32>,
    settings: vec4<i32>,
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var mask: texture_2d<f32>;
@group(0) @binding(2) var<uniform> parameters: Filter;

@vertex fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(corners[index], 0.0, 1.0);
}

fn sprite_crossfade(p: vec4<i32>, s: vec4<i32>, level: i32, kind: i32) -> vec4<i32> {
    let inverse = 256 - level;
    if kind == 1 {
        return p + (((s - p) * level) >> vec4<u32>(8u));
    }
    if kind != 2 {
        return (p * inverse + s * level + vec4<i32>(128)) >> vec4<u32>(8u);
    }
    if p.a == s.a {
        if p.a == 0 {
            return vec4<i32>(0);
        }
        let rgb = s.rgb + (((p.rgb - s.rgb) * (inverse >> 1u)) >> vec3<u32>(7u));
        return vec4(rgb, p.a);
    }
    let primary = inverse * p.a;
    let total = primary + level * s.a;
    if total == 0 {
        return vec4<i32>(0);
    }
    let weight = (primary << 7u) / total;
    let rgb = s.rgb + (((p.rgb - s.rgb) * weight) >> vec3<u32>(7u));
    return vec4(rgb, total >> 8u);
}

@fragment fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let base = textureLoad(source, vec2<i32>(position.xy), 0);
    let mode = parameters.settings.x;
    if mode == -2 {
        let secondary = textureLoad(mask, vec2<i32>(position.xy), 0);
        let p = vec4<i32>(round(base * 255.0));
        let s = vec4<i32>(round(secondary * 255.0));
        return vec4<f32>(sprite_crossfade(p, s, parameters.settings.y, parameters.color.b)) / 255.0;
    }
    if mode < 0 {
        return base;
    }
    let uv = (position.xy - parameters.viewport.xy) / parameters.viewport.zw;
    if any(uv < vec2(0.0)) || any(uv >= vec2(1.0)) {
        return base;
    }
    let color = parameters.color.rgb;
    let old = vec3<i32>(round(base.rgb * 255.0));
    let level = parameters.settings.y;
    let half_level = level >> 1u;
    var rgb = old;
    if parameters.settings.w != 0 {
        let mask_position = vec2<i32>(uv * vec2<f32>(textureDimensions(mask)));
        let value = i32(round(textureLoad(mask, mask_position, 0).r * 255.0));
        let shift = u32(parameters.settings.z) & 31u;
        let keep = clamp(256 - level * ((1 << shift) + 1) + (value << shift), 0, 256);
        rgb = color + (((old - color) * (keep >> 1u)) >> vec3<u32>(7u));
    } else {
        switch mode {
            case 0: {
                rgb = (old * (256 - level) + color * level) >> vec3<u32>(8u);
            }
            case 1: {
                if all(color == vec3<i32>(0)) {
                    rgb = old - vec3<i32>((255 * level) >> 8u);
                } else {
                    rgb = old + ((color * level) >> vec3<u32>(8u));
                }
            }
            case 2: {
                let luma = 77 * old.r + 150 * old.g + 29 * old.b;
                let tint = (color * luma) >> vec3<u32>(16u);
                rgb = old + (((tint - old) * half_level) >> vec3<u32>(7u));
            }
            case 3: {
                rgb = old + ((((old ^ color) - old) * half_level) >> vec3<u32>(7u));
            }
            default: {}
        }
    }
    return vec4(vec3<f32>(clamp(rgb, vec3<i32>(0), vec3<i32>(255))) / 255.0, base.a);
}
