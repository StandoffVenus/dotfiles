mod ui;

use eframe::egui;
use std::path::PathBuf;
use tessera_core::Store;

struct Shell {
    app: ui::App,
    /// Developer aid: save a PNG of frame N and exit.
    shot: Option<(PathBuf, u32)>,
    frame: u32,
    shot_slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<egui::ColorImage>>>>,
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
        self.frame += 1;
        let ctx = ui.ctx().clone();
        if let Some((path, at)) = self.shot.clone() {
            if self.frame == at {
                let slot = self.shot_slot.clone();
                ctx.request_screenshot(move |img| *slot.lock().unwrap() = Some(img));
            }
            if let Some(img) = self.shot_slot.lock().unwrap().take() {
                save_png(&path, &img);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self) {
        self.app.flush();
    }
}

fn save_png(path: &PathBuf, img: &egui::ColorImage) {
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(file, img.width() as u32, img.height() as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().expect("png header");
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
    w.write_image_data(&bytes).expect("png data");
}

fn default_db() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("tessera").join("notes.db")
}

fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    let (mut db, mut demo, mut shot, mut select, mut view) = (default_db(), false, None, None, 0usize);
    let mut import: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--db" => db = args.next().expect("--db PATH").into(),
            "--demo" => demo = true,
            "--screenshot" => shot = Some(PathBuf::from(args.next().expect("--screenshot PATH"))),
            "--select" => select = args.next(),
            "--import" => import = Some(PathBuf::from(args.next().expect("--import PATH"))),
            "--view" => view = args.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "-h" | "--help" => {
                println!(concat!(
                    "tessera [--db PATH] [--import NOTION_EXPORT] [--demo] [--select TITLE] [--view N] [--screenshot PNG]\n\n",
                    "  --import  import a Notion \"Markdown & CSV\" export (.zip or folder) and exit\n",
                    "  --db      notes database (default: $XDG_DATA_HOME/tessera/notes.db)"
                ));
                return Ok(());
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    if let Some(p) = db.parent() {
        std::fs::create_dir_all(p).expect("create data dir");
    }
    let mut store = Store::open(&db).unwrap_or_else(|e| {
        eprintln!("cannot open {}: {e}", db.display());
        std::process::exit(1);
    });
    if demo && store.children(None).map(|c| c.is_empty()).unwrap_or(true) {
        tessera_core::demo::seed(&mut store);
    }
    if let Some(path) = import {
        let r = if path.is_dir() {
            tessera_core::notion_import::import_dir(&mut store, None, &path)
        } else {
            tessera_core::notion_import::import_zip(&mut store, None, &path)
        };
        match r {
            Ok(r) => {
                println!("imported {} pages, {} databases, {} rows", r.pages, r.databases, r.rows);
                for s in r.skipped {
                    println!("skipped: {s}");
                }
                return Ok(());
            }
            Err(e) => {
                eprintln!("import failed: {e}");
                std::process::exit(1);
            }
        }
    }
    let mut app = ui::App::new(store);
    if let Some(t) = select {
        app.select_title(&t, view);
    }

    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_title("Tessera")
            .with_app_id("tessera"),
        ..Default::default()
    };
    eframe::run_native("Tessera", opts, Box::new(move |_cc| Ok(Box::new(Shell { app, shot: shot.map(|p| (p, 8)), frame: 0, shot_slot: Default::default() }))))
}
