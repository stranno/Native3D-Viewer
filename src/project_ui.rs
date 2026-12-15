//! Read-only inspection of information already stored in the 3MF archive.
use crate::three_mf::Project;
use eframe::egui;

#[derive(Default)]
pub struct ProjectUi {
    pub open: bool,
    tab: usize,
    filter: String,
    thumbnail: Option<egui::TextureHandle>,
}
impl ProjectUi {
    pub fn show(&mut self, ctx:&egui::Context, p:&Project) {
        if !self.open { return; }
        if self.thumbnail.is_none() {
            if let Some(im)=&p.thumbnail {
                let size=[im.width() as usize,im.height() as usize];
                self.thumbnail=Some(ctx.load_texture("project-cover",egui::ColorImage::from_rgba_unmultiplied(size,im.as_raw()),egui::TextureOptions::LINEAR));
            }
        }
        let Self{open,tab,filter,thumbnail}=self;
        egui::Window::new("3MF Project")
            .open(open).default_size([620.,560.]).resizable(true)
            .show(ctx,|ui| {
                ui.horizontal(|ui| {
                    for (i,t) in ["Overview","Print profile","Object settings"].into_iter().enumerate(){ui.selectable_value(tab,i,t);}
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("project-scroll").show(ui,|ui| {
                    match *tab {
                        0=>{
                            if let Some(tex)=thumbnail.as_ref() {
                                let size=tex.size_vec2();let factor=(ui.available_width()/size.x).min(320./size.y).min(1.);
                                ui.image((tex.id(),size*factor));
                                ui.small("Stored project thumbnail (not a live render)");
                            }
                            for key in ["Title","ProfileTitle","Designer","ProfileUserName","Description","ProfileDescription","Application"] {
                                for (k,v) in &p.metadata {
                                    if k.rsplit(':').next()==Some(key) && !v.is_empty(){ui.label(format!("{k}: {v}"));}
                                }
                            }
                            ui.separator();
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
    }
}
