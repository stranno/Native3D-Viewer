//! Read-only project inspection, with optional online model ID resolution.
use crate::three_mf::Project;
use eframe::egui;

use crate::project_content::{description,metadata,model_url,makerworld_search_url,MakerWorldLookup};
use std::{borrow::Cow,fs::File,path::Path};
use anyhow::{Context,Result};
use zip::ZipArchive;

#[derive(Default)]
struct Gallery {
    ready: bool,
    thumbs: Vec<Option<egui::TextureHandle>>,
    selected: usize,
    full: Option<egui::TextureHandle>,
    attempted: Option<usize>,
    expanded: bool,
    status: Option<(bool,String)>,
    clipboard: Option<arboard::Clipboard>,
}
fn texture(ctx:&egui::Context,name:&str,im:image::RgbaImage)->egui::TextureHandle{
    let size=[im.width() as usize,im.height() as usize];
    ctx.load_texture(name,egui::ColorImage::from_rgba_unmultiplied(size,im.as_raw()),egui::TextureOptions::LINEAR)
}
fn fit_image(size:egui::Vec2,max:egui::Vec2)->egui::Vec2{
    size*(max.x.max(1.)/size.x).min(max.y.max(1.)/size.y)
}
impl Gallery {
    fn prepare(&mut self,ctx:&egui::Context,archive:&Path,paths:&[String]){
        if self.ready{return}
        self.ready=true;
        let mut zip=File::open(archive).ok().and_then(|f|ZipArchive::new(f).ok());
        self.thumbs=paths.iter().map(|name|zip.as_mut().and_then(|z|crate::three_mf::read_picture(z,name,192)).map(|im|texture(ctx,name,im))).collect();
    }
    fn select(&mut self,ctx:&egui::Context,archive:&Path,paths:&[String]){
        if self.attempted==Some(self.selected){return}
        self.attempted=Some(self.selected);self.full=None;self.status=None;
        let Some(name)=paths.get(self.selected)else{return};
        let Some(mut z)=File::open(archive).ok().and_then(|f|ZipArchive::new(f).ok())else{return};
        // Keep only one high-resolution image per gallery in GPU memory.
        let limit=ctx.input(|i|i.max_texture_side).clamp(1,4096) as u32;
        self.full=crate::three_mf::read_picture(&mut z,name,limit).map(|im|texture(ctx,name,im));
    }
    fn show(&mut self,ui:&mut egui::Ui,archive:&Path,paths:&[String],heading:&str){
        if paths.is_empty(){return}
        self.prepare(ui.ctx(),archive,paths);self.select(ui.ctx(),archive,paths);
        ui.heading(heading);
        if let Some(tex)=self.full.as_ref().or_else(||self.thumbs.get(self.selected).and_then(Option::as_ref)){
            let size=fit_image(tex.size_vec2(),egui::vec2(ui.available_width(),350.));
            let clicked=ui.vertical_centered(|ui|ui.add(egui::Image::new((tex.id(),size)).sense(egui::Sense::click())).on_hover_text("Click to enlarge").clicked()).inner;
            if clicked{self.expanded=true;}
        }else{ui.label("Picture could not be decoded (missing file, unsupported format or size limit).");}
        ui.horizontal(|ui|{
            if ui.button("<").clicked(){self.selected=(self.selected+paths.len()-1)%paths.len();}
            ui.label(format!("{} / {}",self.selected+1,paths.len()));
            if ui.button(">").clicked(){self.selected=(self.selected+1)%paths.len();}
            if ui.button("Enlarge").clicked(){self.expanded=true;}
        });
        egui::ScrollArea::horizontal().id_salt(heading).show(ui,|ui|{
            ui.horizontal(|ui|{
                for (i,t) in self.thumbs.iter().enumerate(){
                    if let Some(t)=t{
                        let size=fit_image(t.size_vec2(),egui::vec2(112.,82.));
                        if ui.add(egui::ImageButton::new(egui::Image::new((t.id(),size))).selected(i==self.selected)).on_hover_text(format!("Picture {}",i+1)).clicked(){self.selected=i;}
                    }else if ui.selectable_label(i==self.selected,format!("{} (unavailable)",i+1)).clicked(){self.selected=i;}
                }
            });
        });
        // Re-select after a thumbnail or arrow click so the enlarged image
        // and the counter agree in the same frame.
        if self.attempted!=Some(self.selected){ui.ctx().request_repaint();self.select(ui.ctx(),archive,paths);}
    }
    fn picture_action(&mut self,archive:&Path,name:&str,copy:bool)->Result<Option<String>>{
        let mut z=ZipArchive::new(File::open(archive)?)?;
        let bytes=crate::three_mf::read_picture_bytes(&mut z,name)?;
        if copy {
            let image=crate::three_mf::decode_picture(&bytes)?.to_rgba8();
            let (width,height)=image.dimensions();
            if self.clipboard.is_none(){self.clipboard=Some(arboard::Clipboard::new()?);}
            self.clipboard.as_mut().context("Clipboard unavailable")?.set_image(arboard::ImageData{
                width:width as usize,height:height as usize,bytes:Cow::Owned(image.into_raw()),
            })?;
            Ok(Some(format!("Copied image: {width} x {height}")))
        }else{
            let file=name.rsplit('/').next().unwrap_or("picture.png");
            // Do not change format or recompress the embedded author picture.
            let safe:String=file.chars().map(|c|if c.is_control()||matches!(c,'<'|'>'|':'|'"'|'/'|'\\'|'|'|'?'|'*'){'_'}else{c}).collect();
            let mut dialog=rfd::FileDialog::new().set_file_name(&safe);
            if let Some(ext)=file.rsplit_once('.').map(|(_,e)|e){dialog=dialog.add_filter("Original image",&[ext]);}
            let Some(path)=dialog.save_file()else{return Ok(None)};
            std::fs::write(&path,bytes)?;
            Ok(Some(format!("Saved: {}",path.display())))
        }
    }
    fn enlarged(&mut self,ctx:&egui::Context,archive:&Path,paths:&[String],heading:&str){
        if !self.expanded||paths.is_empty(){return}
        self.select(ctx,archive,paths);
        let screen=ctx.input(|i|i.screen_rect().size());
        let mut open=self.expanded;
        egui::Window::new(format!("{heading} — full view"))
            .open(&mut open).default_size([screen.x*0.86,screen.y*0.78]).resizable(true)
            .show(ctx,|ui|{
                ui.horizontal(|ui|{
                    if ui.button("< Previous").clicked(){self.selected=(self.selected+paths.len()-1)%paths.len();}
                    ui.label(format!("{} / {}",self.selected+1,paths.len()));
                    if ui.button("Next >").clicked(){self.selected=(self.selected+1)%paths.len();}
                });
                self.select(ctx,archive,paths);
                if let Some(tex)=self.full.as_ref().or_else(||self.thumbs.get(self.selected).and_then(Option::as_ref)){
                    let size=fit_image(tex.size_vec2(),egui::vec2(ui.available_width(),(screen.y*0.72).min(ui.available_height().max(100.))));
                    let id=tex.id();
                    let mut action=None;
                    ui.vertical_centered(|ui|{
                        let response=ui.add(egui::Image::new((id,size)).sense(egui::Sense::click())).on_hover_text("Right-click to save or copy the original picture");
                        response.context_menu(|ui|{
                            if ui.button("Save image as...").clicked(){action=Some(false);ui.close_menu();}
                            if ui.button("Copy image").clicked(){action=Some(true);ui.close_menu();}
                        });
                    });
                    if let Some(copy)=action {if let Some(name)=paths.get(self.selected){
                        match self.picture_action(archive,name,copy){Ok(Some(msg))=>self.status=Some((true,msg)),Ok(None)=>{},Err(e)=>self.status=Some((false,format!("Image action failed: {e:#}")))}
                    }}
                }else{ui.label("Picture unavailable.");}
                if let Some((ok,msg))=&self.status{if *ok{ui.label(msg);}else{ui.colored_label(egui::Color32::LIGHT_RED,msg);}}
            });
        self.expanded=open;
    }
}

