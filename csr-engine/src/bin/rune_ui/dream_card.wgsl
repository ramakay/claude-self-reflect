// A tiny constellation for each subject, with the orbit and horizon tied to its id.
fn rand2(p:vec2f)->f32{
    let q=fract(vec3f(p.xyx)*vec3f(0.1031,0.1030,0.0973));
    let v=q+dot(q,q.yzx+33.33);
    return fract((v.x+v.y)*v.z);
}
fn line_dist(p:vec2f,a:vec2f,b:vec2f)->f32{
    let e=b-a;
    return length(p-a-e*clamp(dot(p-a,e)/dot(e,e),0.,1.));
}
fn sign_dist(q:vec2f,kind:f32)->f32{
    let p=vec2f(abs(q.x),q.y);
    if(kind<0.5){
        let diamond=abs(p.x*0.5+abs(q.y+0.27)-0.27)*0.9;
        let shelf=abs(abs(q.y+0.5*p.x-0.41)-0.135)*0.9;
        return min(diamond,max(shelf,p.x-0.54));
    }
    if(kind<1.5){
        return min(abs(length(q)-0.56),min(line_dist(q,vec2f(-0.27,0.),vec2f(-0.06,0.2)),line_dist(q,vec2f(-0.06,0.2),vec2f(0.28,-0.19))));
    }
    if(kind<2.5){
        return min(abs(length(q+0.12)-0.4),line_dist(q,vec2f(0.17),vec2f(0.51)));
    }
    if(kind<3.5){
        let rings=min(abs(length(q+vec2f(0.,0.40))-0.14),abs(length(p-vec2f(0.43,0.32))-0.14));
        return min(rings,min(line_dist(p,vec2f(0.08,-0.27),vec2f(0.36,0.20)),line_dist(p,vec2f(0.,0.32),vec2f(0.29,0.32))));
    }
    if(kind<4.5){
        return min(max(abs(length(q-vec2f(0.,0.12))-0.56),p.y-0.26),line_dist(q,vec2f(0.,0.14),vec2f(0.25,-0.14)));
    }
    let f=abs(q);
    return abs(length(max(vec2f(0.56)-f,vec2f(0.)))-0.56)+max(0.,max(f.x,f.y)-0.56);
}
@fragment fn fs_main(v:RuneShaderIn)->@location(0) vec4f {
    let m=u_rune.params[0];
    let small=rune_param(4u)>0.5;
    let time=(u_rune.time+rune_param(8u))*rune_param(5u);
    let s=u_rune.size;
    let uv=v.uv;
    let seed=m.y*6.28318;
    let dawn=smoothstep(0.31,0.68,m.z);
    let tint=mix(vec3f(0.19,0.82,0.91),vec3f(1.,0.59,0.24),dawn);
    let center=vec2f(select(0.51,0.68,small),0.39);
    let q=(uv-center)*s/(s.y*0.36);
    let glow=exp(-dot(q,q)*0.54);
    var rgb=mix(vec3f(0.036,0.065,0.19),vec3f(0.25,0.105,0.21),dawn);
    let h=uv.y+0.13*sin(uv.x*4.6+seed+0.15*time);
    rgb+=mix(vec3f(0.33,0.36,0.67),vec3f(0.80,0.42,0.28),dawn)*smoothstep(0.,0.92,h);
    let belt=h-0.48+0.08*sin(8.1*uv.x+seed+0.14*time);
    rgb+=tint*(0.36*exp(-31.*belt*belt)+0.20*glow);
    let point=uv*s/19.+m.y*7.;
    let star=rand2(floor(point));
    let delta=fract(point)-vec2f(0.18+0.65*star,0.5+0.33*sin(star*141.));
    rgb+=smoothstep(0.52,0.9,star)*exp(-dot(delta,delta)*310.)*(0.67+0.33*sin(time*1.4+star*43.));
    for(var j=0;j<4;j++){
        let i=f32(j);
        let x=uv.x+i*2.1+seed*0.14;
        let ridge=0.595+0.082*i+0.074*sin(x*6.+seed)+0.031*sin(14.*x+seed)+0.008*sin(43.*x);
        let d=uv.y-ridge;
        let rock=mix(vec3f(0.12,0.29,0.47),vec3f(0.46,0.18,0.20),dawn)*(1.-i*0.20);
        rgb=mix(rgb,rock+0.16*tint*exp(-abs(d)*29.),smoothstep(-0.004,0.004,d));
        rgb+=0.14*tint*exp(-abs(d)*240.);
    }
    let a=seed+0.21*time;
    let r=length(q);
    let halo=abs(r-0.84);
    rgb=mix(rgb,vec3f(0.05,0.09,0.24),0.43*(1.-smoothstep(0.82,0.86,r)));
    rgb+=vec3f(0.42,0.52,0.61)*exp(-halo*80.);
    let dotd=length(q-0.84*vec2f(cos(a),sin(a)));
    let d=min(sign_dist(q,m.x),dotd-0.026);
    let aa=2.5/u_rune.pixel_size.y;
    rgb+=tint*0.51*exp(-abs(d)*13.);
    rgb=mix(rgb,vec3f(1.,0.995,0.93),1.-smoothstep(0.023-aa,0.029+aa,d));
    rgb+=(rand2(floor(v.uv*u_rune.pixel_size))-0.5)*0.052;
    if small {rgb*=0.46+0.54*smoothstep(0.30,0.62,uv.x);}
    if m.w>0.5 {rgb=mix(rgb,vec3f(dot(rgb,vec3f(0.22,0.70,0.08))),0.66)*0.51+vec3f(0.036,0.046,0.078);}
    return rune_from_srgb(vec4f(rgb,1.));
}
