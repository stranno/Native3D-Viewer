//! Read-only 3MF package reader. Geometry is imported before any slicer operation.
use crate::{model::{Material, Mesh, Model, Vertex}, step::linear};
use anyhow::{anyhow, bail, Context, Result};
use glam::{Mat3, Mat4, Vec3, Vec4};
use roxmltree::{Document, Node};
use serde_json::Value;
use std::{collections::{BTreeMap, HashMap, HashSet}, fs::File, io::Read, path::{Path,PathBuf}};
use zip::ZipArchive;

type Color = [u8;4];
const NEUTRAL: Color = [190,195,205,255];
const MIB:u64 = 1024*1024;
const MAX_ENTRY:u64 = 256*MIB; // Non-geometry metadata and relationships.
const MAX_MODEL_ENTRY:u64 = 1024*MIB;
const MAX_MODEL_TOTAL:u64 = 2048*MIB;
const MAX_TRIANGLES:usize = 12_000_000;

#[derive(Default)]
pub struct Project {
    pub metadata: BTreeMap<String,String>,
    pub settings: BTreeMap<String,String>,
    pub filaments: Vec<Filament>,
    pub plates: Vec<String>,
    pub details: Vec<(String,String)>,
    pub slice_details: Vec<(String,String)>,
    pub archive: PathBuf,
    pub model_pictures: Vec<String>,
    pub profile_pictures: Vec<String>,
    pub source_faces: usize,
    pub painted_faces: usize,
    pub rendered_faces: usize,
    pub decoded_faces: usize,
    pub indexed_vertices: usize,
    pub degenerate_faces: usize,
    pub model_xml_bytes: u64,
    pub model_xml_ms: f64,
    pub layer_colors: Option<LayerColors>,
    pub layer_color_note: Option<String>,
}
// Shared, opaque height palette. The GPU gets normalized Y thresholds while
// the UI retains the exact millimeter boundaries from the print profile.
pub const MAX_LAYER_BANDS: usize = 64;
#[derive(Clone, Debug, PartialEq)]
pub struct LayerBand { pub start_mm: f32, pub color: Color, pub slot: usize }
#[derive(Clone, Debug)]
pub struct LayerColors {
    pub bands: Vec<LayerBand>,
    pub plate_count: usize,
    pub gpu_bands: [[f32;4]; MAX_LAYER_BANDS],
}
#[derive(Clone)]
pub struct Filament { pub color:Option<[u8;4]>, pub kind:String, pub profile:String }
#[derive(Clone,Debug,PartialEq)]
struct Reference { path:String, id:u32, matrix:Mat4 }
#[derive(Debug,PartialEq)]
struct Face { v:[usize;3], pid:Option<u32>, prop:[Option<usize>;3], paint:Option<String> }
#[derive(Debug,PartialEq)]
struct Object { name:String, pid:Option<u32>, pindex:Option<usize>, positions:Vec<Vec3>, faces:Vec<Face>, components:Vec<Reference> }
#[derive(Debug,PartialEq)]
struct Part { unit:f32, objects:HashMap<u32,Object>, colors:HashMap<u32,Vec<Color>>, build:Vec<Reference>, metadata:BTreeMap<String,String> }
#[derive(Default)]
struct Assignments { objects:HashMap<u32,(String,Option<usize>)>, parts:HashMap<(u32,u32),(String,Option<usize>)>, non_model:HashSet<(u32,u32)>, plate_objects:BTreeMap<u32,HashSet<u32>> }
fn tag(n:Node<'_,'_>, name:&str)->bool { n.is_element() && n.tag_name().name()==name }
fn opt<T:std::str::FromStr>(n:Node<'_,'_>, k:&str)->Option<T> { n.attribute(k).and_then(|v|v.parse().ok()) }
fn hex_color(s:&str)->Option<Color> {
    let s=s.strip_prefix('#')?;
    if !s.is_ascii() || (s.len()!=6 && s.len()!=8) {return None;}
    let mut c=[255;4];
    for (i, pair) in s.as_bytes().chunks_exact(2).enumerate() { c[i]=u8::from_str_radix(std::str::from_utf8(pair).ok()?,16).ok()?; }
    Some(c)
}
fn color_linear(c:Color)->[f32;4] {
    // Same conversion as before; avoid repeated powf for the 8-bit palette.
    static LUT: std::sync::OnceLock<[f32;256]> = std::sync::OnceLock::new();
    let t=LUT.get_or_init(||std::array::from_fn(|i|linear(i as f32/255.)));
    [t[c[0] as usize],t[c[1] as usize],t[c[2] as usize],1.]
}
fn package_path(base:&str, target:&str)->Result<String> {
    let target=target.replace('\\',"/");
    if target.contains(':') || target.contains('?') || target.contains('#') {bail!("Unsupported external 3MF resource: {target}");}
    let joined=if target.starts_with('/') {target} else if let Some((dir,_))=base.rsplit_once('/') {format!("{dir}/{target}")} else {target};
    let mut parts=Vec::new();
    for p in joined.split('/') {match p {""|"."=>{},".."=>{if parts.pop().is_none(){bail!("Invalid 3MF package path");}},_=>parts.push(p)}}
    Ok(parts.join("/"))
}
fn check_entry_size(path:&str,size:u64,limit:u64)->Result<()> {
    if size>limit {bail!("3MF entry exceeds size limit: {path} ({:.1} MiB; limit {:.1} MiB)",size as f64/MIB as f64,limit as f64/MIB as f64);}
    Ok(())
}
fn read_entry_limited(z:&mut ZipArchive<File>, path:&str, limit:u64)->Result<Option<Vec<u8>>> {
    let mut f=match z.by_name(path) {Ok(f)=>f,Err(zip::result::ZipError::FileNotFound)=>return Ok(None),Err(e)=>return Err(e.into())};
    check_entry_size(path,f.size(),limit)?;
    let mut data=Vec::new();
    // Reserve the advertised size fallibly and still bound the actual decompression.
    data.try_reserve_exact(f.size() as usize).with_context(||format!("Insufficient memory for 3MF entry {path}"))?;
    (&mut f).take(limit+1).read_to_end(&mut data)?;
    check_entry_size(path,data.len() as u64,limit)?;
    Ok(Some(data))
}
fn read_entry(z:&mut ZipArchive<File>, path:&str)->Result<Option<Vec<u8>>> {
    read_entry_limited(z,path,MAX_ENTRY)
}

fn matrix(value:Option<&str>, unit:f32)->Result<Mat4> {
    let Some(s)=value else{return Ok(Mat4::IDENTITY)};
    let a:Vec<f32>=s.split_whitespace().map(str::parse::<f32>).collect::<std::result::Result<_,_>>()?;
    if a.len()!=12 || a.iter().any(|x|!x.is_finite()) {bail!("Invalid 3MF transform");}
    Ok(Mat4::from_cols(Vec4::new(a[0],a[1],a[2],0.),Vec4::new(a[3],a[4],a[5],0.),Vec4::new(a[6],a[7],a[8],0.),Vec4::new(a[9]*unit,a[10]*unit,a[11]*unit,1.)))
}
// The model XML is consumed directly from the ZIP entry. Only the compact
// geometry structures survive parsing; metadata XML still uses roxmltree.
use quick_xml::{Reader, events::{BytesStart, Event}, encoding::Decoder};
use std::io::{BufRead, BufReader};
use std::borrow::Cow;

