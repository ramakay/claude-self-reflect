// The dreamer's picture: one drop parts into a crescent moon and a small star.
// The end state (progress 1) is what rests on screen; it is drawn once.
// params: 0 = (progress, 0, 0, 0). Output is straight colour on transparency.
fn star_sdf(q: vec2f, r: f32) -> f32 {
    let a = abs(q) / r;
    return (pow(pow(a.x, 0.6) + pow(a.y, 0.6), 1.0 / 0.6) - 1.0) * r * 0.55;
}
@fragment fn fs_main(v: RuneShaderIn) -> @location(0) vec4f {
    let size = u_rune.size;
    let xy = v.uv * size;
    let p = clamp(u_rune.params[0].x, 0.0, 1.0);
    let e = p * p * (3.0 - 2.0 * p);
    let big = min(size.y * 0.32, size.x * 0.24);
    let centre = vec2f(size.x * 0.5 - big * 0.45 * e, size.y * 0.52);
    let disc = length(xy - centre) - big;
    let bite_at = centre + mix(vec2f(2.3, -1.5), vec2f(0.52, -0.30), vec2f(e)) * big;
    let bite = length(xy - bite_at) - big * 0.84;
    let moon = max(disc, -bite);
    let at = centre + vec2f(1.55, -0.30) * big * e;
    let round = length(xy - at) - big * 0.30;
    let spark = star_sdf(xy - at, big * 0.62);
    let star = mix(round, spark, smoothstep(0.55, 1.0, e));
    // A neck holds the two together while they are close, then lets go.
    let k = max(mix(big * 0.8, 0.01, smoothstep(0.15, 0.85, e)), 0.01);
    let m = clamp(0.5 + 0.5 * (moon - star) / k, 0.0, 1.0);
    let d = mix(moon, star, m) - k * m * (1.0 - m);
    let inside = 1.0 - smoothstep(-0.7, 0.7, d);
    // The glow reaches the tile's own colour before the art box ends.
    let edge = min(min(xy.x, size.x - xy.x), min(xy.y, size.y - xy.y));
    let fade = smoothstep(0.0, size.y * 0.22, edge);
    let glow = exp(-max(d, 0.0) / (big * 0.40)) * 0.20 * fade * (1.0 - inside);
    let tone = clamp(((xy.x - centre.x) + (xy.y - centre.y)) / (big * 2.0) + 0.45, 0.0, 1.0);
    let rgb = mix(vec3f(1.0, 0.70, 0.54), vec3f(0.996, 0.40, 0.21), tone);
    return rune_from_srgb(vec4f(rgb, inside + glow));
}
