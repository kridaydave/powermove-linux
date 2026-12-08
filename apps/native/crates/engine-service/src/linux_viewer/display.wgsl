struct Params {
    channels: u32,
    target_width: u32,
    target_height: u32,
    pad0: u32,
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: Params;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    var positions = array<vec2f, 3>(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(positions[index], 0.0, 1.0);
}

fn dec(v: f32) -> f32 {
    let m = abs(v);
    return sign(v) * select(pow((m + 0.055) / 1.055, 2.4), m / 12.92, m <= 0.04045);
}

// The SDR delivery rule on one premultiplied, display-encoded sample: every
// straight channel is clipped to 0..1, independently. The range overlay below
// still classifies the unclipped floating-point source texel.
fn deliver(c: vec4f) -> vec4f {
    if c.a <= 0.0 {
        return c;
    }
    let may_unpremultiply = c.a >= 0.000244140625;
    let straight_alpha = c.a <= 1.0 && may_unpremultiply;
    var straight = c.rgb;
    if straight_alpha {
        straight = c.rgb / c.a;
    }
    straight = pm_css_gamut_srgb(straight);
    if straight_alpha {
        straight = straight * c.a;
    }
    return vec4f(straight, c.a);
}

fn texel(i: vec2i, size: vec2i) -> vec4f {
    return deliver(textureLoad(source, vec2u(clamp(i, vec2i(0), size - vec2i(1))), 0));
}

// A bilinear tap at uv (clamped to the edge) of delivered texels. Delivery is
// per source texel, before interpolation: a reduction averages what the SDR
// delivery holds, never light above white.
fn tap(uv: vec2f) -> vec4f {
    let size = vec2i(textureDimensions(source));
    let q = uv * vec2f(size) - vec2f(0.5);
    let i = vec2i(floor(q));
    let f = q - floor(q);
    return mix(
        mix(texel(i, size), texel(i + vec2i(1, 0), size), f.x),
        mix(texel(i + vec2i(0, 1), size), texel(i + vec2i(1, 1), size), f.x),
        f.y,
    );
}

// Match viewer.metal's presentation scaling: bilinear for enlargement and a
// footprint average of up to 6x6 bilinear taps for reduction, all in
// premultiplied delivered values. Channel conversion happens only afterwards.
fn scaled(p: vec2f, extent: vec2f) -> vec4f {
    let size = vec2f(textureDimensions(source));
    let ratio = size / extent;
    let k = vec2i(clamp(ceil(ratio), vec2f(1.0), vec2f(6.0)));
    if k.x == 1 && k.y == 1 {
        return tap(p / extent);
    }
    let corner = p - vec2f(0.5);
    var sum = vec4f(0.0);
    for (var j = 0; j < k.y; j++) {
        for (var i = 0; i < k.x; i++) {
            let q = corner + (vec2f(f32(i), f32(j)) + vec2f(0.5)) / vec2f(k);
            sum += tap(q / extent);
        }
    }
    return sum / f32(k.x * k.y);
}

@fragment
fn fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let out_size = vec2f(f32(params.target_width), f32(params.target_height));
    let uv = position.xy / out_size;
    var c = scaled(position.xy, out_size);
    var v = vec3f(0.0);
    if c.a > 0.0 {
        v = c.rgb / c.a;
    }
    if params.channels >= 1u && params.channels <= 3u {
        let channel = params.channels - 1u;
        v = vec3f(v[channel]);
        c.a = 1.0;
    } else if params.channels == 4u {
        v = vec3f(c.a);
        c.a = 1.0;
    } else if params.channels == 5u {
        v = mix(v * c.a, vec3f(1.0, 0.0, 0.0), 0.5 * (1.0 - c.a));
        c.a = 1.0;
    } else if params.channels == 6u {
        // Match viewer.metal: classify the nearest pre-map floating-point
        // texel in linear light, never the clipped 8-bit presentation texel.
        // Linux presents the SDR view, whose peak is 1.0 in Rec. 709.
        let size = vec2f(textureDimensions(source));
        let at = vec2u(clamp(floor(uv * size), vec2f(0.0), size - vec2f(1.0)));
        let r = textureLoad(source, at, 0);
        var e = vec3f(0.0);
        if r.a > 0.0 {
            e = r.rgb / r.a;
        }
        let l = vec3f(dec(e.r), dec(e.g), dec(e.b));
        let over = max(l.r, max(l.g, l.b)) > 1.0005;
        let outside = min(l.r, min(l.g, l.b)) < -0.0005;
        if over {
            v = mix(v, vec3f(1.0, 0.0, 1.0), 0.6);
        }
        if outside {
            v = mix(v, vec3f(0.0, 1.0, 1.0), 0.6);
        }
    }
    return vec4f(v * c.a, c.a);
}
