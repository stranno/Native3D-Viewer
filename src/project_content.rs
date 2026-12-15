//! Native project presentation and opt-in MakerWorld model ID resolution.
use std::collections::BTreeMap;

pub fn metadata<'a>(data:&'a BTreeMap<String,String>, name:&str)->Option<&'a str>{
    data.iter().find(|(k,v)|k.rsplit(':').next().is_some_and(|s|s.eq_ignore_ascii_case(name)) && !v.trim().is_empty()).map(|(_,v)|v.as_str())
}

fn decode(s:&str)->String {html_escape::decode_html_entities(s).into_owned()}
fn http_url(s:&str)->Option<String>{
    let decoded=decode(s);let s=decoded.trim();
    let lower=s.to_ascii_lowercase();
    let rest=if lower.starts_with("https://"){&s[8..]}else if lower.starts_with("http://"){&s[7..]}else{return None};
    let host=rest.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains('@') || s.chars().any(|c|c.is_whitespace()||c.is_control()||c=='\\'||c=='<'||c=='>'||c=='"'){return None}
    Some(s.to_owned())
}
fn numeric_id(s:&str)->Option<u64>{
    let s=s.trim();if s.is_empty()||!s.bytes().all(|b|b.is_ascii_digit()){return None}
    s.parse::<u64>().ok().filter(|&v|v>0)
}
fn china_region(data:&BTreeMap<String,String>)->bool {
    ["DesignRegion","Region"].iter().find_map(|key|metadata(data,key))
        .is_some_and(|s|s.trim().eq_ignore_ascii_case("CN"))
}
fn public_model_url(id:u64,china:bool)->String {
    if china {format!("https://makerworld.com.cn/models/{id}")}
    else {format!("https://makerworld.com/es/models/{id}")}
}
pub fn model_url(data:&BTreeMap<String,String>)->Option<String>{
    for key in ["MakerWorldURL","ModelURL","DesignURL","SourceURL","Website","URL","Origin","Source"]{
        if let Some(url)=metadata(data,key).and_then(http_url){return Some(url)}
    }
    // Only use explicitly public IDs. A DesignModelId, profile ID, author ID,
    // cover filename or DSM-shaped identifier is not proof of a public ID.
    let id=metadata(data,"MakerWorldModelId").and_then(numeric_id)
        .or_else(|| if metadata(data,"Origin").is_some_and(|s|s.to_ascii_lowercase().contains("makerworld")) {
            metadata(data,"model_id").and_then(numeric_id)
        } else {None});
    id.map(|id|public_model_url(id,china_region(data)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MakerWorldLookup {
    id:String,
    china:bool,
}
impl MakerWorldLookup {
    pub fn from_metadata(data:&BTreeMap<String,String>)->Option<Self> {
        // Bambu exports DesignModelId in downloaded profiles; older files
        // can use DesignId. Never use DesignProfileId or DesignerUserId.
        let id=["DesignModelId","DesignId","DesignerId"].iter()
            .filter_map(|key|metadata(data,key)).map(str::trim)
            .find(|id| !id.is_empty() && id.len()<=128 &&
                id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'-'||b==b'_'))?;
        let china=if id.get(..2).is_some_and(|p|p.eq_ignore_ascii_case("CN")) {true}
            else if id.get(..2).is_some_and(|p|p.eq_ignore_ascii_case("US")) {false}
            else {china_region(data)};
        Some(Self{id:id.to_owned(),china})
    }
    pub fn endpoint(&self)->String {
        let host=if self.china {"api.bambulab.cn"} else {"api.bambulab.com"};
        format!("https://{host}/v1/design-service/model/{}",self.id)
    }
    fn parse_response(&self,bytes:&[u8])->anyhow::Result<String> {
        let value:serde_json::Value=serde_json::from_slice(bytes)?;
        let id=value.get("id").and_then(|v|v.as_u64().or_else(||v.as_str().and_then(numeric_id)))
            .filter(|&id|id>0).ok_or_else(||anyhow::anyhow!("No positive public model ID in response"))?;
        Ok(public_model_url(id,self.china))
    }
    pub fn cached(&self)->Option<String> {
        lookup_cache().lock().ok()?.get(&self.endpoint()).cloned()
    }
    /// Call on a worker thread only, after explicit user action or opt-in.
    pub fn resolve(&self)->anyhow::Result<String> {
        use std::{io::Read,time::Duration};
        if let Some(url)=self.cached(){return Ok(url)}
        let response=ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .redirects(0).build().get(&self.endpoint())
            .set("Accept","application/json").call()?;
        anyhow::ensure!(response.status()==200,"Unexpected HTTP status {}",response.status());
        const MAX_RESPONSE:u64=4*1024*1024;
        let mut bytes=Vec::new();
        response.into_reader().take(MAX_RESPONSE+1).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() as u64<=MAX_RESPONSE,"MakerWorld response exceeds 4 MiB");
        let url=self.parse_response(&bytes)?;
        if let Ok(mut cache)=lookup_cache().lock(){
            if cache.len()>=256{cache.clear();}
            cache.insert(self.endpoint(),url.clone());
        }
        Ok(url)
    }
}
fn lookup_cache()->&'static std::sync::Mutex<BTreeMap<String,String>> {
    static CACHE:std::sync::OnceLock<std::sync::Mutex<BTreeMap<String,String>>>=std::sync::OnceLock::new();
    CACHE.get_or_init(||std::sync::Mutex::new(BTreeMap::new()))
}

