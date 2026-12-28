// One drop splits into the page's surfaces, joined by necks while they are close,
// overshoots by about a percent and settles. Only its edges are drawn, over the
// real page, and they fade. Lit from the top left like the resting cards.
// params: 0 = (t, drops, light alpha, shade alpha), 1 = ground, 2 = light,
// 3 = shade, 4.. = surfaces as (x, y, width, height) in points.
fn box_sdf(p: vec2f, half: vec2f, r: f32) -> f32 {
    let q = abs(p) - half + vec2f(r);
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
fn settle(x: f32) -> f32 {
    let u = clamp(x, 0.0, 1.0) - 1.0;
    return 1.0 + 1.9 * u * u * u + 0.9 * u * u;
}
fn surfaces(xy: vec2f, t: f32, n: i32, centre: vec2f, seed: f32) -> f32 {
    var d = 100000.0;
    let born = smoothstep(0.0, 0.12, t);
    for (var i = 0; i < n; i++) {
        let rc = u_rune.params[4 + i];
        let lag = 0.14 * f32(i) / max(f32(n - 1), 1.0);
        let e = settle((t - 0.14 - lag) / 0.56);
        let target_centre = rc.xy + rc.zw * 0.5;
        let c = mix(centre, target_centre, e);
        let drop_half = vec2f(seed * born);
        let half = mix(drop_half, rc.zw * 0.5, vec2f(e));
        let r = mix(seed * born, min(22.0, min(half.x, half.y)), clamp(e, 0.0, 1.0));
        let sd = box_sdf(xy - c, half, max(r, 0.0));
        let k = mix(44.0, 0.01, smoothstep(0.35, 0.95, e));
        let m = clamp(0.5 + 0.5 * (d - sd) / k, 0.0, 1.0);
        d = mix(d, sd, m) - k * m * (1.0 - m);
    }
    return d;
}
@fragment fn fs_main(v: RuneShaderIn) -> @location(0) vec4f {
    let p = u_rune.params[0];
    let t = p.x;
    let n = i32(p.y);
    let size = u_rune.size;
    let xy = v.uv * size;
    let centre = vec2f(size.x * 0.5, size.y * 0.4);
    let seed = min(size.x, size.y) * 0.11;
    let light = u_rune.params[2].rgb;
    let shade = u_rune.params[3].rgb;
    let d = surfaces(xy, t, n, centre, seed);
    let cast_shade = p.w * (1.0 - smoothstep(-7.0, 13.0, surfaces(xy - vec2f(5.0, 6.0), t, n, centre, seed)));
    let cast_light = p.z * (1.0 - smoothstep(-7.0, 11.0, surfaces(xy + vec2f(4.0, 4.0), t, n, centre, seed)));
    // Only the light and the shade of the moving surfaces are drawn, never their faces: the page
    // under them is readable from its first frame.
    let relief = cast_light + cast_shade - cast_light * cast_shade;
    let rgb = mix(light, shade, cast_shade / max(cast_light + cast_shade, 0.001));
    let alpha = 0.7 * relief * smoothstep(-0.7, 0.7, d) * (1.0 - smoothstep(0.66, 0.96, t));
    // Straight colour: `rune_from_srgb` premultiplies. Doing it here too
    // darkened the ground through the whole fade.
    return rune_from_srgb(vec4f(rgb, alpha));
}
