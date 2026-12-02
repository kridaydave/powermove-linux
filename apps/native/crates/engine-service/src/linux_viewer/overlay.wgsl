struct Instance {
    @location(0) quad: vec4f,
    @location(1) geometry: vec4f,
    @location(2) style: vec4f,
    @location(3) fill: vec4f,
    @location(4) stroke: vec4f,
}

struct Raster {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) geometry: vec4f,
    @location(1) @interpolate(flat) style: vec4f,
    @location(2) @interpolate(flat) fill: vec4f,
    @location(3) @interpolate(flat) stroke: vec4f,
}

@vertex
fn vertex(@builtin(vertex_index) i: u32, shape: Instance) -> Raster {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u));
    let at = mix(shape.quad.xy, shape.quad.zw, corner);
    return Raster(vec4f(at, 0., 1.), shape.geometry, shape.style, shape.fill, shape.stroke);
}

fn premultiply(color: vec4f, coverage: f32) -> vec4f {
    return vec4f(color.rgb, 1.) * color.a * coverage;
}

fn coverage(distance: f32) -> f32 {
    return clamp(0.5 - distance, 0., 1.);
}

@fragment
fn fragment(input: Raster) -> @location(0) vec4f {
    let delta = input.position.xy - input.geometry.xy;
    let kind = input.style.x;
    let radius = input.style.y;
    if kind == 0. {
        let segment = input.geometry.zw - input.geometry.xy;
        let at = clamp(dot(delta, segment) / max(dot(segment, segment), 0.00001), 0., 1.);
        return premultiply(input.fill, coverage(length(delta - at * segment) - radius));
    }
    if kind == 3. {
        let axis = input.geometry.zw / max(length(input.geometry.zw), 0.00001);
        let along = -dot(delta, axis);
        let across = abs(dot(delta, vec2f(-axis.y, axis.x)));
        let distance = max(along - radius, max(-along, across - along * 0.5));
        return premultiply(input.fill, coverage(distance));
    }
    let distance = select(max(abs(delta.x), abs(delta.y)), length(delta), kind == 2.) - radius;
    let half_stroke = input.style.z / 2.;
    let fill = premultiply(input.fill, coverage(distance));
    let stroke = premultiply(input.stroke, coverage(abs(distance) - half_stroke));
    return stroke + fill * (1. - stroke.a);
}