/// Explicit user-initiated fallback, not a resolved source URL.
pub fn makerworld_search_url(title:&str)->Option<String>{
    let title=decode(title);let title=title.trim();
    if title.is_empty()||title.len()>2048{return None}
    let mut encoded=String::new();
    for b in title.bytes(){if b.is_ascii_alphanumeric()||matches!(b,b'-'|b'_'|b'.'|b'~'){encoded.push(b as char);}else{use std::fmt::Write;let _=write!(encoded,"%{b:02X}");}}
    Some(format!("https://makerworld.com/en/search/models?keyword={encoded}"))
}

/// The two author-picture directories are distinct from the generated plate,
/// pick, top, printer and .thumbnails images. Match path components, not names.
pub fn picture_group(path:&str)->Option<usize>{
    let path=path.trim_start_matches('/');
    let mut parts=path.split('/');
    if !parts.next()?.eq_ignore_ascii_case("Auxiliaries"){return None}
    let dir=parts.next()?;
    let group=if dir.eq_ignore_ascii_case("Model Pictures"){0}else if dir.eq_ignore_ascii_case("Profile Pictures"){1}else{return None};
    let tail:Vec<_>=parts.collect();
    if tail.is_empty()||tail.iter().any(|p|p.is_empty()||p.starts_with('.')||p.contains('\\')){return None}
    let ext=tail.last()?.rsplit_once('.')?.1.to_ascii_lowercase();
    matches!(ext.as_str(),"png"|"jpg"|"jpeg"|"webp"|"bmp"|"gif"|"tif"|"tiff").then_some(group)
}
pub fn sort_pictures(paths:&mut [String],cover:Option<&str>){
    if let Some(cover)=cover {
        let cover=cover.rsplit(['/', '\\']).next().unwrap_or(cover);
        // Retain the supplied order for the remaining original pictures.
        paths.sort_by_key(|p|!p.rsplit('/').next().is_some_and(|s|s.eq_ignore_ascii_case(cover)));
    }
}

