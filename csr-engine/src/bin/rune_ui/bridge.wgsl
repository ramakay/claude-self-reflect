// Keep the recessed texture, tinting just its floor. The glyphs and names
// above this layer stay native, including when the shader is unavailable.
@fragment fn fs_main(v:RuneShaderIn)->@location(0) vec4f {
    let src=rune_sample_srgb(v.uv);
    let t=(u_rune.time+rune_param(1u))*0.2617994;
    let p=v.uv;
    let xy=p+vec2f(0.038*sin(6.0*p.y-t)+0.016*sin(24.0*p.y+2.0*t),0.12*sin(7.0*p.x+t));
    let l=(xy-vec2f(0.16+0.055*sin(t),0.36))/vec2f(0.42,0.76);
    let r=(xy-vec2f(0.81-0.04*sin(t),0.66))/vec2f(0.39,0.72);
    let dark=rune_param(0u)>0.5;
    let blue=select(vec3f(-0.245,-0.117,0.043),vec3f(0.036,0.112,0.278),dark);
    let cyan=select(vec3f(-0.246,0.023,0.046),vec3f(-0.035,0.186,0.202),dark);
    let pools=blue*(1.-smoothstep(0.03,1.5,dot(l,l)))+cyan*(1.-smoothstep(0.09,1.5,dot(r,r)));
    return rune_from_srgb(vec4f(src.rgb+pools,src.a));
}