fn xml_attr<'a>(e:&'a BytesStart<'_>, key:&[u8], local:bool, decoder:Decoder)->Result<Option<Cow<'a,str>>> {
    for a in e.attributes() {
        let a=a?;
        let name=a.key.as_ref();
        let name=if local {name.rsplit(|&b|b==b':').next().unwrap_or(name)}else{name};
        if name==key {
            // Return owned text: the attribute's Cow may itself own bytes.
            return Ok(Some(Cow::Owned(a.decode_and_unescape_value(decoder)?.into_owned())));
        }
    }
    Ok(None)
}
fn xml_req<T:std::str::FromStr>(e:&BytesStart<'_>,key:&[u8],d:Decoder)->Result<T>{
    xml_attr(e,key,false,d)?.and_then(|v|v.parse().ok()).with_context(||format!("Invalid 3MF attribute {}",String::from_utf8_lossy(key)))
}
fn xml_opt<T:std::str::FromStr>(e:&BytesStart<'_>,key:&[u8],d:Decoder)->Result<Option<T>>{
    Ok(xml_attr(e,key,false,d)?.and_then(|v|v.parse().ok()))
}
fn stream_ref(e:&BytesStart<'_>,path:&str,unit:f32,d:Decoder)->Result<Reference>{
    Ok(Reference{path:match xml_attr(e,b"path",true,d)?{Some(p)=>package_path(path,&p)?,None=>path.to_owned()},id:xml_req(e,b"objectid",d)?,matrix:matrix(xml_attr(e,b"transform",false,d)?.as_deref(),unit)?})
}
// Numeric geometry is read in a single attribute pass without allocating
// strings for ordinary coordinates or indices.
fn stream_vertex(e:&BytesStart<'_>,unit:f32,d:Decoder)->Result<Vec3>{
    let mut xyz=[None;3];
    for a in e.attributes(){let a=a?;let i=match a.key.as_ref(){b"x"=>0,b"y"=>1,b"z"=>2,_=>continue};
        xyz[i]=a.decode_and_unescape_value(d)?.parse::<f32>().ok();}
    let [Some(x),Some(y),Some(z)]=xyz else{bail!("Invalid 3MF vertex coordinates")};
    let p=Vec3::new(x,y,z)*unit;if !p.is_finite(){bail!("Invalid 3MF vertex")}Ok(p)
}
fn stream_face(e:&BytesStart<'_>,d:Decoder)->Result<Face>{
    let mut v=[None;3];let mut pid=None;let mut prop=[None;3];let mut paint=None;let mut mmu=None;
    for a in e.attributes(){let a=a?;let key=a.key.as_ref();
        match key {
            b"v1"|b"v2"|b"v3"=>v[(key[1]-b'1') as usize]=a.decode_and_unescape_value(d)?.parse::<usize>().ok(),
            b"pid"=>pid=a.decode_and_unescape_value(d)?.parse::<u32>().ok(),
            b"p1"|b"p2"|b"p3"=>prop[(key[1]-b'1') as usize]=a.decode_and_unescape_value(d)?.parse::<usize>().ok(),
            _=>match key.rsplit(|&b|b==b':').next().unwrap_or(key){
                b"paint_color"=>paint=Some(a.decode_and_unescape_value(d)?.into_owned()),
                b"mmu_segmentation"=>mmu=Some(a.decode_and_unescape_value(d)?.into_owned()),_=>{}
            }
        }
    }
    let [Some(a),Some(b),Some(c)]=v else{bail!("Invalid 3MF triangle indices")};
    Ok(Face{v:[a,b,c],pid,prop,paint:paint.or(mmu).filter(|s|!s.is_empty())})
}
#[derive(Clone,Copy,PartialEq,Eq)]
enum Element {Model,Metadata,Resources,Colors,Object,Mesh,Vertices,Triangles,Components,Build,Other}
struct PartParser<'a>{
    path:&'a str, part:Part, stack:Vec<Element>, root_seen:bool,
    object:Option<(u32,Object)>, colors:Option<(u32,Vec<Color>)>, metadata:Option<(String,String)>,
}
impl<'a> PartParser<'a>{
    fn new(path:&'a str)->Self{Self{path,part:Part{unit:1.,objects:HashMap::new(),colors:HashMap::new(),build:vec![],metadata:BTreeMap::new()},stack:vec![],root_seen:false,object:None,colors:None,metadata:None}}
    fn start(&mut self,e:&BytesStart<'_>,d:Decoder)->Result<()> {
        use Element::{Model,Metadata,Resources,Colors,Object as ObjectTag,Mesh,Vertices,Triangles,Components,Build,Other};
        if self.stack.len()>=256{bail!("3MF XML nesting limit exceeded")}
        let local=e.local_name();let name=local.as_ref();let parent=self.stack.last().copied();
        let kind=match (parent,name){
            (None,b"model") if !self.root_seen=>{
                self.root_seen=true;
                self.part.unit=match xml_attr(e,b"unit",false,d)?.as_deref().unwrap_or("millimeter"){
                    "micron"=>0.001,"millimeter"=>1.,"centimeter"=>10.,"inch"=>25.4,"foot"=>304.8,"meter"=>1000.,s=>bail!("Unknown 3MF unit {s}")};Model
            },
            (None,_)=>bail!("Not a single 3MF model document: {}",self.path),
            (Some(Model),b"metadata")=>{self.metadata=xml_attr(e,b"name",false,d)?.map(|s|(s.into_owned(),String::new()));Metadata},
            (Some(Model),b"resources")=>Resources,
            (Some(Model),b"build")=>Build,
            (Some(Resources),b"basematerials"|b"colorgroup")=>{self.colors=Some((xml_req(e,b"id",d)?,vec![]));Colors},
            (Some(Colors),b"base"|b"color")=>{
                let c=xml_attr(e,b"displaycolor",false,d)?.or(xml_attr(e,b"color",false,d)?).as_deref().and_then(hex_color).unwrap_or(NEUTRAL);
                self.colors.as_mut().context("Color group missing")?.1.push(c);Other
            },
            (Some(Resources),b"object")=>{
                self.object=Some((xml_req(e,b"id",d)?,Object{name:xml_attr(e,b"name",false,d)?.unwrap_or_default().into_owned(),pid:xml_opt(e,b"pid",d)?,pindex:xml_opt(e,b"pindex",d)?,positions:vec![],faces:vec![],components:vec![]}));ObjectTag
            },
            (Some(ObjectTag),b"mesh")=>Mesh,
            (Some(ObjectTag),b"components")=>Components,
            (Some(Mesh),b"vertices")=>Vertices,
            (Some(Mesh),b"triangles")=>Triangles,
            (Some(Vertices),b"vertex")=>{
                let obj=&mut self.object.as_mut().context("Vertex outside object")?.1;
                // Bound the vertex count as well as the existing triangle limit.
                if obj.positions.len()>=MAX_TRIANGLES*3{bail!("3MF mesh exceeds vertex limit")}
                obj.positions.push(stream_vertex(e,self.part.unit,d)?);Other
            },
            (Some(Triangles),b"triangle")=>{
                let obj=&mut self.object.as_mut().context("Triangle outside object")?.1;
                if obj.faces.len()>=MAX_TRIANGLES{bail!("3MF mesh exceeds triangle limit")}
                obj.faces.push(stream_face(e,d)?);Other
            },
            (Some(Components),b"component")=>{self.object.as_mut().context("Component outside object")?.1.components.push(stream_ref(e,self.path,self.part.unit,d)?);Other},
            (Some(Build),b"item")=>{self.part.build.push(stream_ref(e,self.path,self.part.unit,d)?);Other},
            _=>Other,
        };self.stack.push(kind);Ok(())
    }
    fn end(&mut self)->Result<()> {
        match self.stack.pop().context("Unexpected 3MF closing element")?{
            Element::Object=>{
                let (id,obj)=self.object.take().context("Missing 3MF object")?;
                if obj.faces.iter().any(|f|f.v.iter().any(|&i|i>=obj.positions.len())){bail!("3MF triangle index out of bounds")}
                if self.part.objects.insert(id,obj).is_some(){bail!("Duplicate 3MF object id {id}")}
            },
            Element::Colors=>{let (id,colors)=self.colors.take().context("Missing 3MF color group")?;self.part.colors.insert(id,colors);},
            Element::Metadata=>{if let Some((name,text))=self.metadata.take(){self.part.metadata.insert(name,text);}},
            _=>{}
        }Ok(())
    }
    fn text(&mut self,text:&str)->Result<()> {
        if self.stack.last()==Some(&Element::Metadata){if let Some((_,s))=&mut self.metadata{
            if s.len().saturating_add(text.len())>16*1024*1024{bail!("3MF model metadata field exceeds 16 MiB")}
            s.push_str(text);
        }}else if self.stack.is_empty()&&!text.trim().is_empty(){bail!("Unexpected text outside 3MF model")}
        Ok(())
    }
}
fn parse_part_stream<R:BufRead>(input:R,path:&str,limit:u64)->Result<(Part,u64)>{
    let mut reader=Reader::from_reader(input);let mut buf=Vec::with_capacity(4096);
    let mut parser=PartParser::new(path);
    loop {
        let event=reader.read_event_into(&mut buf)?;
        check_entry_size(path,reader.buffer_position(),limit)?;
        let decoder=reader.decoder();
        match event {
            Event::Start(e)=>parser.start(&e,decoder)?,
            Event::Empty(e)=>{parser.start(&e,decoder)?;parser.end()?;},
            Event::End(_)=>parser.end()?,
            Event::Text(e)=>{if parser.stack.last()==Some(&Element::Metadata)||parser.stack.is_empty(){parser.text(&e.unescape()?)?;}},
            Event::CData(e)=>{if parser.stack.last()==Some(&Element::Metadata)||parser.stack.is_empty(){parser.text(std::str::from_utf8(e.as_ref())?)?;}},
            Event::DocType(_)=>bail!("DOCTYPE is not supported in 3MF model XML"),
            Event::Eof=>break,
            _=>{}
        }
        buf.clear();
    }
    if !parser.root_seen||!parser.stack.is_empty(){bail!("Incomplete 3MF model XML: {path}")}
    Ok((parser.part,reader.buffer_position()))
}
fn read_model_part(z:&mut ZipArchive<File>,path:&str,limit:u64)->Result<(Part,u64)>{
    let mut file=z.by_name(path).with_context(||format!("3MF model part not found: {path}"))?;
    check_entry_size(path,file.size(),limit)?;
    let expected=file.size();
    let mut bounded=(&mut file).take(limit+1);
    let input=BufReader::with_capacity(128*1024,&mut bounded);
    let (part,_)=parse_part_stream(input,path,limit)?;
    let actual=limit+1-bounded.limit();
    check_entry_size(path,actual,limit)?;
    if actual!=expected{bail!("3MF model XML size mismatch: {path} (expected {expected}, read {actual})")}
    Ok((part,actual))
}
fn value_string(v:&Value)->String { match v {Value::String(s)=>s.clone(),Value::Array(a)=>a.iter().map(value_string).collect::<Vec<_>>().join(", "),_=>v.to_string()} }
fn values(v:Option<&Value>)->Vec<String> {match v {Some(Value::Array(a))=>a.iter().map(value_string).collect(),Some(Value::String(s))=>s.split(';').map(str::to_owned).collect(),Some(v)=>vec![value_string(v)],None=>vec![]}}
fn parse_settings(data:&[u8], project:&mut Project)->Result<()> {
    let json:Value=serde_json::from_slice(data)?;
    let map=json.as_object().context("Expected project settings object")?;
    for (k,v) in map {project.settings.insert(k.clone(),value_string(v));}
    let colors=values(map.get("filament_colour").or_else(||map.get("filament_color")).or_else(||map.get("extruder_colour")));
    let kinds=values(map.get("filament_type")); let profiles=values(map.get("filament_settings_id"));
    for i in 0..colors.len().max(kinds.len()).max(profiles.len()).min(128) {
        project.filaments.push(Filament{color:colors.get(i).and_then(|s|hex_color(s)),kind:kinds.get(i).cloned().unwrap_or_default(),profile:profiles.get(i).cloned().unwrap_or_default()});
    }
    Ok(())
}
fn meta(n:Node<'_,'_>, key:&str)->Option<String> { n.children().find(|&c|tag(c,"metadata")&&c.attribute("key")==Some(key)).and_then(|c|c.attribute("value")).map(str::to_owned) }
fn parse_model_settings(data:&[u8],project:&mut Project)->Result<Assignments> {
    let doc=Document::parse(std::str::from_utf8(data)?)?;
    let mut a=Assignments::default();
    for n in doc.root_element().children() {
        if tag(n,"object") {
            let Some(id)=opt(n,"id") else{continue};
            let name=meta(n,"name").unwrap_or_default();
            let slot=meta(n,"extruder").and_then(|s|s.parse::<usize>().ok()).filter(|&x|x>0);
            a.objects.insert(id,(name.clone(),slot));
            for p in n.children().filter(|&p|tag(p,"part")) {
                if let Some(pid)=opt(p,"id") {
                    let pname=meta(p,"name").unwrap_or_default();
                    let ps=meta(p,"extruder").and_then(|s|s.parse::<usize>().ok()).filter(|&x|x>0);
                    a.parts.insert((id,pid),(pname,ps));
                    if p.attribute("subtype").is_some_and(|s| matches!(s,"negative_part"|"modifier"|"support_enforcer"|"support_blocker"|"parameter_modifier")) {
                        a.non_model.insert((id,pid));
                    }
                }
            }
            for m in n.descendants().filter(|&m|tag(m,"metadata")) {if let (Some(k),Some(v))=(m.attribute("key"),m.attribute("value")) { if project.details.len()<10000 {project.details.push((format!("Object {id} / {k}"),v.into()));}}}
        } else if tag(n,"plate") {
            let id=meta(n,"plater_id").unwrap_or_else(||(project.plates.len()+1).to_string());
            let name=meta(n,"plater_name").unwrap_or_default();
            let count=n.children().filter(|&c|tag(c,"model_instance")).count();
            project.plates.push(format!("Plate {id} {name} — {count} instance(s)"));
            if let Ok(plate_id)=id.parse::<u32>() {
                let ids=a.plate_objects.entry(plate_id).or_default();
                for instance in n.children().filter(|&c|tag(c,"model_instance")) {
                    if let Some(object_id)=meta(instance,"object_id").and_then(|s|s.parse().ok()) {ids.insert(object_id);}
                }
            }
        }
    }
    Ok(a)
}
// A tool-change height is the TOP of the first layer printed with the new
// filament, not its bottom. Only accept fixed-height schedules that align
// with the declared layer grid; never guess an adaptive layer thickness.
fn layer_start(top: f32, first: f32, height: f32)->Result<f32> {
    if !top.is_finite() || top<=0. {bail!("Invalid layer change height");}
    let n=((top-first)/height).round();
    if n<0. || (top-(first+n*height)).abs()>0.001 {bail!("Layer change is not on the fixed-height layer grid");}
    Ok(if n==0. {0.} else {first+(n-1.)*height})
}
fn layer_schedule(data:&[u8], project:&Project, assign:&Assignments, build:&[Reference])->Result<Option<(Vec<LayerBand>,usize)>> {
    let doc=Document::parse(std::str::from_utf8(data)?)?;
    let root=doc.root_element();
    if !tag(root,"custom_gcodes_per_layer") {bail!("Unknown layer-change XML format");}
    let plates:Vec<_>=root.children().filter(|&n|tag(n,"plate")).collect();
    if plates.is_empty() {return Ok(None);}
    // Ignore pause-only projects. Arbitrary custom commands are never executed.
    if !root.descendants().any(|n|tag(n,"layer") && (matches!(n.attribute("type"),Some("0"|"2")) || n.attribute("gcode")==Some("tool_change"))) {return Ok(None);}
    if project.painted_faces>0 {bail!("Layer colors unavailable for painted geometry");}
    if project.settings.get("print_sequence").is_some_and(|s|s=="by object" || s=="by_object") {bail!("Sequential object printing is not supported by layer colors");}
    if project.settings.get("raft_layers").is_some_and(|s|s.parse::<u32>()!=Ok(0)) {bail!("Layer colors unavailable with a raft");}
    if project.details.iter().any(|(k,_)| [" / layer_height"," / initial_layer_print_height"," / first_layer_height"," / raft_layers"].iter().any(|suffix|k.ends_with(*suffix))) {bail!("Object-specific layer height or raft overrides are not supported");}
    let positive=|keys:&[&str]|->Result<f32>{
        keys.iter().find_map(|k|project.settings.get(*k)).and_then(|s|s.parse::<f32>().ok())
            .filter(|v|v.is_finite() && *v>0.).context("Missing or invalid fixed layer height")
    };
    let first=positive(&["initial_layer_print_height","first_layer_height"])?;
    let height=positive(&["layer_height"])?;
    // A single initial filament must be shared by all printed geometry.
    let mut initial=None;
    for r in build {
        let slot=assign.objects.get(&r.id).and_then(|v|v.1).unwrap_or(1);
        if initial.is_some_and(|v|v!=slot) || assign.parts.iter().any(|((obj,_),(_,s))|*obj==r.id && s.is_some_and(|v|v!=slot)) {bail!("Multiple initial filaments; not a global layer-color project");}
        initial=Some(slot);
    }
    let slot=initial.context("No build objects")?;
    let base=slot_color(project,slot).context("Missing initial filament color")?;
    let mut plate_ids=HashSet::new();
    let mut shared:Option<Vec<LayerBand>>=None;
    for plate in plates {
        let id=plate.children().find(|&n|tag(n,"plate_info")).and_then(|n|opt::<u32>(n,"id")).context("Missing layer-change plate ID")?;
        if id==0 || !plate_ids.insert(id) {bail!("Invalid or duplicate layer-change plate ID");}
        let mode=plate.children().find(|&n|tag(n,"mode")).and_then(|n|n.attribute("value"));
        if !matches!(mode,Some("MultiAsSingle"|"SingleExtruder")) {bail!("Not a global single-filament layer schedule");}
        let mut bands=vec![LayerBand{start_mm:0.,color:base,slot}];
        let mut events=Vec::new();
        for n in plate.children().filter(|&n|tag(n,"layer")) {
            let ty=n.attribute("type");
            // Legacy tool_change marker is only trusted when type is absent.
            let tool=ty==Some("2") || (ty.is_none() && n.attribute("gcode")==Some("tool_change"));
            let manual=ty==Some("0");
            if !tool && !manual {continue;}
            if (tool && mode!=Some("MultiAsSingle")) || (manual && mode!=Some("SingleExtruder")) {bail!("Unsupported combination of layer event and print mode");}
            let s=opt::<usize>(n,"extruder").filter(|&v|v>0 && v<=128).context("Invalid filament slot")?;
            if tool && s>project.filaments.len() {bail!("Layer change references an unavailable filament slot");}
            // Event color is an explicit snapshot; current project palette
            // slots may have been remapped since the author set the change.
            let color=n.attribute("color").and_then(hex_color).or_else(||if tool {slot_color(project,s)}else{None}).context("Missing layer event color")?;
            let top=opt::<f32>(n,"top_z").context("Missing layer change height")?;
            let start=layer_start(top,first,height)?;
            events.push(LayerBand{start_mm:start,color:[color[0],color[1],color[2],255],slot:s});
            if events.len()>=MAX_LAYER_BANDS {bail!("Layer color schedule exceeds 63 changes");}
        }
        events.sort_by(|a,b|a.start_mm.total_cmp(&b.start_mm));
        if events.windows(2).any(|w|(w[0].start_mm-w[1].start_mm).abs()<0.00001) {bail!("Conflicting changes at the same layer height");}
        for e in events {
            if e.start_mm==0. {bands[0]=e;continue;}
            if e.color!=bands.last().unwrap().color {bands.push(e);}
        }
        if shared.as_ref().is_some_and(|v|v!=&bands) {bail!("Different layer-color schedules on different plates");}
        shared=Some(bands);
    }
    // The viewer currently renders all plates together. Only apply a shared
    // palette when every build object belongs to a plate with that schedule.
    let populated:HashSet<u32>=assign.plate_objects.iter().filter(|(_,ids)|!ids.is_empty()).map(|(&id,_)|id).collect();
    if populated.is_empty() {
        if plate_ids.len()!=1 || project.plates.len()>1 {bail!("Cannot match schedules to build plates");}
    } else {
        let objects:HashSet<u32>=assign.plate_objects.values().flat_map(|ids|ids.iter().copied()).collect();
        if !populated.is_subset(&plate_ids) || build.iter().any(|r|!objects.contains(&r.id)) {bail!("Not all build objects have a layer-color schedule");}
    }
    let bands=shared.unwrap_or_default();
    if bands.len()<2 {return Ok(None);}
    Ok(Some((bands,plate_ids.len())))
}
fn prepare_layer_colors(data:&[u8], project:&Project, assign:&Assignments, build:&[Reference], meshes:&[Mesh], variable_heights:bool)->Result<Option<LayerColors>> {
    let Some((mut bands,plate_count))=layer_schedule(data,project,assign,build)? else{return Ok(None)};
    if variable_heights {bail!("Adaptive layer heights or layer ranges are not supported");}
    let mut lo=Vec3::splat(f32::INFINITY);let mut hi=Vec3::splat(f32::NEG_INFINITY);
    for m in meshes {for v in &m.vertices {let p=Vec3::from(v.p);lo=lo.min(p);hi=hi.max(p);}}
    if !lo.is_finite() || !hi.is_finite() || lo.y< -0.02 {bail!("Model does not have a supported print-bed height");}
    // Match Model::normalize exactly. 3MF Z is already converted to Y-up
    // and build/component transforms and unit scaling have been applied.
    let dimensions=hi-lo;let radius=dimensions.length()*0.5;
    if !radius.is_finite() || radius<=0. {bail!("Invalid layer-color model bounds");}
    let center=lo+dimensions*0.5;let scale=1./radius;
    bands.retain(|b|b.start_mm<hi.y || b.start_mm==0.);
    if bands.len()<2 {return Ok(None);}
    let mut gpu_bands=[[0.;4];MAX_LAYER_BANDS];
    for (i,b) in bands.iter().enumerate() {
        let c=color_linear(b.color);
        // A face exactly at the top of the previous layer retains its color.
        gpu_bands[i]=[c[0],c[1],c[2],(b.start_mm+0.00001-center.y)*scale];
    }
    Ok(Some(LayerColors{bands,plate_count,gpu_bands}))
}
// Hex stream consumed from the least-significant nibble (right to left).
// A leaf holds a filament state; a branch holds the edge split pattern.
#[derive(Default)]
struct DecodedPaint {
    leaves: Vec<([Vec3;3],usize)>,
    raw_leaves: usize,
}
// Do not collapse mixed-state branches. For a face with uniform corner
// normals and base color, a uniform-state subtree is visually redundant.
fn decode_paint_into(s:&str, p:[Vec3;3], collapse:bool, out:&mut DecodedPaint)->Result<()> {
    out.leaves.clear();out.raw_leaves=0;
    if s.len()>65536 {bail!("Paint stream too long");}
    let mut codes=s.chars().rev().map(|c|c.to_digit(16).map(|x|x as usize));
    fn next(c:&mut impl Iterator<Item=Option<usize>>)->Result<usize>{c.next().flatten().context("Truncated/invalid paint stream")}
    fn node(c:&mut impl Iterator<Item=Option<usize>>,p:[Vec3;3],depth:usize,out:&mut DecodedPaint,collapse:bool)->Result<Option<usize>> {
        if depth>32 || out.raw_leaves>=65536 {bail!("Paint subdivision limit exceeded");}
        let code=next(c)?; let count=code&3;let side=code>>2;
        if count==0 {
            let mut state=side;
            if side==3 {loop {let n=next(c)?;state+=n;if state>127 {bail!("Unsupported paint state");}if n!=15{break;}}}
            out.raw_leaves+=1;
            out.leaves.push((p,state));return Ok(Some(state));
        }
        if side>2 || (count==3 && side!=0){bail!("Invalid paint split orientation");}
        let [a,b,d]=[p[side],p[(side+1)%3],p[(side+2)%3]];
        let ab=(a+b)*0.5;let bd=(b+d)*0.5;let da=(d+a)*0.5;
        // Fixed-size stack array instead of a heap allocation for every branch.
        let (children,len)=match count {
            1=>([[a,b,bd],[bd,d,a],p,p],2),
            2=>([[a,ab,da],[ab,b,da],[b,d,da],p],3),
            _=>([[a,ab,da],[ab,b,bd],[bd,d,da],[ab,bd,da]],4),
        };
        let start=out.leaves.len();
        let mut common=None;
        for (i,&tri) in children[..len].iter().rev().enumerate(){
            let state=node(c,tri,depth+1,out,collapse)?;
            if i==0 {common=state;} else if common!=state {common=None;}
        }
        if collapse {
            if let Some(state)=common {
                out.leaves.truncate(start);
                out.leaves.push((p,state));
            }
        }
        Ok(common)
    }
    node(&mut codes,p,0,out,collapse)?;
    if codes.next().is_some(){bail!("Trailing paint data");}Ok(())
}
#[cfg(test)]
fn paint_decode_with(s:&str,p:[Vec3;3],collapse:bool)->Result<DecodedPaint> {
    let mut out=DecodedPaint::default();decode_paint_into(s,p,collapse,&mut out)?;Ok(out)
}
#[cfg(test)]
fn paint_decode(s:&str,p:[Vec3;3])->Result<Vec<([Vec3;3],usize)>> {
    Ok(paint_decode_with(s,p,false)?.leaves)
}

// Exact attribute welding in local object space. No positional tolerance,
// no normal quantization and no merging across paint or hard-normal seams.
// A bounded map avoids consuming gigabytes on models with many unique corners.
const WELD_CACHE_LIMIT:usize=524_288;
struct VertexCache { map:HashMap<[u32;7],u32>, limit:usize }
fn float_key(v:f32)->u32 {if v==0. {0}else{v.to_bits()}}
impl VertexCache {
    fn new()->Self {Self{map:HashMap::new(),limit:WELD_CACHE_LIMIT}}
    fn index(&mut self,vertices:&mut Vec<Vertex>,p:Vec3,n:Vec3,c:Color,transform:&impl Fn(Vec3,Vec3,Color)->Vertex)->u32 {
        let pkey=p.to_array().map(float_key);
        let nkey=n.to_array().map(float_key);
        // The importer has always ignored the alpha component of 3MF colors.
        let key=[pkey[0],pkey[1],pkey[2],nkey[0],nkey[1],nkey[2],u32::from_le_bytes([c[0],c[1],c[2],255])];
        if let Some(&id)=self.map.get(&key){return id;}
        if self.map.len()>=self.limit {self.map.clear();}
        let id=vertices.len() as u32;
        vertices.push(transform(p,n,c));
        self.map.insert(key,id);
        id
    }
}
// 3MF contains triangle geometry, not authored vertex normals. Build
// angle-weighted normal groups BEFORE averaging so that an extruded cap
// never inherits the normals of its perpendicular walls. Primary groups
// are indexed by source vertex; only vertices at creases allocate extras.
const CREASE_COS:f32=0.8660254; // cos(30 degrees)
const NO_NORMAL_GROUP:u32=u32::MAX;
#[derive(Clone, Copy)]
struct NormalGroup { anchor:Vec3, sum:Vec3, next:u32 }
impl Default for NormalGroup {
    fn default()->Self {Self{anchor:Vec3::ZERO,sum:Vec3::ZERO,next:NO_NORMAL_GROUP}}
}
struct NormalGroups { groups:Vec<NormalGroup>, extra:Vec<NormalGroup> }
impl NormalGroups {
    fn new(vertices:usize)->Self {Self{groups:vec![NormalGroup::default();vertices],extra:Vec::new()}}
    fn get(&self,i:usize)->&NormalGroup {
        if i<self.groups.len(){&self.groups[i]}else{&self.extra[i-self.groups.len()]}
    }
    fn get_mut(&mut self,i:usize)->&mut NormalGroup {
        let primary=self.groups.len();
        if i<primary{&mut self.groups[i]}else{&mut self.extra[i-primary]}
    }
    fn add(&mut self,vertex:usize,face:Vec3,weight:f32) {
        if face==Vec3::ZERO || weight<=0. {return;}
        let mut i=vertex;
        loop {
            let g=self.get_mut(i);
            if g.anchor==Vec3::ZERO {g.anchor=face;g.sum=face*weight;return;}
            // Fixed anchors make assignment reproducible in the second pass;
            // the running average must not change which group a face joins.
            if g.anchor.dot(face)>=CREASE_COS {g.sum+=face*weight;return;}
            if g.next!=NO_NORMAL_GROUP {i=g.next as usize;continue;}
            // At most one extra group per source corner. The 12M triangle
            // and 36M source vertex limits keep this index below u32::MAX.
            // Keep overflow separate: the first crease must not double the
            // allocation of the entire primary vertex array.
            let next=(self.groups.len()+self.extra.len()) as u32;
            self.get_mut(i).next=next;
            self.extra.push(NormalGroup{anchor:face,sum:face*weight,next:NO_NORMAL_GROUP});
            return;
        }
    }
    fn finish(&mut self) {
        for g in self.groups.iter_mut().chain(self.extra.iter_mut()) {
            let n=g.sum.normalize_or_zero();
            // Preserve a constant planar direction exactly, also avoiding
            // tiny differences due to differently weighted coplanar faces.
            g.sum=if n==Vec3::ZERO || (n.dot(g.anchor)>0. && n.cross(g.anchor).length_squared()<=1e-12) {g.anchor}else{n};
        }
    }
    fn normal(&self,vertex:usize,face:Vec3)->Vec3 {
        if face==Vec3::ZERO{return face;}
        let mut i=vertex;
        loop {
            let g=self.get(i);
            if g.anchor.dot(face)>=CREASE_COS {
                // A very wide group near the threshold must not tilt a
                // corner by more than the chosen crease angle.
                return if g.sum.dot(face)>=CREASE_COS {g.sum}else{face};
            }
            if g.next==NO_NORMAL_GROUP {return face;}
            i=g.next as usize;
        }
    }
    fn from_object(obj:&Object)->Self {
        let mut result=Self::new(obj.positions.len());
        for f in &obj.faces {
            let p=f.v.map(|i|obj.positions[i]);
            let n=(p[1]-p[0]).cross(p[2]-p[0]).normalize_or_zero();
            if n==Vec3::ZERO {continue;}
            for i in 0..3 {
                let a=(p[(i+1)%3]-p[i]).normalize_or_zero();
                let b=(p[(i+2)%3]-p[i]).normalize_or_zero();
                let angle=a.dot(b).clamp(-1.,1.).acos();
                result.add(f.v[i],n,angle);
            }
        }
        result.finish();result
    }
}
fn slot_color(project:&Project,slot:usize)->Option<Color>{slot.checked_sub(1).and_then(|i|project.filaments.get(i)).and_then(|f|f.color)}
fn yup(v:Vec3)->Vec3 {Vec3::new(v.x,v.z,-v.y)}
struct Builder<'a> {parts:&'a HashMap<String,Part>,assign:&'a Assignments, project:&'a mut Project, meshes:Vec<Mesh>,warnings:HashSet<String>, active:HashSet<(String,u32)>}
impl Builder<'_> {
    fn walk(&mut self, r:&Reference, parent:Mat4, root:u32, inherited:Option<usize>, label:&str, depth:usize)->Result<()> {
        if depth>64 || self.meshes.len()>10000 {bail!("3MF assembly exceeds limits");}
        let key=(r.path.clone(),r.id);
        if !self.active.insert(key.clone()){bail!("Cyclic 3MF component references");}
        let parts=self.parts;
        let part=parts.get(&r.path).with_context(||format!("Missing 3MF part {}",r.path))?;
        let obj=part.objects.get(&r.id).with_context(||format!("Missing 3MF object {} in {}",r.id,r.path))?;
        let world=parent*r.matrix;
        let assignments=self.assign;
        let assign=assignments.parts.get(&(root,r.id));
        let slot=assign.and_then(|x|x.1).or(inherited);
        let name=assign.map(|x|x.0.as_str()).filter(|x|!x.is_empty()).or_else(||(!obj.name.is_empty()).then_some(obj.name.as_str())).unwrap_or(label);
        if !obj.faces.is_empty(){
            if assignments.non_model.contains(&(root,r.id)) {
                self.warnings.insert("Non-model slicer parts (modifiers, supports or negative volumes) are not rendered; boolean cuts are not evaluated.".into());
            } else {self.mesh(obj,part,world,slot,name)?;}
        }
        for c in &obj.components {self.walk(c,world,root,slot,name,depth+1)?;}
        self.active.remove(&key);Ok(())
    }
    fn mesh(&mut self,obj:&Object,part:&Part,world:Mat4,slot:Option<usize>,name:&str)->Result<()> {
        let normal_matrix=Mat3::from_mat4(world);let det=normal_matrix.determinant();
        if !det.is_finite()||det.abs()<1e-20 {bail!("Singular 3MF transform");}
        let nmat=normal_matrix.inverse().transpose();
        let mut mesh=Mesh{name:if name.is_empty(){format!("3MF object {}",self.meshes.len()+1)}else{name.into()},vertices:vec![],indices:vec![],material:0};
        let normals=NormalGroups::from_object(obj);
        let mut cached=VertexCache::new();
        let transform=|p:Vec3,n:Vec3,c:Color|Vertex{p:yup(world.transform_point3(p)).to_array(),n:yup((nmat*n).normalize_or_zero()).to_array(),uv:[0.;2],color:color_linear(c)};
        let base_slot=slot.or_else(||(!self.project.filaments.is_empty()).then_some(1));
        let base_color=base_slot.and_then(|s|slot_color(self.project,s));
        if base_slot.is_some() && base_color.is_none(){self.warnings.insert("Some filament slots have no stored color; using 3MF material or neutral color.".into());}
        let mut paint=DecodedPaint::default();
        for f in &obj.faces {
            self.project.source_faces+=1;
            let p=f.v.map(|i|obj.positions[i]);
            let flat=(p[1]-p[0]).cross(p[2]-p[0]).normalize_or_zero();
            let corner_normals=f.v.map(|i|normals.normal(i,flat));
            let pid=f.pid.or(obj.pid);let first=f.prop[0].or(obj.pindex).unwrap_or(0);
            let cols:[Color;3]=std::array::from_fn(|i| {
                let color=pid.and_then(|id|part.colors.get(&id)).and_then(|cs|cs.get(f.prop[i].unwrap_or(first))).copied();
                if slot.is_some() {base_color.or(color).unwrap_or(NEUTRAL)} else {color.or(base_color).unwrap_or(NEUTRAL)}
            });
            if pid.is_some_and(|id|!part.colors.contains_key(&id)) && base_color.is_none(){self.warnings.insert("Unsupported 3MF material resource (e.g. texture or composite); using neutral color.".into());}
            // Subtree merging is intentionally restricted to uniform normals
            // and base colors. Smooth shading and vertex-color gradients retain
            // the original subdivisions even when filament states match.
            let uniform_normal=corner_normals[0]==corner_normals[1] && corner_normals[0]==corner_normals[2];
            let collapse=uniform_normal && cols[0]==cols[1] && cols[0]==cols[2];
            let decoded=if let Some(s)=&f.paint {
                self.project.painted_faces+=1;
                match decode_paint_into(s,p,collapse,&mut paint) {Ok(())=>true,Err(_)=>{self.warnings.insert("Some paint data could not be decoded; using base colors for those faces.".into());false}}
            } else {false};
            self.project.decoded_faces+=if decoded {paint.raw_leaves}else{1};
            if self.project.decoded_faces>MAX_TRIANGLES {bail!("3MF decoded geometry exceeds 12 million triangles");}
            // Zero-area source triangles have no visible surface. Retain them
            // in the mesh to preserve bounds, but report them for inspection.
            if flat==Vec3::ZERO {self.project.degenerate_faces+=1;}
            let leaves=decoded.then_some(paint.leaves.as_slice());
            // Share vertices at uniform/original faces, preserving hard color boundaries.
            if leaves.as_ref().is_none_or(|v|v.len()==1) {
                let state=leaves.as_ref().and_then(|v|v.first()).map(|x|x.1).unwrap_or(0);
                let painted=slot_color(self.project,state);
                if state>0&&painted.is_none(){self.warnings.insert("Paint references a missing filament color; using the base color.".into());}
                let mut idx=[0u32;3];
                for i in 0..3 {let color=painted.unwrap_or(cols[i]);idx[i]=cached.index(&mut mesh.vertices,p[i],corner_normals[i],color,&transform);}
                if det<0.{idx.swap(1,2);}mesh.indices.extend(idx);
                self.project.rendered_faces+=1;
            } else if let Some(leaves)=leaves {
                if self.project.rendered_faces+leaves.len()>MAX_TRIANGLES {bail!("3MF painted geometry exceeds 12 million triangles");}
                // Subdivision occurs on the original surface, not via a texture approximation.
                let e0=p[1]-p[0];let e1=p[2]-p[0];let d00=e0.dot(e0);let d01=e0.dot(e1);let d11=e1.dot(e1);let denom=d00*d11-d01*d01;
                for &(tri,state) in leaves {
                    let color=slot_color(self.project,state);
                    if state>0&&color.is_none(){self.warnings.insert("Paint references a missing filament color; using the base color.".into());}
                    let mut idx=[0u32;3];
                    for (i,q) in tri.into_iter().enumerate() {
                        // A constant normal stays constant; avoid floating-point
                        // cancellation and redundant interpolation on flat paint.
                        let n=if uniform_normal {corner_normals[0]} else {
                            let d=q-p[0];let (u,v)=if denom.abs()>1e-30 {((d11*d.dot(e0)-d01*d.dot(e1))/denom,(d00*d.dot(e1)-d01*d.dot(e0))/denom)}else{(0.,0.)};
                            (corner_normals[0]*(1.-u-v)+corner_normals[1]*u+corner_normals[2]*v).normalize_or_zero()
                        };
                        idx[i]=cached.index(&mut mesh.vertices,q,if n==Vec3::ZERO{flat}else{n},color.unwrap_or(cols[0]),&transform);
                    }
                    if det<0.{idx.swap(1,2);}mesh.indices.extend(idx);self.project.rendered_faces+=1;
                }
            }
            if self.project.rendered_faces>MAX_TRIANGLES {bail!("3MF geometry exceeds 12 million triangles");}
        }
        if !mesh.indices.is_empty(){self.project.indexed_vertices+=mesh.vertices.len();self.meshes.push(mesh);}Ok(())
    }
}
/// Decode only on explicit Project inspection, not on model import. Read
/// directly from the ZIP without extracting arbitrary files to disk.
pub fn read_picture_bytes(z:&mut ZipArchive<File>,name:&str)->Result<Vec<u8>>{
    if crate::project_content::picture_group(name).is_none(){bail!("Not an embedded author picture")}
    const PHOTO_BYTES:u64=32*1024*1024;
    read_entry_limited(z,name,PHOTO_BYTES)?.context("Embedded picture no longer available")
}
pub fn decode_picture(bytes:&[u8])->Result<image::DynamicImage>{
    let reader=image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let (w,h)=reader.into_dimensions()?;
    if w==0||h==0||u64::from(w)*u64::from(h)>32_000_000{bail!("Embedded picture exceeds 32 megapixel decode limit")}
    Ok(image::load_from_memory(bytes)?)
}
pub fn read_picture(z:&mut ZipArchive<File>,name:&str,max_side:u32)->Option<image::RgbaImage>{
    let bytes=read_picture_bytes(z,name).ok()?;
    let im=decode_picture(&bytes).ok()?;
    Some(if im.width().max(im.height())>max_side{im.resize(max_side,max_side,image::imageops::FilterType::Lanczos3).to_rgba8()}else{im.to_rgba8()})
}
fn collect_pictures(z:&ZipArchive<File>,project:&mut Project){
    use crate::project_content::{metadata,picture_group,sort_pictures};
    for name in z.file_names(){match picture_group(name){Some(0)=>project.model_pictures.push(name.to_owned()),Some(1)=>project.profile_pictures.push(name.to_owned()),_=>{}}}
    // ZipArchive::file_names is not required to return entries in archive order.
    // Stable lexical order, cover first, produces repeatable galleries.
    project.model_pictures.sort();project.profile_pictures.sort();
    sort_pictures(&mut project.model_pictures,metadata(&project.metadata,"DesignerCover"));
    sort_pictures(&mut project.profile_pictures,metadata(&project.metadata,"ProfileCover"));
}
pub fn load(path:&Path)->Result<(Model,Project)> {
    let mut z=ZipArchive::new(File::open(path)?)?;
    let mut root="3D/3dmodel.model".to_owned();
    if let Some(bytes)=read_entry(&mut z,"_rels/.rels")? {
        let doc=Document::parse(std::str::from_utf8(&bytes)?)?;
        for n in doc.descendants().filter(|&n|tag(n,"Relationship")) {
            if n.attribute("TargetMode")==Some("External"){continue;}
            if let (Some(ty),Some(t))=(n.attribute("Type"),n.attribute("Target")) {
                if ty.ends_with("/3dmodel"){root=package_path("",t)?;}
            }
        }
    }
    let xml_start=std::time::Instant::now();
    let mut parts=HashMap::new();let mut todo=vec![root.clone()];let mut bytes_total=0u64;
    while let Some(p)=todo.pop() {
        if parts.contains_key(&p){continue;}
        if parts.len()>=1024{bail!("Too many 3MF model parts");}
        let remaining=MAX_MODEL_TOTAL.saturating_sub(bytes_total);
        let (parsed,used)=read_model_part(&mut z,&p,MAX_MODEL_ENTRY.min(remaining)).with_context(||format!("Reading {p}"))?;
        bytes_total+=used;
        for r in parsed.build.iter().chain(parsed.objects.values().flat_map(|o|o.components.iter())) {if r.path!=p {todo.push(r.path.clone());}}
        parts.insert(p,parsed);
    }
    let rp=&parts[&root];
    let mut project=Project{metadata:rp.metadata.clone(),archive:path.canonicalize().unwrap_or_else(|_|path.to_owned()),model_xml_bytes:bytes_total,model_xml_ms:xml_start.elapsed().as_secs_f64()*1000.,..Default::default()};
    let mut warnings=Vec::new();
    if parts.values().any(|p|p.unit!=rp.unit){warnings.push("3MF contains mixed model-part units; verify assembly placement.".into());}
    if let Some(data)=read_entry(&mut z,"Metadata/project_settings.config")? {if let Err(e)=parse_settings(&data,&mut project){warnings.push(format!("Project settings unavailable: {e}"));}}
    let mut assignments=Assignments::default();
    if let Some(data)=read_entry(&mut z,"Metadata/model_settings.config")? {match parse_model_settings(&data,&mut project){Ok(a)=>assignments=a,Err(e)=>warnings.push(format!("Object settings unavailable: {e}"))}}
    if let Some(data)=read_entry(&mut z,"Metadata/slice_info.config")? {
        match std::str::from_utf8(&data).ok().and_then(|s|Document::parse(s).ok()) {
            Some(doc)=>for (i,plate) in doc.descendants().filter(|&n|tag(n,"plate")).enumerate() {
                let id=meta(plate,"index").or_else(||meta(plate,"plater_id")).unwrap_or_else(||(i+1).to_string());
                for n in plate.children().filter(|n|n.is_element()) {
                    if tag(n,"metadata") {if let (Some(k),Some(v))=(n.attribute("key"),n.attribute("value")){project.slice_details.push((format!("Plate {id} / {k}"),v.into()));}}
                    else if tag(n,"filament") {let slot=n.attribute("id").unwrap_or("?");for a in n.attributes(){if a.name()!="id" {project.slice_details.push((format!("Plate {id} / Filament {slot} / {}",a.name()),a.value().into()));}}}
                }
            },None=>warnings.push("Unable to read stored slice information.".into())
        }
    }
    collect_pictures(&z,&mut project);
    let mut builder=Builder{parts:&parts,assign:&assignments,project:&mut project,meshes:vec![],warnings:HashSet::new(),active:HashSet::new()};
    for r in &rp.build {
        let (name,slot)=assignments.objects.get(&r.id).map(|(n,s)|(n.as_str(),*s)).unwrap_or(("",None));
        builder.walk(r,Mat4::IDENTITY,r.id,slot,name,0)?;
    }
    let Builder{meshes,warnings:extra,..}=builder;
    warnings.extend(extra);warnings.sort();
    if meshes.is_empty(){bail!("3MF has no supported build mesh (sliced G-code-only projects are not geometry files)");}
    // Optional metadata failure must never prevent viewing the original mesh.
    let variable_heights=z.file_names().any(|n|matches!(n,"Metadata/layer_heights_profile.txt"|"Metadata/layer_height_profile.txt"|"Metadata/layer_config_ranges.xml"));
    let schedule=read_entry_limited(&mut z,"Metadata/custom_gcode_per_layer.xml",2*MIB)
        .and_then(|data|match data {Some(d)=>prepare_layer_colors(&d,&project,&assignments,&rp.build,&meshes,variable_heights),None=>Ok(None)});
    match schedule {Ok(colors)=>project.layer_colors=colors,Err(e)=>project.layer_color_note=Some(e.to_string())}
    let mut model=Model{name:path.file_name().unwrap_or_default().to_string_lossy().into_owned(),meshes,materials:vec![Material{color:[1.;4],..Default::default()}],dimensions:Vec3::ZERO,warnings};
    model.normalize()?;Ok((model,project))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Compact reproduction of the Kanagawa two-plate schedule. The last
    // event stores red explicitly even though filament slot 7 is now gray.
    fn layer_fixture()->(Project,Assignments,Vec<Reference>,String) {
        let mut p=Project::default();
        parse_settings(br##"{"filament_colour":["#161616","#FFFFFF","#676767","#FFFFFF","#46A8F9","#0ACC38","#676767"],"layer_height":"0.08","initial_layer_print_height":"0.16","raft_layers":"0"}"##,&mut p).unwrap();
        let a=parse_model_settings(br#"<config><object id="2"><metadata key="extruder" value="1"/></object><object id="4"><metadata key="extruder" value="1"/></object><plate><metadata key="plater_id" value="1"/><model_instance><metadata key="object_id" value="4"/></model_instance></plate><plate><metadata key="plater_id" value="2"/><model_instance><metadata key="object_id" value="2"/></model_instance></plate></config>"#,&mut p).unwrap();
        let build=[2,4].map(|id|Reference{path:"root.model".into(),id,matrix:Mat4::IDENTITY}).to_vec();
        let events=r##"<layer top_z="0.87999999523162842" type="2" extruder="2" color="#FFFFFF" extra="" gcode="tool_change"/><layer top_z="1.440000057220459" type="2" extruder="7" color="#C12E1F" extra="" gcode="tool_change"/><mode value="MultiAsSingle"/>"##;
        let data=format!("<custom_gcodes_per_layer><plate><plate_info id=\"1\"/>{events}</plate><plate><plate_info id=\"2\"/>{events}</plate></custom_gcodes_per_layer>");
        (p,a,build,data)
    }
    #[test] fn layer_colors_match_kanagawa_events_and_physical_height(){
        let (p,a,build,data)=layer_fixture();
        let verts=[Vec3::new(0.,0.,0.),Vec3::new(450.,2.08,200.),Vec3::new(20.,0.88,10.)].map(|v|Vertex{p:v.to_array(),n:[0.,1.,0.],uv:[0.;2],color:[1.;4]}).to_vec();
        let mesh=Mesh{name:"Relief".into(),vertices:verts,indices:vec![0,1,2],material:0};
        let mut model=Model{name:"Relief".into(),meshes:vec![mesh],materials:vec![Material::default()],dimensions:Vec3::ZERO,warnings:vec![]};
        let colors=prepare_layer_colors(data.as_bytes(),&p,&a,&build,&model.meshes,false).unwrap().unwrap();
        assert_eq!(colors.plate_count,2);assert_eq!(colors.bands.len(),3);
        assert_eq!(colors.bands[0].color,[22,22,22,255]);assert_eq!(colors.bands[1].color,[255;4]);assert_eq!(colors.bands[2].color,[193,46,31,255]);
        assert!((colors.bands[1].start_mm-0.8).abs()<1e-6);assert!((colors.bands[2].start_mm-1.36).abs()<1e-6);
        model.normalize().unwrap();
        assert!(model.meshes[0].vertices[2].p[1]>colors.gpu_bands[1][3]);
        assert!(model.meshes[0].vertices[2].p[1]<colors.gpu_bands[2][3]);
        let radius=model.dimensions.length()*0.5;
        let y=|mm:f32|(mm-model.dimensions.y*0.5)/radius;
        // Same strict comparison as WGSL: exact old layer top remains old.
        let classify=|mm:f32|colors.gpu_bands[..colors.bands.len()].iter().rposition(|b|y(mm)>b[3]).unwrap_or(0);
        for (z,i) in [(0.,0),(0.8,0),(0.8001,1),(0.88,1),(1.36,1),(1.3601,2),(2.08,2)] {assert_eq!(classify(z),i,"{z}");}
        assert!(prepare_layer_colors(data.as_bytes(),&p,&a,&build,&model.meshes,true).is_err());
    }
    #[test] fn layer_colors_reject_ambiguous_projects(){
        let (mut p,a,build,data)=layer_fixture();
        let inconsistent=data.replacen("#C12E1F","#00FF00",1);
        assert!(layer_schedule(inconsistent.as_bytes(),&p,&a,&build).is_err());
        let wrong_height=data.replace("1.440000057220459","1.41");
        assert!(layer_schedule(wrong_height.as_bytes(),&p,&a,&build).is_err());
        let wrong_slot=data.replace("extruder=\"7\"","extruder=\"8\"");
        assert!(layer_schedule(wrong_slot.as_bytes(),&p,&a,&build).is_err());
        let pause=data.replace("type=\"2\"","type=\"1\"").replace("tool_change","pause");
        assert!(layer_schedule(pause.as_bytes(),&p,&a,&build).unwrap().is_none());
        p.painted_faces=1;assert!(layer_schedule(data.as_bytes(),&p,&a,&build).is_err());
    }
    #[test] fn layer_start_handles_first_layer_and_rejects_non_grid_heights(){
        assert_eq!(layer_start(0.16,0.16,0.08).unwrap(),0.);
        assert!((layer_start(0.24,0.16,0.08).unwrap()-0.16).abs()<1e-6);
        assert!(layer_start(0.22,0.16,0.08).is_err());
        assert!(layer_start(f32::NAN,0.16,0.08).is_err());
    }
    #[test] fn streaming_xml_handles_namespaces_attributes_and_metadata(){
        let xml=br#"<?xml version="1.0"?><model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="urn:production" xmlns:b="urn:bambu" unit="centimeter"><metadata name="Title">A &amp; B</metadata><metadata name="Description"><![CDATA[<p>A</p>]]></metadata><resources><object id="1" name="A &amp; B"><mesh><vertices><vertex z="0" y="0" x="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles><triangle v3="2" v1="0" v2="1" p1="3" b:paint_color="481" mmu_segmentation="4"/></triangles></mesh></object><object id="2"><components><component objectid="1" p:path="/3D/other.model" transform="1 0 0 0 1 0 0 0 1 2 3 4"/></components></object></resources><build><item objectid="2"/></build></model>"#;
        let (p,n)=parse_part_stream(BufReader::with_capacity(7,&xml[..]),"3D/root.model",xml.len() as u64).unwrap();
        assert_eq!(n,xml.len() as u64);assert_eq!(p.metadata["Title"],"A & B");assert_eq!(p.metadata["Description"],"<p>A</p>");
        let o=&p.objects[&1];assert_eq!(o.name,"A & B");assert_eq!(o.positions,[Vec3::ZERO,Vec3::X*10.,Vec3::Y*10.]);
        assert_eq!(o.faces[0].v,[0,1,2]);assert_eq!(o.faces[0].prop,[Some(3),None,None]);assert_eq!(o.faces[0].paint.as_deref(),Some("481"));
        let r=&p.objects[&2].components[0];assert_eq!(r.path,"3D/other.model");assert_eq!(r.matrix.transform_point3(Vec3::ZERO),Vec3::new(20.,30.,40.));assert_eq!(p.build[0].id,2);
    }
    #[test] fn streaming_xml_rejects_truncation_invalid_indices_and_limits(){
        for xml in ["<model>","<model></other>","<model/><model/>","<!DOCTYPE model><model/>","<model><resources><object id='1'><mesh><triangles><triangle v1='0' v2='1' v3='2'/></triangles></mesh></object></resources></model>"] {
            assert!(parse_part_stream(xml.as_bytes(),"root.model",1024).is_err(),"{xml}");
        }
        assert!(parse_part_stream(b"<model/>".as_slice(),"root.model",3).is_err());
    }
    // Compare the streaming part representation to the previous DOM reader
    // on all existing fixtures. The legacy implementation is test-only.
