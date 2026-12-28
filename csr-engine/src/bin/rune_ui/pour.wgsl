// Tangerine pours into a pill from the left behind a wavy front.
// params: 0 = (progress, 0, 0, 0), 1 = light tangerine, 2 = tangerine.
@fragment fn fs_main(v: RuneShaderIn) -> @location(0) vec4f {
    let size = u_rune.size;
    let xy = v.uv * size;
    let p = u_rune.params[0].x;
    let e = p * p * (3.0 - 2.0 * p);
    let r = size.y * 0.5;
    let q = abs(xy - size * 0.5) - size * 0.5 + vec2f(r);
    let pill = length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
    let amp = min(size.y * 0.13, 6.0) * (1.0 - e * e * e);
    let front = e * (size.x + 2.0 * amp) - amp + amp * sin(v.uv.y * 6.2831853 + p * 8.0);
    let inside = (1.0 - smoothstep(-0.6, 0.6, pill)) * (1.0 - smoothstep(-0.8, 0.8, xy.x - front));
    let rgb = mix(u_rune.params[1].rgb, u_rune.params[2].rgb, clamp(v.uv.x * 0.7 + v.uv.y * 0.3, 0.0, 1.0));
    // Straight colour: `rune_from_srgb` premultiplies.
    return rune_from_srgb(vec4f(rgb, inside));
}