#[derive(Default)]
struct LookupState {
    pending:Option<std::sync::mpsc::Receiver<Result<String,String>>>,
    error:Option<String>,
    attempted:bool,
}
impl LookupState {
    fn start(&mut self,ctx:&egui::Context,lookup:MakerWorldLookup){
        if self.pending.is_some(){return}
        self.attempted=true;self.error=None;
        let (tx,rx)=std::sync::mpsc::channel();
        let ctx=ctx.clone();
        match std::thread::Builder::new().name("makerworld-lookup".into()).spawn(move||{
            let result=lookup.resolve().map_err(|e|format!("{e}"));
            let _=tx.send(result);
            ctx.request_repaint();
        }){
            Ok(_)=>self.pending=Some(rx),
            Err(e)=>self.error=Some(format!("Could not start lookup: {e}")),
        }
    }
    fn poll(&mut self)->Option<String>{
        use std::sync::mpsc::TryRecvError;
        let result=match self.pending.as_ref()?.try_recv(){
            Ok(result)=>result,
            Err(TryRecvError::Empty)=>return None,
            Err(TryRecvError::Disconnected)=>Err("Lookup worker stopped".into()),
        };
        self.pending=None;
        match result{Ok(url)=>Some(url),Err(e)=>{self.error=Some(e);None}}
    }
}