fn child<'a,'b>(n:Node<'a,'b>, name:&str)->Option<Node<'a,'b>> { n.children().find(|&x|tag(x,name)) }
fn attr_local<'a,'b>(n:Node<'a,'b>, name:&str)->Option<&'a str> { n.attributes().find(|a|a.name()==name).map(|a|a.value()) }
fn req<T:std::str::FromStr>(n:Node<'_,'_>, k:&str)->Result<T> { n.attribute(k).and_then(|v|v.parse().ok()).ok_or_else(||anyhow!("Invalid 3MF {} attribute {k}",n.tag_name().name())) }
fn reference(n:Node<'_,'_>, path:&str, unit:f32)->Result<Reference> {
    Ok(Reference{path:match attr_local(n,"path"){Some(p)=>package_path(path,p)?,None=>path.to_owned()},id:req(n,"objectid")?,matrix:matrix(n.attribute("transform"),unit)?})
}
fn parse_part_legacy(data:&[u8], path:&str)->Result<Part> {
    let xml=Document::parse(std::str::from_utf8(data)?)?;
    let root=xml.root_element();
    if !tag(root,"model") {bail!("Not a 3MF model document: {path}");}
    let unit=match root.attribute("unit").unwrap_or("millimeter") {"micron"=>0.001,"millimeter"=>1.,"centimeter"=>10.,"inch"=>25.4,"foot"=>304.8,"meter"=>1000.,s=>bail!("Unknown 3MF unit {s}")};
    let mut part=Part{unit,objects:HashMap::new(),colors:HashMap::new(),build:vec![],metadata:BTreeMap::new()};
    for n in root.children().filter(|&n|tag(n,"metadata")) {if let Some(name)=n.attribute("name"){part.metadata.insert(name.to_owned(),n.text().unwrap_or("").to_owned());}}
    if let Some(res)=child(root,"resources") {for n in res.children().filter(|x|x.is_element()) {
        match n.tag_name().name() {
            "basematerials"|"colorgroup"=>{
                let mut colors=Vec::new();
                for c in n.children().filter(|&c|tag(c,"base")||tag(c,"color")) { colors.push(c.attribute("displaycolor").or_else(||c.attribute("color")).and_then(hex_color).unwrap_or(NEUTRAL)); }
                part.colors.insert(req(n,"id")?,colors);
            },
            "object"=>{
                let id=req(n,"id")?;
                let mut obj=Object{name:n.attribute("name").unwrap_or("").into(),pid:opt(n,"pid"),pindex:opt(n,"pindex"),positions:vec![],faces:vec![],components:vec![]};
                if let Some(mesh)=child(n,"mesh") {
                    if let Some(vs)=child(mesh,"vertices") {for v in vs.children().filter(|&v|tag(v,"vertex")) {
                        let p=Vec3::new(req(v,"x")?,req(v,"y")?,req(v,"z")?)*unit;
                        if !p.is_finite(){bail!("Invalid 3MF vertex");} obj.positions.push(p);
                    }}
                    if let Some(ts)=child(mesh,"triangles") {for t in ts.children().filter(|&t|tag(t,"triangle")) {
                        let v:[usize;3]=[req(t,"v1")?,req(t,"v2")?,req(t,"v3")?];
                        if v.iter().any(|&i|i>=obj.positions.len()){bail!("3MF triangle index out of bounds");}
                        if obj.faces.len()>=MAX_TRIANGLES {bail!("3MF mesh exceeds triangle limit");}
                        obj.faces.push(Face{v,pid:opt(t,"pid"),prop:[opt(t,"p1"),opt(t,"p2"),opt(t,"p3")],paint:attr_local(t,"paint_color").or_else(||attr_local(t,"mmu_segmentation")).filter(|s|!s.is_empty()).map(str::to_owned)});
                    }}
                }
                if let Some(cs)=child(n,"components") {for c in cs.children().filter(|&c|tag(c,"component")) {obj.components.push(reference(c,path,unit)?);}}
                if part.objects.insert(id,obj).is_some(){bail!("Duplicate 3MF object id {id}");}
            },_=>{}
        }
    }}
    if let Some(build)=child(root,"build") {for n in build.children().filter(|&n|tag(n,"item")) {part.build.push(reference(n,path,unit)?);}}
    Ok(part)
}
    #[test] fn streaming_matches_legacy_fixture_parts(){
        for fixture in ["painted_project.3mf","standard_materials.3mf","project_gallery.3mf"]{
            let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(fixture);
            let mut z=ZipArchive::new(File::open(path).unwrap()).unwrap();
            let names:Vec<_>=z.file_names().filter(|n|n.ends_with(".model")).map(str::to_owned).collect();
            for name in names {
                let bytes=read_entry(&mut z,&name).unwrap().unwrap();
                let old=parse_part_legacy(&bytes,&name).unwrap();
                let (new,n)=read_model_part(&mut z,&name,MAX_MODEL_ENTRY).unwrap();
                assert_eq!(n,bytes.len() as u64);assert_eq!(old,new,"{fixture}: {name}");
            }
        }
    }
    #[test] fn geometry_entry_budget_is_separate_from_metadata(){
        assert!(check_entry_size("3D/3dmodel.model",300*MIB,MAX_MODEL_ENTRY).is_ok());
        assert!(check_entry_size("Metadata/project_settings.config",300*MIB,MAX_ENTRY).is_err());
        assert!(check_entry_size("3D/3dmodel.model",MAX_MODEL_ENTRY+1,MAX_MODEL_ENTRY).is_err());
        assert!(check_entry_size("3D/Objects/part.model",20*MIB,10*MIB).is_err());
    }
    #[test] fn paint_states_and_splits(){
        let p=[Vec3::ZERO,Vec3::X,Vec3::Y];
        for (s,n) in [("0",0),("4",1),("8",2),("0C",3),("1C",4),("0FC",18)] {assert_eq!(paint_decode(s,p).unwrap()[0].1,n);}
        let a=paint_decode("481",p).unwrap();assert_eq!(a.len(),2);assert_eq!((a[0].1,a[1].1),(2,1));
        assert_eq!(a[0].0,[Vec3::new(0.5,0.5,0.),Vec3::Y,Vec3::ZERO]);
        for s in ["1","D","4F","04","Z"] {assert!(paint_decode(s,p).is_err(),"{s}");}
    }
    #[test] fn uniform_paint_subtrees_collapse_without_losing_mixed_regions(){
        let p=[Vec3::ZERO,Vec3::X,Vec3::Y];
        let a=paint_decode_with("441",p,true).unwrap();
        assert_eq!(a.raw_leaves,2);assert_eq!(a.leaves,vec![(p,1)]);
        let b=paint_decode_with("481",p,true).unwrap();
        assert_eq!(b.raw_leaves,2);assert_eq!(b.leaves,paint_decode("481",p).unwrap());
        let c=paint_decode_with("84411",p,true).unwrap();
        assert_eq!(c.raw_leaves,3);assert_eq!(c.leaves.len(),2);
        assert_eq!(c.leaves.iter().map(|x|x.1).collect::<Vec<_>>(),vec![1,2]);
        let unmerged=paint_decode_with("441",p,false).unwrap();assert_eq!(unmerged.leaves.len(),2);
    }
    #[test] fn crease_groups_keep_cap_flat_and_smooth_gentle_curves(){
        let mut g=NormalGroups::new(1);
        let n=Vec3::new(0.0,0.17364818,0.98480775).normalize();
        g.add(0,Vec3::Z,2.0);g.add(0,Vec3::X,0.6);g.add(0,Vec3::Z,0.3);
        g.finish();
        assert_eq!(g.groups.len(),1);assert_eq!(g.extra.len(),1);
        assert_eq!(g.normal(0,Vec3::Z),Vec3::Z);
        assert_eq!(g.normal(0,Vec3::X),Vec3::X);
        let mut smooth=NormalGroups::new(1);
        smooth.add(0,Vec3::Z,1.0);smooth.add(0,n,1.0);smooth.finish();
        assert_eq!(smooth.groups.len(),1);assert!(smooth.extra.is_empty());
        let expected=(Vec3::Z+n).normalize();
        assert!((smooth.normal(0,Vec3::Z)-expected).length()<1e-6);
        assert_eq!(smooth.normal(0,Vec3::Z),smooth.normal(0,n));
        assert_eq!(smooth.normal(0,Vec3::ZERO),Vec3::ZERO);
    }
    #[test] fn extruded_planar_cap_keeps_normals_through_paint_and_welding(){
        // Three coplanar cap faces and a perpendicular wall sharing cap
        // vertices, as on extruded text. The cap occupies 180 degrees
        // at vertex 0, the wall 90; averaging first tilts that cap corner
        // by ~26.6 degrees. Mixed paint creates new corners.
        let face=|v,paint:Option<&str>|Face{v,pid:None,prop:[None;3],paint:paint.map(str::to_owned)};
        let obj=Object{name:"cap".into(),pid:None,pindex:None,
            positions:vec![Vec3::ZERO,Vec3::X,Vec3::new(1.,1.,0.),Vec3::new(-1.,1.,0.),Vec3::NEG_X,Vec3::NEG_Z,Vec3::new(1.,0.,-1.)],
            faces:vec![face([0,1,2],Some("481")),face([0,2,3],None),face([0,3,4],None),face([0,5,6],None),face([0,6,1],None)],components:vec![]};
        let part=Part{unit:1.,objects:HashMap::new(),colors:HashMap::new(),build:vec![],metadata:BTreeMap::new()};
        let parts=HashMap::new();let assign=Assignments::default();
        let mut project=Project{filaments:vec![Filament{color:Some([255,0,0,255]),kind:String::new(),profile:String::new()},Filament{color:Some([0,0,255,255]),kind:String::new(),profile:String::new()}],..Default::default()};
        let mut builder=Builder{parts:&parts,assign:&assign,project:&mut project,meshes:vec![],warnings:HashSet::new(),active:HashSet::new()};
        builder.mesh(&obj,&part,Mat4::IDENTITY,None,"cap").unwrap();
        let mesh=&builder.meshes[0];assert_eq!(mesh.indices.len(),18);
        // First 4 triangles (2 painted leaves + 2 original) are the cap;
        // the remaining 2 are the side. Y-up converts +Z to +Y.
        for &i in &mesh.indices[..12] {assert_eq!(Vec3::from(mesh.vertices[i as usize].n),Vec3::Y);}
        for &i in &mesh.indices[12..] {assert_eq!(Vec3::from(mesh.vertices[i as usize].n),Vec3::Z);}
        assert!(mesh.vertices.iter().any(|v|v.color[2]>0.9));
    }
    #[test] fn exact_vertex_cache_preserves_color_and_normal_seams(){
        let mut cache=VertexCache::new();let mut vertices=Vec::new();
        let transform=|p:Vec3,n:Vec3,c:Color|Vertex{p:p.to_array(),n:n.to_array(),uv:[0.;2],color:color_linear(c)};
        let red=[255,0,0,255];let blue=[0,0,255,255];
        let a=cache.index(&mut vertices,Vec3::ZERO,Vec3::Z,red,&transform);
        let b=cache.index(&mut vertices,Vec3::new(-0.,0.,0.),Vec3::Z,red,&transform);
        assert_eq!(a,b);
        let c=cache.index(&mut vertices,Vec3::ZERO,Vec3::Z,blue,&transform);
        let d=cache.index(&mut vertices,Vec3::ZERO,Vec3::Y,red,&transform);
        let e=cache.index(&mut vertices,Vec3::new(0.000001,0.,0.),Vec3::Z,red,&transform);
        assert_eq!(vertices.len(),4);assert_ne!(a,c);assert_ne!(a,d);assert_ne!(a,e);
        cache.limit=4;
        let f=cache.index(&mut vertices,Vec3::X,Vec3::Z,red,&transform);
        assert_eq!(f,4);assert_eq!(cache.map.len(),1);assert_eq!(vertices[a as usize].p,[0.;3]);
    }
    #[test] fn painted_leaf_vertices_are_reused(){
        let p=[Vec3::ZERO,Vec3::X,Vec3::Y];
        let leaves=paint_decode("44443",p).unwrap();
        let transform=|p:Vec3,n:Vec3,c:Color|Vertex{p:p.to_array(),n:n.to_array(),uv:[0.;2],color:color_linear(c)};
        let mut cache=VertexCache::new();let mut vertices=Vec::new();let mut indices=Vec::new();
        for (tri,_) in leaves {for q in tri {indices.push(cache.index(&mut vertices,q,Vec3::Z,[255,0,0,255],&transform));}}
        assert_eq!(indices.len(),12);assert_eq!(vertices.len(),6);
    }
    #[test] fn builder_preserves_mixed_paint_and_collapses_uniform_paint(){
        for (code,expected_faces,expected_vertices) in [("44443",1,3),("44483",4,9)] {
            let obj=Object{name:"test".into(),pid:None,pindex:None,positions:vec![Vec3::ZERO,Vec3::X,Vec3::Y],faces:vec![Face{v:[0,1,2],pid:None,prop:[None;3],paint:Some(code.into())}],components:vec![]};
            let part=Part{unit:1.,objects:HashMap::new(),colors:HashMap::new(),build:vec![],metadata:BTreeMap::new()};
            let parts=HashMap::new();let assign=Assignments::default();
            let mut project=Project{filaments:vec![Filament{color:Some([255,0,0,255]),kind:String::new(),profile:String::new()},Filament{color:Some([0,0,255,255]),kind:String::new(),profile:String::new()}],..Default::default()};
            let mut builder=Builder{parts:&parts,assign:&assign,project:&mut project,meshes:vec![],warnings:HashSet::new(),active:HashSet::new()};
            builder.mesh(&obj,&part,Mat4::IDENTITY,None,"test").unwrap();
            assert_eq!(builder.project.decoded_faces,4);assert_eq!(builder.project.rendered_faces,expected_faces);
            let mesh=&builder.meshes[0];assert_eq!(mesh.vertices.len(),expected_vertices);
            assert_eq!(mesh.indices.len(),expected_faces*3);
            assert_eq!(mesh.vertices.iter().any(|v|v.color[2]>0.9),expected_faces==4);
        }
    }
    #[test] fn transform_and_paths(){let t=matrix(Some("1 0 0 0 1 0 0 0 1 2 3 4"),25.4).unwrap();assert!((t.transform_point3(Vec3::ZERO)-Vec3::new(50.8,76.2,101.6)).length()<0.001);assert_eq!(package_path("3D/root.model","Objects/a.model").unwrap(),"3D/Objects/a.model");assert_eq!(package_path("3D/root.model","/3D/a.model").unwrap(),"3D/a.model");}
    #[test] fn standard_materials_fixture(){
        let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/standard_materials.3mf");
        let (m,p)=load(&path).unwrap();assert_eq!(p.rendered_faces,4);assert!(p.filaments.is_empty());
        assert!((m.dimensions.x-10.).abs()<0.001);assert!(m.meshes[0].vertices.iter().any(|v|v.color[2]>0.9&&v.color[0]<0.1));
    }
    #[test] fn gallery_fixture_import(){
        let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/project_gallery.3mf");
        let (m,p)=load(&path).unwrap();assert_eq!(p.rendered_faces,5);assert_eq!(m.meshes.len(),1);
        assert_eq!(p.model_pictures.len(),3);assert_eq!(p.profile_pictures.len(),2);
        assert!(p.model_pictures[0].ends_with("b.png"));assert!(p.profile_pictures[0].ends_with("p.jpg"));
        let mut zip=ZipArchive::new(File::open(&path).unwrap()).unwrap();
        for name in p.model_pictures.iter().chain(&p.profile_pictures){assert!(read_picture(&mut zip,name,192).is_some());}
        assert!(read_picture(&mut zip,"Metadata/plate_1.png",192).is_none());
        let original=read_picture_bytes(&mut zip,&p.model_pictures[0]).unwrap();
        let mut direct=Vec::new();zip.by_name(&p.model_pictures[0]).unwrap().read_to_end(&mut direct).unwrap();
        assert_eq!(original,direct);assert!(decode_picture(&original).is_ok());
        assert!(read_picture_bytes(&mut zip,"Metadata/plate_1.png").is_err());
        assert!(read_picture(&mut zip,"Auxiliaries/.thumbnails/thumbnail_3mf.png",192).is_none());
        assert_eq!(crate::project_content::model_url(&p.metadata).as_deref(),Some("https://example.com/model"));
        let desc=crate::project_content::description(crate::project_content::metadata(&p.metadata,"Description").unwrap());
        assert_eq!(desc,"Fish & chips 🐟\n\n1. First\n2. Second\n\nA\nB");
    }
    #[test] fn fixture_import(){
        let p=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/painted_project.3mf");
        let (m,p)=load(&p).unwrap();assert_eq!(p.source_faces,4);assert_eq!(p.painted_faces,2);assert_eq!(p.rendered_faces,5);assert_eq!(p.decoded_faces,5);assert_eq!(p.indexed_vertices,m.meshes.iter().map(|x|x.vertices.len()).sum::<usize>());assert_eq!(p.filaments.len(),2);assert_eq!(p.plates.len(),1);
        assert_eq!(m.meshes.len(),1);assert!((m.dimensions.x-10.).abs()<0.001);assert!(m.meshes[0].vertices.iter().any(|v|v.color[0]>0.9&&v.color[2]<0.1));assert!(m.meshes[0].vertices.iter().any(|v|v.color[2]>0.9&&v.color[0]<0.1));
    }
}
