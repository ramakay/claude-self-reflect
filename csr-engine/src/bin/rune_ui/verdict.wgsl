// Project onto each half of the figure eight separately. Compositing only
// the crossing keeps its depth without discontinuities in the outer glow.
struct Strand {
    d2:f32,
    arc:f32,
    depth:f32,
    offset:f32,
    ny:f32,
}

fn shade(hit:Strand,total:f32,ratio:f32,dark:bool,aa:f32,x:f32)->vec4f {
    let s=hit.arc/total;
    let radius=0.090+0.018*hit.depth;
    let body=1.-smoothstep(radius-aa,radius+aa,sqrt(hit.d2));
    let t=clamp(hit.offset/radius,-1.,1.);
    let light=clamp(0.52+0.48*(-0.74*hit.ny*t+0.55*sqrt(max(0.,1.-t*t))),0.,1.);
    let sheen=exp(-70.*pow(abs(t+hit.ny*0.54),2.0));
    let track=select(vec3f(0.28,0.45,0.69),vec3f(0.38,0.56,0.90),dark);
    let mint=select(vec3f(0.,0.54,0.59),vec3f(0.13,0.94,0.87),dark);
    let progress=smoothstep(0.,0.014,s)*(1.-smoothstep(ratio-0.006,ratio+0.006,s));
    let coverage=select(progress,1.,ratio>=1.)*step(0.00001,ratio);
    let shadow=1.-0.48*(1.-smoothstep(0.0,0.36,x))*step(hit.depth,0.);
    let gleam=pow(max(0.,cos(6.283185*s-(u_rune.time+rune_param(2u))*1.09)),18.);
    let pigment=mix(track*(0.60+0.22*hit.depth),mint,coverage);
    let rgb=(pigment*(0.54+light*0.69)+0.15*sheen+0.23*gleam)*shadow;
    let haze=exp(-67.*hit.d2)*0.24;
    if (rune_param(3u)>0.5) {
        let groove=select(vec3f(0.70,0.75,0.72),vec3f(0.27,0.32,0.30),dark);
        let warm=vec3f(0.996,0.431,0.243);
        let soft=mix(groove,warm,coverage)*(0.82+light*0.24)+0.10*sheen;
        return rune_from_srgb(vec4f(soft,body));
    }
    return rune_from_srgb(vec4f(mix(track,rgb,body),body+(1.-body)*haze));
}

@fragment fn fs_main(v:RuneShaderIn)->@location(0) vec4f {
    let ratio=rune_param(0u);
    let dark=rune_param(1u)>0.5;
    let p=(v.uv-0.5)*vec2f(2.48,1.27);
    var front=Strand(90.,0.,0.,0.,0.);
    var back=front;
    var length_so_far=0.0;
    var rot=vec2f(-1.0,0.0);
    var last=rot;
    for(var i=0;i<64;i++){
        let prior=rot;
        rot=rot*0.99518473+vec2f(rot.y,-rot.x)*0.09801714;
        let next=vec2f(rot.x,0.84*rot.x*rot.y);
        let edge=next-last;
        let len=length(edge);
        let along=clamp(dot(p-last,edge)/(len*len),0.,1.);
        let delta=p-last-edge*along;
        let d2=dot(delta,delta);
        if(d2<select(back.d2,front.d2,i<32)){
            let r=mix(prior,rot,along);
            let n=normalize(vec2f(0.84*(r.x*r.x-r.y*r.y),r.y));
            let hit=Strand(d2,length_so_far+along*len,r.y,dot(delta,n),n.y);
            if(i<32){front=hit;}else{back=hit;}
        }
        length_so_far+=len;
        last=next;
    }
    let aa=1.25/u_rune.pixel_size.y;
    let x=abs(p.x);
    let above=shade(front,length_so_far,ratio,dark,aa,x);
    let below=shade(back,length_so_far,ratio,dark,aa,x);
    let joined=select(below,above,front.d2<back.d2);
    return mix(above+below*(1.-above.a),joined,smoothstep(0.22,0.50,x));
}