#[derive(Default)]
pub struct ProjectUi {
    pub open: bool,
    tab: usize,
    filter: String,
    model_gallery: Gallery,
    profile_gallery: Gallery,
    text: Option<(String,String,Option<String>)>,
    lookup: LookupState,
}
impl ProjectUi {
    pub fn show(&mut self, ctx:&egui::Context, p:&Project, auto_lookup:&mut bool) {
        if !self.open { return; }
        let request=MakerWorldLookup::from_metadata(&p.metadata);
        if self.text.is_none(){self.text=Some((metadata(&p.metadata,"Description").map(description).unwrap_or_default(),metadata(&p.metadata,"ProfileDescription").map(description).unwrap_or_default(),model_url(&p.metadata).or_else(||request.as_ref().and_then(MakerWorldLookup::cached))));}
        let Self{open,tab,filter,model_gallery,profile_gallery,text,lookup}=self;
        let (desc,profile_desc,url)=text.as_mut().expect("project text initialized");
        if let Some(resolved)=lookup.poll(){*url=Some(resolved);}
        if *auto_lookup && url.is_none() && !lookup.attempted {
            if let Some(req)=request.clone(){lookup.start(ctx,req);}
        }
        if lookup.pending.is_some(){ctx.request_repaint_after(std::time::Duration::from_millis(250));}
        egui::Window::new("3MF Project")
            .open(&mut *open).default_size([780.,680.]).resizable(true)
            .show(ctx,|ui| {
                ui.horizontal(|ui| {
                    for (i,t) in ["Overview","Print profile","Object settings"].into_iter().enumerate(){ui.selectable_value(tab,i,t);}
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("project-scroll").show(ui,|ui| {
                    match *tab {
                        0=>{
                            model_gallery.show(ui,&p.archive,&p.model_pictures,"Model pictures");
                            if p.model_pictures.is_empty()&&p.profile_pictures.is_empty(){ui.small("No author pictures embedded in this project.");}
                            ui.add_space(8.);
                            let title=metadata(&p.metadata,"Title").or_else(||metadata(&p.metadata,"ProfileTitle")).unwrap_or("Untitled project");
                            let title=html_escape::decode_html_entities(title);
                            if let Some(resolved)=url.as_ref(){
                                ui.hyperlink_to(egui::RichText::new(title.as_ref()).heading(),resolved.as_str()).on_hover_text(resolved.as_str());
                            }else{
                                ui.heading(title.as_ref());
                                ui.horizontal_wrapped(|ui|{
                                    if lookup.pending.is_some(){ui.spinner();ui.small("Resolving MakerWorld model ID...");}
                                    else if let Some(req)=request.as_ref(){
                                        if ui.button(if lookup.error.is_some(){"Retry MakerWorld lookup"}else{"Resolve MakerWorld link"})
                                            .on_hover_text(format!("Sends the stored model ID to Bambu Lab: {}",req.endpoint())).clicked(){lookup.start(ui.ctx(),req.clone());}
                                    }else{ui.small("No direct source link or cloud model ID stored.");}
                                    if let Some(raw)=metadata(&p.metadata,"Title").or_else(||metadata(&p.metadata,"ProfileTitle")){
                                        if let Some(search)=makerworld_search_url(raw){ui.hyperlink_to("Search MakerWorld",search).on_hover_text("Opens a title search in your browser. This is not a verified model link.");}
                                    }
                                });
                                if let Some(error)=&lookup.error{ui.small(format!("MakerWorld lookup failed: {error}"));}
                            }
                            if request.is_some(){
                                ui.checkbox(auto_lookup,"Resolve MakerWorld links automatically when Project opens")
                                    .on_hover_text("Optional online lookup. Sends only the model identifier to Bambu Lab; no file upload, login or telemetry. Off by default.");
                            }
                            if let Some(author)=metadata(&p.metadata,"Designer"){ui.label(html_escape::decode_html_entities(author).as_ref());}
                            if !desc.is_empty(){ui.separator();ui.heading("Description");show_description(ui,desc);}
                            if metadata(&p.metadata,"ProfileTitle").is_some()||!profile_desc.is_empty()||!p.profile_pictures.is_empty(){
                                ui.separator();ui.heading("Profile information");
                                if let Some(name)=metadata(&p.metadata,"ProfileTitle"){ui.strong(html_escape::decode_html_entities(name).as_ref());}
                                if let Some(author)=metadata(&p.metadata,"ProfileUserName"){ui.label(html_escape::decode_html_entities(author).as_ref());}
                                profile_gallery.show(ui,&p.archive,&p.profile_pictures,"Profile pictures");
                                if !profile_desc.is_empty(){show_description(ui,profile_desc);}
                            }
                            if let Some(app)=metadata(&p.metadata,"Application"){ui.small(app);}
                            ui.separator();
                            ui.label(format!("Model XML: {:.1} MiB | read + parse: {:.1} ms",p.model_xml_bytes as f64/1048576.,p.model_xml_ms));
                            ui.label(format!("Original triangle instances: {}",p.source_faces));
                            ui.label(format!("Paint-coded triangle instances: {}",p.painted_faces));
                            ui.label(format!("Decoded triangles before optimization: {}",p.decoded_faces));
                            ui.label(format!("Rendered triangles: {}",p.rendered_faces));
                            ui.label(format!("Redundant paint triangles removed: {}",p.decoded_faces.saturating_sub(p.rendered_faces)));
                            ui.label(format!("Indexed vertices: {}",p.indexed_vertices));
                            ui.label(format!("Triangle corners reused: {}",p.rendered_faces.saturating_mul(3).saturating_sub(p.indexed_vertices)));
                            if p.degenerate_faces>0 {ui.small(format!("Source faces with zero/invalid normal: {} (retained; not a manifold check)",p.degenerate_faces));}
                            ui.heading("Filaments");
                            if p.filaments.is_empty(){ui.small("No slicer filament palette stored.");}
                            for (i,f) in p.filaments.iter().enumerate(){
                                ui.horizontal(|ui| {
                                    let (r,_)=ui.allocate_exact_size(egui::vec2(20.,20.),egui::Sense::hover());
                                    let c=f.color.map(|c|egui::Color32::from_rgb(c[0],c[1],c[2])).unwrap_or(egui::Color32::GRAY);
                                    ui.painter().rect_filled(r,3.,c);
                                    ui.label(format!("{} — {} {}{}",i+1,f.kind,f.profile,if f.color.is_none(){" (color unavailable)"}else{""}));
                                });
                            }
                            if !p.plates.is_empty(){ui.heading("Plates");for s in &p.plates {ui.label(s);}ui.small("All build instances are shown at their stored positions. No plate switching or slicing.");}
                            if !p.slice_details.is_empty(){ui.collapsing("Stored slicing results (not recalculated)",|ui|{for (k,v) in &p.slice_details{ui.horizontal_wrapped(|ui|{ui.strong(k);ui.label(v);});}});}
                            ui.collapsing("All model metadata",|ui| {for (k,v) in &p.metadata {ui.label(format!("{k}: {v}"));}});
                        },
                        1=>{
                            ui.small("Read-only values from the saved project. No estimates or slicing.");
                            for (key,label) in [("printer_settings_id","Printer preset"),("printer_model","Printer model"),("print_settings_id","Process preset"),("nozzle_diameter","Nozzle diameter"),("layer_height","Layer height"),("initial_layer_print_height","Initial layer height"),("wall_loops","Wall loops"),("sparse_infill_density","Infill density"),("sparse_infill_pattern","Infill pattern"),("enable_support","Supports"),("support_type","Support type"),("brim_type","Brim type"),("nozzle_temperature","Nozzle temperature"),("hot_plate_temp","Hot plate temperature")] {
                                if let Some(v)=p.settings.get(key){ui.horizontal_wrapped(|ui|{ui.strong(label);ui.label(v);});}
                            }
                            ui.separator();ui.label("All stored profile settings");
                            ui.text_edit_singleline(filter).on_hover_text("Filter by setting name or value");
                            let q=filter.to_lowercase();
                            if p.settings.is_empty(){ui.label("No Bambu/Orca JSON project settings found in this file.");}
                            for (k,v) in &p.settings {if q.is_empty()||k.to_lowercase().contains(&q)||v.to_lowercase().contains(&q) {
                                ui.horizontal_wrapped(|ui|{ui.strong(k);ui.label(v);});
                            }}
                        },
                        _=>{
                            if p.details.is_empty(){ui.label("No object settings stored.");}
                            for (k,v) in &p.details {ui.horizontal_wrapped(|ui|{ui.strong(k);ui.label(v);});}
                        }
                    }
                });
            });
        if *open{
            model_gallery.enlarged(ctx,&p.archive,&p.model_pictures,"Model pictures");
            profile_gallery.enlarged(ctx,&p.archive,&p.profile_pictures,"Profile pictures");
        }
    }
}
fn show_description(ui:&mut egui::Ui,s:&str){
    for paragraph in s.split("\n\n").filter(|p|!p.trim().is_empty()){
        ui.add(egui::Label::new(egui::RichText::new(paragraph).size(14.)).wrap().selectable(true));
        ui.add_space(4.);
    }
}