// A small presentation-only HTML fragment reader. Preserve paragraphs, lists,
// line breaks and Unicode; ignore styling, executable content and remote images.
// Bambu descriptions can be HTML-escaped an extra time after XML parsing.
fn tag_end(s:&str)->Option<usize>{
    let mut quote=None;
    for (i,c) in s.char_indices().skip(1){
        if let Some(q)=quote {if c==q{quote=None;}continue}
        match c {'\''|'"'=>quote=Some(c),'>'=>return Some(i),'<'=>return None,_=>{}}
    }None
}
fn tag_name(s:&str)->Option<(bool,String)>{
    let s=s.trim_start();let closing=s.starts_with('/');let s=if closing{&s[1..]}else{s};
    if !s.as_bytes().first().is_some_and(|b|b.is_ascii_alphabetic()){return None}
    let name=s.split(|c:char|!c.is_ascii_alphanumeric()&&c!='-'&&c!=':').next()?;
    Some((closing,name.to_ascii_lowercase()))
}
fn looks_html(s:&str)->bool{
    s.match_indices('<').any(|(i,_)|tag_end(&s[i..]).and_then(|end|tag_name(&s[i+1..i+end])).is_some_and(|(_,n)|matches!(n.as_str(),"p"|"br"|"div"|"ol"|"ul"|"li"|"span"|"b"|"strong"|"i"|"em"|"a"|"h1"|"h2"|"h3"|"h4"|"h5"|"h6"|"pre"|"table"|"tr"|"img"|"script"|"style"|"html"|"body"|"blockquote"|"hr")))
}
fn line_break(out:&mut String,n:usize){
    while out.ends_with(' ')||out.ends_with('\t'){out.pop();}
    if out.is_empty(){return}
    let have=out.bytes().rev().take_while(|&b|b==b'\n').count();
    for _ in have..n{out.push('\n');}
}
fn append_text(out:&mut String,s:&str,pre:bool){
    let s=decode(s);
    if pre {out.push_str(&s);return}
    for c in s.chars(){
        if c.is_whitespace(){if !out.is_empty()&&!out.ends_with(' ')&&!out.ends_with('\n'){out.push(' ');}}
        else if !c.is_control(){out.push(c);}
    }
}
pub fn description(raw:&str)->String{
    let mut text=raw.to_owned();
    for _ in 0..3 {if looks_html(&text){break}let next=decode(&text);if next==text{break}text=next;}
    if !looks_html(&text){return text.replace("\r\n","\n").replace('\r',"\n").trim().to_owned()}
    let mut out=String::new();let mut rest=text.as_str();let mut lists:Vec<Option<usize>>=Vec::new();let mut skip:Option<String>=None;let mut pre=false;
    while !rest.is_empty(){
        if rest.starts_with("<!--") {if let Some(i)=rest.find("-->"){rest=&rest[i+3..];continue}else{break}}
        if rest.starts_with('<'){
            if let Some(end)=tag_end(rest){
                if let Some((closing,name))=tag_name(&rest[1..end]){
                    rest=&rest[end+1..];
                    if let Some(hidden)=&skip {if closing&&name==*hidden{skip=None;}continue}
                    if !closing&&matches!(name.as_str(),"script"|"style"|"head"|"iframe"|"object"){skip=Some(name);continue}
                    match name.as_str(){
                        "p"|"div"|"blockquote"|"section"|"h1"|"h2"|"h3"|"h4"|"h5"|"h6"|"hr"=>{
                            // Editors often wrap each list item in a paragraph.
                            // Keep its marker on the same line as the content.
                            let last=out.rsplit('\n').next().unwrap_or("").trim();
                            let marker=last=="•"||last.strip_suffix('.').is_some_and(|s|!s.is_empty()&&s.bytes().all(|b|b.is_ascii_digit()));
                            if lists.is_empty()||closing||!marker{line_break(&mut out,if lists.is_empty(){2}else{1});}
                        },
                        "br"=>{while out.ends_with(' '){out.pop();}out.push('\n');},
                        "ol"|"ul"=>{if closing{lists.pop();line_break(&mut out,2);}else{line_break(&mut out,1);lists.push(if name=="ol"{Some(1)}else{None});}},
                        "li"=>{line_break(&mut out,1);if !closing{for _ in 1..lists.len(){out.push_str("  ");}if let Some(Some(n))=lists.last_mut(){out.push_str(&format!("{n}. "));*n+=1;}else{out.push_str("• ");}}},
                        "tr"=>line_break(&mut out,1),"td"|"th" if closing=>out.push_str("  "),
                        "pre"=>{line_break(&mut out,2);pre=!closing;},
                        _=>{}
                    }continue
                }
            }
            if skip.is_none(){out.push('<');}rest=&rest[1..];continue
        }
        let end=rest.find('<').unwrap_or(rest.len());if skip.is_none(){append_text(&mut out,&rest[..end],pre);}rest=&rest[end..];
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn search_fallback_encodes_title_without_inventing_model_id(){
        assert_eq!(makerworld_search_url("Fish &amp; café").as_deref(),Some("https://makerworld.com/en/search/models?keyword=Fish%20%26%20caf%C3%A9"));
        assert!(makerworld_search_url(" ").is_none());
        let mut m=BTreeMap::new();m.insert("DesignerId".into(),"opaque-cloud-id".into());assert!(model_url(&m).is_none());
    }
    #[test]fn html_paragraphs_and_entities(){assert_eq!(description("&lt;p&gt;Fish &amp;amp; chips &amp;#x1F41F;&lt;/p&gt;&lt;ol&gt;&lt;li&gt;First&lt;/li&gt;&lt;li&gt;Second&lt;/li&gt;&lt;/ol&gt;&lt;p&gt;A&lt;br&gt;B&lt;/p&gt;"),"Fish & chips 🐟\n\n1. First\n2. Second\n\nA\nB");assert_eq!(description("First\nSecond &amp; third"),"First\nSecond & third");}
    #[test]fn paragraph_wrapped_list_items(){assert_eq!(description("<ol><li><p>First</p></li><li><p>Second</p></li></ol>"),"1. First\n2. Second");}
    #[test]fn html_ignores_scripts(){assert_eq!(description("<p>A</p><script>window.alert(1)</script><p>B</p>"),"A\n\nB");}
    #[test]fn gallery_excludes_generated_assets(){assert_eq!(picture_group("Auxiliaries/Model Pictures/a.jpg"),Some(0));assert_eq!(picture_group("Auxiliaries/Profile Pictures/b.PNG"),Some(1));for s in ["Metadata/plate_1.png","Auxiliaries/.thumbnails/thumbnail_3mf.png","Auxiliaries/Assembly Guide/a.jpg","Auxiliaries/Model Pictures/../x.png"]{assert_eq!(picture_group(s),None);}}
    #[test]fn cup_metadata_resolves_only_via_public_id_response(){
        let mut m=BTreeMap::new();
        for (k,v) in [("DesignModelId","US3adc3cfb0272d6"),("DesignProfileId","667938960"),("DesignRegion","US"),("DesignerUserId","2892347005"),("DesignerCover","d3a60533f6acb3bf.png"),("Origin","original")]{m.insert(k.into(),v.into());}
        assert!(model_url(&m).is_none());
        let lookup=MakerWorldLookup::from_metadata(&m).unwrap();
        assert_eq!(lookup.endpoint(),"https://api.bambulab.com/v1/design-service/model/US3adc3cfb0272d6");
        // Fixture uses the public ID supplied by the user, not a live API response.
        assert_eq!(lookup.parse_response(br#"{"id":2543472}"#).unwrap(),"https://makerworld.com/es/models/2543472");
        for bad in [br#"{"id":0}"#.as_slice(),br#"{"profileId":667938960}"#,br#"{"id":-1}"#,br#"{"id":"https://evil.example/"}"#,b"<html>"]{assert!(lookup.parse_response(bad).is_err());}
        m.remove("DesignModelId");assert!(MakerWorldLookup::from_metadata(&m).is_none());
    }
    #[test]fn regional_aliases_and_no_path_injection(){
        let mut m=BTreeMap::new();m.insert("DesignModelId".into(),"../../other".into());
        m.insert("DesignId".into(),"CNabcdef123456".into());
        let lookup=MakerWorldLookup::from_metadata(&m).unwrap();
        assert_eq!(lookup.endpoint(),"https://api.bambulab.cn/v1/design-service/model/CNabcdef123456");
        assert_eq!(lookup.parse_response(br#"{"id":"123"}"#).unwrap(),"https://makerworld.com.cn/models/123");
        m.remove("DesignId");assert!(MakerWorldLookup::from_metadata(&m).is_none());
    }
    #[test]fn only_explicit_public_sources_are_linked_offline(){
        let mut m=BTreeMap::new();m.insert("DesignModelId".into(),"DSM000123".into());assert!(model_url(&m).is_none());
        m.insert("DesignerCover".into(),"https://makerworld.bblmw.com/makerworld/model/DSM000789/photo.jpg".into());assert!(model_url(&m).is_none());
        m.insert("MakerWorldModelId".into(),"456".into());assert_eq!(model_url(&m).as_deref(),Some("https://makerworld.com/es/models/456"));
        m.insert("Origin".into(),"https://www.printables.com/model/42".into());assert_eq!(model_url(&m).as_deref(),Some("https://www.printables.com/model/42"));
        m.clear();m.insert("Origin".into(),"file:///C:/test".into());assert!(model_url(&m).is_none());
    }
}
