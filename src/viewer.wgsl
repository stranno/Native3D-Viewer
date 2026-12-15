struct Camera { view_proj: mat4x4<f32>, eye: vec4<f32>, options: vec4<f32>, relief: vec4<f32>, relief_half: vec4<f32>, }
struct Material { color: vec4<f32>, params: vec4<f32>, }
@group(0) @binding(0) var<uniform> camera: Camera;
struct LayerPalette { bands: array<vec4<f32>,64>, }
@group(0) @binding(1) var<uniform> layer_palette: LayerPalette;
// Binary search the physical-height bands using interpolated position.
// A uniform branch keeps the original shading path when disabled.
fn layer_rgb(y:f32,count:u32)->vec3<f32> {
    var lo=0u;
    var hi=min(count,64u);
    loop {
        if hi-lo<=1u {break;}
        let mid=(lo+hi)/2u;
        if y>layer_palette.bands[mid].w {lo=mid;} else {hi=mid;}
    }
    return layer_palette.bands[lo].xyz;
}
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var tex_sampler: sampler;
@group(1) @binding(2) var<uniform> material: Material;
struct In { @location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) color: vec4<f32>, }
struct Out { @builtin(position) clip: vec4<f32>, @location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) color: vec4<f32>, }
@vertex fn vs_main(v: In)->Out { var o:Out; o.clip=camera.view_proj*vec4(v.p,1.0); o.p=v.p; o.n=v.n; o.uv=v.uv; o.color=v.color; return o; }
// A second vertex layout for opaque 3MF geometry. Restore the exact
// constants omitted from its buffers; the fragment shader is shared.
struct In3mf { @location(0) p: vec3<f32>, @location(1) n: vec3<f32>, @location(3) rgb: vec3<f32>, }
@vertex fn vs_3mf(v: In3mf)->Out {
    var o:Out;
    o.clip=camera.view_proj*vec4(v.p,1.0); o.p=v.p; o.n=v.n;
    o.uv=vec2(0.0); o.color=vec4(v.rgb,1.0); return o;
}
// Optional compact palette path: decode before interpolation in linear space.
struct InPacked { @location(0) p:vec3<f32>, @location(1) oct:vec2<f32>, @location(3) rgba:vec4<f32>, }
fn decode_oct(e:vec2<f32>)->vec3<f32> {
    var n=vec3(e,1.0-abs(e.x)-abs(e.y));
    if n.z<0.0 {
        n=vec3((vec2(1.0)-abs(e.yx))*select(vec2(-1.0),vec2(1.0),e>=vec2(0.0)),n.z);
    }
    return normalize(n);
}
fn linear_rgb(c:vec3<f32>)->vec3<f32> {
    return select(c/12.92,pow((c+vec3(0.055))/1.055,vec3(2.4)),c>vec3(0.04045));
}
@vertex fn vs_3mf_packed(v:InPacked)->Out {
    var o:Out;
    o.clip=camera.view_proj*vec4(v.p,1.0);o.p=v.p;o.n=select(vec3(0.0),decode_oct(v.oct),v.rgba.a>0.5);
    o.uv=vec2(0.0);o.color=vec4(linear_rgb(v.rgba.rgb),1.0);return o;
}
fn srgb(c:vec3<f32>)->vec3<f32> { let x=max(c,vec3(0.0)); return select(12.92*x,1.055*pow(x,vec3(1.0/2.4))-0.055,x>vec3(0.0031308)); }
@fragment fn fs_main(v:Out,@builtin(front_facing) front:bool)->@location(0) vec4<f32> {
    let sampled=textureSample(tex,tex_sampler,v.uv);
    var base=sampled*material.color*v.color;
    let mode=u32(camera.options.x); let alpha_mode=u32(material.params.x);
    if camera.options.z>1.0 && (mode==0u || mode==1u || mode==5u) {
        base=vec4(layer_rgb(v.p.y,u32(camera.options.z)),1.0);
    }
    var a=1.0;
    if alpha_mode==1u && base.a<camera.options.y*material.params.y {discard;}
    if alpha_mode==2u {a=base.a; if a<0.003 {discard;}}
    let n=normalize(v.n+vec3(0.0000001)); let normal=select(-n,n,front);
    // Grazing directional inspection light. Keep the original material,
    // texture, vertex colors and alpha. No depth pass or screen-space sampling.
    if mode==5u {
        let facing=max(dot(normal,camera.relief.xyz),0.0);
        let ambient=camera.relief.w;
        let shade=ambient+(1.0-ambient)*min(1.0,1.35*facing);
        // Very restrained neutral sheen: even a black pigment can reveal
        // its surface orientation. Not a PBR material or a cast shadow.
        let sheen=0.035*pow(max(dot(normal,camera.relief_half.xyz),0.0),8.0)*facing;
        let rgb=base.rgb*shade+vec3(sheen);
        return vec4(clamp(srgb(rgb),vec3(0.0),vec3(1.0)),a);
    }
    let l=normalize(camera.eye.xyz-v.p+vec3(0.5,0.9,0.1));
    let diffuse=0.34+0.66*max(dot(normal,l),0.0);
    var rgb=base.rgb*diffuse;
    if mode==1u {rgb=base.rgb;} // unlit
    if mode==2u {rgb=vec3(0.63,0.67,0.73)*diffuse;}
    if mode==3u {return vec4(normal*0.5+0.5,a);}
    if mode==4u {let c=(i32(floor(v.uv.x*10.0))+i32(floor(v.uv.y*10.0))) & 1; rgb=vec3(select(0.12,0.8,c==0))*diffuse;}
    return vec4(clamp(srgb(rgb),vec3(0.0),vec3(1.0)),a);
}
