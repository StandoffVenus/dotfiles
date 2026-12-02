//! The egui front end. All state changes go through `tessera_core::editor`,
//! so everything here is thin drawing plus focus/buffer bookkeeping.

use eframe::egui::{self, Key, Modifiers, RichText, TextEdit};
use std::collections::{HashMap, HashSet};
use tessera_core::database::{self, Layout, PropKind, Property, Sort, Value, View, TITLE};
use tessera_core::editor as ed;
use tessera_core::notion_import;
use tessera_core::{Block, BlockKind, Store};

/// Seconds of idle typing before an edit is committed (and so becomes
/// durable and undoable), even without leaving the field.
const COMMIT_IDLE: f64 = 0.8;

const SLASH: &[(&str, &str)] = &[
    ("text", "Text"),
    ("h1", "Heading 1"),
    ("h2", "Heading 2"),
    ("h3", "Heading 3"),
    ("bullet", "Bulleted list"),
    ("number", "Numbered list"),
    ("todo", "To-do"),
    ("toggle", "Toggle"),
    ("quote", "Quote"),
    ("callout", "Callout"),
    ("code", "Code"),
    ("divider", "Divider"),
];

fn slash_kind(key: &str) -> BlockKind {
    match key {
        "h1" => BlockKind::Heading { level: 1 },
        "h2" => BlockKind::Heading { level: 2 },
        "h3" => BlockKind::Heading { level: 3 },
        "bullet" => BlockKind::Bulleted,
        "number" => BlockKind::Numbered,
        "todo" => BlockKind::Todo { checked: false },
        "toggle" => BlockKind::Toggle,
        "quote" => BlockKind::Quote,
        "callout" => BlockKind::Callout,
        "code" => BlockKind::Code { lang: String::new() },
        "divider" => BlockKind::Divider,
        _ => BlockKind::Paragraph,
    }
}

/// Lay out editable inline Markdown with its marks styled. The galley
/// text is the buffer verbatim so cursor positions stay correct.
fn styled_galley(ui: &egui::Ui, text: &str, font: &egui::FontId, wrap: f32) -> std::sync::Arc<egui::Galley> {
    use egui::text::{LayoutJob, TextFormat};
    use tessera_core::markdown::{inline_segments, Seg};
    let vis = ui.visuals();
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for (t, seg) in inline_segments(text) {
        let base = vis.widgets.inactive.text_color();
        let mut f = TextFormat { font_id: font.clone(), color: base, ..Default::default() };
        match seg {
            Seg::Plain => {}
            Seg::Marker => f.color = vis.weak_text_color(),
            Seg::Bold => {
                f.color = vis.strong_text_color();
                f.extra_letter_spacing = 0.4;
            }
            Seg::Italic => f.italics = true,
            Seg::Strike => f.strikethrough = egui::Stroke::new(1.0, base),
            Seg::Code => {
                f.font_id = egui::FontId::monospace(font.size * 0.93);
                f.background = vis.faint_bg_color;
            }
            Seg::Link => {
                f.color = vis.hyperlink_color;
                f.underline = egui::Stroke::new(1.0, vis.hyperlink_color);
            }
        }
        job.append(&t, 0.0, f);
    }
    ui.painter().layout_job(job)
}

fn slash_matches(buf: &str) -> Vec<(&'static str, &'static str)> {
    let Some(q) = buf.strip_prefix('/') else { return vec![] };
    let q = q.to_lowercase();
    SLASH.iter().copied().filter(|(k, n)| k.contains(&q) || n.to_lowercase().contains(&q)).collect()
}

enum Act {
    Enter(String),
    Indent(String),
    Outdent(String),
    Delete { id: String, focus_prev: bool },
    Toggle(String),
    Kind(String, BlockKind),
    Move(String, i32),
    Slash(String, &'static str),
    OpenToggle(String),
    Shortcut(String),
}

pub struct App {
    pub store: Store,
    pub selected: Option<String>,
    expanded: HashSet<String>,
    open_toggles: HashSet<String>,
    search: String,
    buffers: HashMap<String, String>,
    cell_buf: HashMap<(String, String), String>,
    pending: Option<String>,
    pending_at: f64,
    pub focus: Option<String>,
    pub status: String,
    import_path: String,
    db_filter: String,
    db_view: HashMap<String, usize>,
    new_prop: String,
    new_option: String,
    now: f64,
}

impl App {
    pub fn new(store: Store) -> App {
        let selected = store.children(None).ok().and_then(|c| c.first().map(|b| b.id.clone()));
        App {
            store,
            selected,
            expanded: HashSet::new(),
            open_toggles: HashSet::new(),
            search: String::new(),
            buffers: HashMap::new(),
            cell_buf: HashMap::new(),
            pending: None,
            pending_at: 0.0,
            focus: None,
            status: String::new(),
            import_path: String::new(),
            db_filter: String::new(),
            db_view: HashMap::new(),
            new_prop: String::new(),
            new_option: String::new(),
            now: 0.0,
        }
    }

    // ---------- plumbing ----------

    /// Commit any uncommitted text edit.
    pub fn flush(&mut self) {
        if let Some(id) = self.pending.take() {
            if let Some(buf) = self.buffers.get(&id).cloned() {
                if let Err(e) = ed::set_text(&mut self.store, &id, &buf) {
                    self.status = format!("error: {e}");
                }
            }
        }
    }

    /// Run a store command after flushing text; edit buffers are
    /// dropped afterwards because the store is the source of truth.
    fn run<T>(&mut self, f: impl FnOnce(&mut Store) -> tessera_core::store::Result<T>) -> Option<T> {
        self.flush();
        let r = f(&mut self.store);
        self.buffers.clear();
        self.cell_buf.clear();
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                self.status = format!("error: {e}");
                None
            }
        }
    }

    pub fn undo(&mut self) {
        self.flush();
        self.buffers.clear();
        self.cell_buf.clear();
        match self.store.undo() {
            Ok(true) => self.status = "undone".into(),
            Ok(false) => self.status = "nothing to undo".into(),
            Err(e) => self.status = format!("error: {e}"),
        }
        self.fix_selection();
    }

    pub fn redo(&mut self) {
        self.flush();
        self.buffers.clear();
        self.cell_buf.clear();
        match self.store.redo() {
            Ok(true) => self.status = "redone".into(),
            Ok(false) => self.status = "nothing to redo".into(),
            Err(e) => self.status = format!("error: {e}"),
        }
        self.fix_selection();
    }

    /// Undo can delete the page being shown.
    fn fix_selection(&mut self) {
        if let Some(s) = &self.selected {
            if self.store.get(s).ok().flatten().is_none() {
                self.selected = self.store.children(None).ok().and_then(|c| c.first().map(|b| b.id.clone()));
            }
        }
    }

    pub fn select(&mut self, id: &str) {
        self.flush();
        self.buffers.clear();
        self.cell_buf.clear();
        self.selected = Some(id.into());
        self.db_filter.clear();
    }

    /// Developer/CLI aid: select the first page, database or row whose
    /// title matches, optionally choosing a database view.
    pub fn select_title(&mut self, title: &str, view: usize) {
        fn find(s: &Store, parent: Option<&str>, t: &str) -> Option<String> {
            for b in s.children(parent).ok()? {
                if b.plain_text() == t {
                    return Some(b.id);
                }
                if matches!(b.kind, BlockKind::Page | BlockKind::Database { .. }) {
                    if let Some(f) = find(s, Some(&b.id), t) {
                        return Some(f);
                    }
                }
            }
            None
        }
        if let Some(id) = find(&self.store, None, title) {
            self.select(&id);
            self.db_view.insert(id, view);
        }
    }

    fn buffer(&mut self, b: &Block) -> &mut String {
        self.buffers.entry(b.id.clone()).or_insert_with(|| ed::source_of(b))
    }

    // ---------- frame ----------

    pub fn ui(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        self.now = ctx.input(|i| i.time);
        if self.pending.is_some() {
            if self.now - self.pending_at > COMMIT_IDLE {
                self.flush();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(900));
            }
        }

        // Block-level undo/redo; the editor's own text undo is bypassed.
        let (undo, redo) = ctx.input_mut(|i| {
            let redo = i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y);
            (!redo && i.consume_key(Modifiers::COMMAND, Key::Z), redo)
        });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }

        egui::Panel::left("sidebar").default_size(260.0).show(root, |ui| self.sidebar(ui));
        egui::Panel::bottom("status").show(root, |ui| {
            ui.label(RichText::new(&self.status).small().weak());
        });
        egui::CentralPanel::default().show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(900.0_f32.min(ui.available_width()));
                self.main(ui);
            });
        });
    }

    // ---------- sidebar ----------

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("＋ Page").clicked() {
                if let Some(id) = self.run(|s| ed::new_page(s, None, "Untitled")) {
                    self.selected = Some(id);
                }
            }
            if ui.button("＋ Database").clicked() {
                if let Some(id) = self.run(|s| ed::new_database(s, None, "Untitled database")) {
                    self.selected = Some(id);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.button("↶").on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.undo();
            }
            if ui.button("↷").on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                self.redo();
            }
        });
        let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Search…").desired_width(f32::INFINITY));
        if r.changed() && !self.search.is_empty() {
            self.flush();
        }
        ui.separator();

        if !self.search.trim().is_empty() {
            self.search_results(ui);
        } else {
            egui::ScrollArea::vertical().id_salt("tree").show(ui, |ui| {
                let tops = self.store.children(None).unwrap_or_default();
                for b in tops {
                    self.tree_node(ui, &b);
                }
            });
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.collapsing("Import / export", |ui| {
                ui.label("Notion export (.zip or folder):");
                ui.add(TextEdit::singleline(&mut self.import_path).desired_width(f32::INFINITY));
                if ui.button("Import").clicked() {
                    self.import();
                }
                if ui.button("Copy page as Markdown").clicked() {
                    if let Some(id) = self.selected.clone() {
                        match tessera_core::markdown::export(&self.store, &id) {
                            Ok(md) => {
                                ui.ctx().copy_text(md);
                                self.status = "copied Markdown".into();
                            }
                            Err(e) => self.status = format!("error: {e}"),
                        }
                    }
                }
            });
        });
    }

    fn import(&mut self) {
        let path = std::path::PathBuf::from(self.import_path.trim());
        self.flush();
        self.buffers.clear();
        let r = if path.is_dir() {
            notion_import::import_dir(&mut self.store, None, &path)
        } else if path.extension().is_some_and(|e| e == "zip") {
            notion_import::import_zip(&mut self.store, None, &path)
        } else {
            self.status = "import: give a .zip or an extracted folder".into();
            return;
        };
        self.status = match r {
            Ok(r) => format!("imported {} pages, {} databases, {} rows", r.pages, r.databases, r.rows),
            Err(e) => format!("import failed: {e}"),
        };
    }

    fn search_results(&mut self, ui: &mut egui::Ui) {
        let hits = self.store.search(&self.search).unwrap_or_default();
        if hits.is_empty() {
            ui.weak("No matches");
        }
        let mut go = None;
        egui::ScrollArea::vertical().id_salt("hits").show(ui, |ui| {
            for (id, snip) in hits {
                let page = ed::owning_page(&self.store, &id).ok().flatten();
                let title = page
                    .as_ref()
                    .and_then(|p| self.store.get(p).ok().flatten())
                    .map(|b| b.plain_text())
                    .unwrap_or_default();
                if ui.button(RichText::new(format!("{title}\n{snip}")).small()).clicked() {
                    go = page;
                }
            }
        });
        if let Some(p) = go {
            self.select(&p);
            self.search.clear();
        }
    }

    fn tree_node(&mut self, ui: &mut egui::Ui, b: &Block) {
        if !matches!(b.kind, BlockKind::Page | BlockKind::Database { .. }) {
            return;
        }
        let kids: Vec<Block> = self
            .store
            .children(Some(&b.id))
            .unwrap_or_default()
            .into_iter()
            .filter(|c| matches!(c.kind, BlockKind::Page | BlockKind::Database { .. }))
            .collect();
        let icon = if matches!(b.kind, BlockKind::Database { .. }) { "▦" } else { "📄" };
        let title = if b.text.is_empty() { "Untitled".to_string() } else { b.plain_text() };
        let sel = self.selected.as_deref() == Some(&b.id);
        let open = self.expanded.contains(&b.id);
        let mut menu: Option<&str> = None;
        let mut clicked = false;
        let mut toggled = false;
        ui.horizontal(|ui| {
            if kids.is_empty() {
                ui.add_space(18.0);
            } else if ui.small_button(if open { "▾" } else { "▸" }).clicked() {
                toggled = true;
            }
            let r = ui.selectable_label(sel, format!("{icon} {title}"));
            clicked = r.clicked();
            r.context_menu(|ui| {
                if ui.button("New subpage").clicked() {
                    menu = Some("page");
                    ui.close();
                }
                if ui.button("New database").clicked() {
                    menu = Some("db");
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    menu = Some("delete");
                    ui.close();
                }
            });
        });
        if toggled {
            if open { self.expanded.remove(&b.id); } else { self.expanded.insert(b.id.clone()); }
        }
        if clicked {
            self.select(&b.id);
        }
        match menu {
            Some("page") => {
                if let Some(id) = self.run(|s| ed::new_page(s, Some(&b.id), "Untitled")) {
                    self.expanded.insert(b.id.clone());
                    self.selected = Some(id);
                }
            }
            Some("db") => {
                if let Some(id) = self.run(|s| ed::new_database(s, Some(&b.id), "Untitled database")) {
                    self.expanded.insert(b.id.clone());
                    self.selected = Some(id);
                }
            }
            Some("delete") => {
                self.run(|s| ed::delete(s, &b.id));
                self.fix_selection();
            }
            _ => {}
        }
        if open {
            ui.indent(("tree", &b.id), |ui| {
                for k in &kids {
                    self.tree_node(ui, k);
                }
            });
        }
    }

    // ---------- main area ----------

    fn main(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.selected.clone() else {
            ui.add_space(40.0);
            ui.heading("Welcome to Tessera");
            ui.label("Create a page with “＋ Page”, or import a Notion export from the sidebar.");
            return;
        };
        let Some(b) = self.store.get(&id).ok().flatten() else {
            self.selected = None;
            return;
        };

        // Breadcrumbs.
        let crumbs = ed::ancestors(&self.store, &id).unwrap_or_default();
        if !crumbs.is_empty() {
            let mut go = None;
            ui.horizontal(|ui| {
                for c in &crumbs {
                    let t = if c.text.is_empty() { "Untitled".into() } else { c.plain_text() };
                    if ui.link(t).clicked() {
                        go = Some(c.id.clone());
                    }
                    ui.weak("/");
                }
            });
            if let Some(g) = go {
                self.select(&g);
                return;
            }
        }

        self.title(ui, &b);
        match &b.kind {
            BlockKind::Database { .. } => self.database(ui, &b),
            BlockKind::Row { .. } => {
                self.row_props(ui, &b);
                ui.separator();
                self.blocks(ui, &b.id);
                self.add_block_button(ui, &b.id);
            }
            _ => {
                self.blocks(ui, &b.id);
                self.add_block_button(ui, &b.id);
            }
        }
    }

    fn title(&mut self, ui: &mut egui::Ui, b: &Block) {
        let eid = egui::Id::unique(("title", &b.id));
        let buf = self.buffer(b);
        let r = ui.add(
            TextEdit::singleline(buf)
                .id(eid)
                .font(egui::FontId::proportional(32.0))
                .hint_text("Untitled")
                .frame(egui::Frame::NONE)
                .desired_width(f32::INFINITY),
        );
        if r.changed() {
            self.pending = Some(b.id.clone());
            self.pending_at = self.now;
        }
        if r.lost_focus() {
            self.flush();
        }
    }

    fn add_block_button(&mut self, ui: &mut egui::Ui, parent: &str) {
        ui.add_space(8.0);
        let kids = self.store.children(Some(parent)).unwrap_or_default();
        let empty_tail = kids.last().is_some_and(|b| b.kind == BlockKind::Paragraph && b.text.is_empty());
        if !empty_tail && ui.add(egui::Button::new(RichText::new("＋ Add a block").weak()).frame(false)).clicked() {
            if let Some(id) = self.run(|s| ed::append(s, parent, BlockKind::Paragraph, "")) {
                self.focus = Some(id);
            }
        }
    }

    // ---------- blocks ----------

    fn blocks(&mut self, ui: &mut egui::Ui, parent: &str) {
        let kids = self.store.children(Some(parent)).unwrap_or_default();
        let mut number = 0;
        for b in kids {
            number = if b.kind == BlockKind::Numbered { number + 1 } else { 0 };
            self.block_row(ui, &b, number);
            let has_kids = !self.store.children(Some(&b.id)).unwrap_or_default().is_empty();
            let show = has_kids && (b.kind != BlockKind::Toggle || self.open_toggles.contains(&b.id));
            if show {
                ui.indent(("kids", &b.id), |ui| self.blocks(ui, &b.id));
            }
        }
    }

    fn block_row(&mut self, ui: &mut egui::Ui, b: &Block, number: usize) {
        let eid = egui::Id::unique(("blk", &b.id));
        let focused = ui.memory(|m| m.has_focus(eid));
        let mut act: Option<Act> = None;

        // Key handling must see the event before the TextEdit does.
        if focused {
            let buf_empty = self.buffer(b).is_empty();
            let slash = !slash_matches(self.buffer(b)).is_empty() && self.buffer(b).starts_with('/');
            let first_slash = slash_matches(self.buffer(b)).first().map(|s| s.0);
            ui.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    act = Some(match (slash, first_slash) {
                        (true, Some(k)) => Act::Slash(b.id.clone(), k),
                        _ => Act::Enter(b.id.clone()),
                    });
                } else if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                    act = Some(Act::Outdent(b.id.clone()));
                } else if i.consume_key(Modifiers::NONE, Key::Tab) {
                    act = Some(Act::Indent(b.id.clone()));
                } else if buf_empty && i.consume_key(Modifiers::NONE, Key::Backspace) {
                    act = Some(Act::Delete { id: b.id.clone(), focus_prev: true });
                }
            });
        }

        ui.horizontal_top(|ui| {
            match &b.kind {
                BlockKind::Bulleted => {
                    ui.label("•");
                }
                BlockKind::Numbered => {
                    ui.label(format!("{number}."));
                }
                BlockKind::Todo { checked } => {
                    let mut c = *checked;
                    if ui.checkbox(&mut c, "").changed() {
                        act = Some(Act::Toggle(b.id.clone()));
                    }
                }
                BlockKind::Toggle => {
                    let open = self.open_toggles.contains(&b.id);
                    if ui.small_button(if open { "▾" } else { "▸" }).clicked() {
                        act = Some(Act::OpenToggle(b.id.clone()));
                    }
                }
                BlockKind::Callout => {
                    ui.label("💡");
                }
                BlockKind::Quote => {
                    ui.label(RichText::new("┃").weak());
                }
                _ => {}
            }

            if b.kind == BlockKind::Divider {
                ui.separator();
            } else {
                let (font, hint) = match &b.kind {
                    BlockKind::Heading { level: 1 } => (egui::FontId::proportional(28.0), "Heading 1"),
                    BlockKind::Heading { level: 2 } => (egui::FontId::proportional(23.0), "Heading 2"),
                    BlockKind::Heading { .. } => (egui::FontId::proportional(19.0), "Heading 3"),
                    BlockKind::Code { .. } => (egui::FontId::monospace(14.0), "Code"),
                    _ => (egui::FontId::proportional(15.0), "Type '/' for commands"),
                };
                let width = (ui.available_width() - 48.0).max(40.0);
                let hint = if focused || !matches!(b.kind, BlockKind::Paragraph) { hint } else { "" };
                let mut focus_here = false;
                if self.focus.as_deref() == Some(&b.id) {
                    focus_here = true;
                    self.focus = None;
                    let len = self.buffer(b).chars().count();
                    if let Some(mut st) = TextEdit::load_state(ui.ctx(), eid) {
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(len))));
                        st.store(ui.ctx(), eid);
                    }
                }
                let buf = self.buffers.entry(b.id.clone()).or_insert_with(|| ed::source_of(b));
                let base_font = font.clone();
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| styled_galley(ui, text.as_str(), &base_font, wrap);
                let mut te = TextEdit::multiline(buf)
                    .id(eid)
                    .font(font)
                    .hint_text(hint)
                    .desired_rows(1)
                    .desired_width(width)
                    .lock_focus(true)
                    .frame(egui::Frame::NONE);
                if matches!(b.kind, BlockKind::Code { .. }) {
                    te = te.code_editor();
                } else {
                    te = te.layouter(&mut layouter);
                }
                let r = ui.add(te);
                if focus_here {
                    r.request_focus();
                }
                if r.changed() {
                    self.pending = Some(b.id.clone());
                    self.pending_at = self.now;
                    if act.is_none() {
                        act = Some(Act::Shortcut(b.id.clone()));
                    }
                }
                if r.lost_focus() && act.is_none() {
                    self.flush();
                }
            }

            ui.menu_button("⋮", |ui| {
                ui.label(RichText::new("Turn into").weak());
                for (k, name) in SLASH {
                    if ui.button(*name).clicked() {
                        act = Some(Act::Kind(b.id.clone(), slash_kind(k)));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Move up").clicked() {
                    act = Some(Act::Move(b.id.clone(), -1));
                    ui.close();
                }
                if ui.button("Move down").clicked() {
                    act = Some(Act::Move(b.id.clone(), 1));
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    act = Some(Act::Delete { id: b.id.clone(), focus_prev: false });
                    ui.close();
                }
            });
        });

        // Slash menu under the block being typed in.
        if focused {
            let m = slash_matches(self.buffers.get(&b.id).map(String::as_str).unwrap_or(""));
            if !m.is_empty() {
                ui.indent(("slash", &b.id), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        for (i, (k, name)) in m.iter().enumerate() {
                            let label = if i == 0 { format!("↵ {name}") } else { name.to_string() };
                            if ui.selectable_label(i == 0, label).clicked() {
                                act = Some(Act::Slash(b.id.clone(), k));
                            }
                        }
                    });
                });
            }
        }

        if let Some(a) = act {
            self.act(a);
        }
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Enter(id) => {
                if let Some(n) = self.run(|s| ed::enter(s, &id)) {
                    self.focus = Some(n);
                }
            }
            Act::Indent(id) => {
                self.run(|s| ed::indent(s, &id));
                self.focus = Some(id);
            }
            Act::Outdent(id) => {
                self.run(|s| ed::outdent(s, &id));
                self.focus = Some(id);
            }
            Act::Delete { id, focus_prev } => {
                let prev = if focus_prev { ed::previous_in_page(&self.store, &id).ok().flatten() } else { None };
                self.run(|s| ed::delete(s, &id));
                self.focus = prev;
            }
            Act::Toggle(id) => {
                self.run(|s| ed::toggle_todo(s, &id));
            }
            Act::Kind(id, k) => {
                self.run(|s| ed::set_kind(s, &id, k));
            }
            Act::Move(id, d) => {
                self.run(|s| ed::move_by(s, &id, d));
            }
            Act::Slash(id, key) => {
                self.pending = None;
                self.run(|s| ed::convert_clear(s, &id, slash_kind(key)));
                self.focus = Some(id);
            }
            Act::OpenToggle(id) => {
                if !self.open_toggles.remove(&id) {
                    self.open_toggles.insert(id);
                }
            }
            Act::Shortcut(id) => {
                let src = self.buffers.get(&id).cloned().unwrap_or_default();
                // Typing a Markdown marker converts the block in place.
                self.pending = None;
                match ed::shortcut(&mut self.store, &id, &src) {
                    Ok(Some(rest)) => {
                        self.buffers.insert(id.clone(), rest);
                        self.focus = Some(id);
                    }
                    Ok(None) => {
                        self.pending = Some(id);
                        self.pending_at = self.now;
                    }
                    Err(e) => self.status = format!("error: {e}"),
                }
            }
        }
    }

    // ---------- databases ----------

    fn current_view(&mut self, db: &str, views: &[View]) -> View {
        let i = (*self.db_view.get(db).unwrap_or(&0)).min(views.len().saturating_sub(1));
        views.get(i).cloned().unwrap_or_else(|| View::table("Table"))
    }

    fn database(&mut self, ui: &mut egui::Ui, db: &Block) {
        let Ok((schema, views)) = database::schema_of(&self.store, &db.id) else { return };
        let mut view = self.current_view(&db.id, &views);

        ui.horizontal(|ui| {
            for (i, v) in views.iter().enumerate() {
                let sel = v.id == view.id;
                let icon = if matches!(v.layout, Layout::Board { .. }) { "▥" } else { "▤" };
                if ui.selectable_label(sel, format!("{icon} {}", v.name)).clicked() {
                    self.db_view.insert(db.id.clone(), i);
                }
            }
            ui.separator();
            ui.add(TextEdit::singleline(&mut self.db_filter).hint_text("Filter by title…").desired_width(160.0));
            if ui.button("＋ Row").clicked() {
                self.run(|s| ed::add_row(s, &db.id, ""));
            }
            self.add_property_menu(ui, db, &schema);
        });
        ui.add_space(4.0);

        // The title filter is transient; sorts persist with the view.
        let base = view.clone();
        view.filters.extend(ed::title_filter(&self.db_filter));

        match view.layout.clone() {
            Layout::Table => self.table(ui, db, &schema, &view, &base),
            Layout::Board { group_by } => self.board(ui, db, &schema, &view, &group_by),
        }
    }

    fn add_property_menu(&mut self, ui: &mut egui::Ui, db: &Block, _schema: &[Property]) {
        ui.menu_button("＋ Property", |ui| {
            ui.add(TextEdit::singleline(&mut self.new_prop).hint_text("Name").desired_width(140.0));
            let kinds: [(&str, PropKind); 7] = [
                ("Text", PropKind::Text),
                ("Number", PropKind::Number),
                ("Select", PropKind::Select { options: vec![] }),
                ("Multi-select", PropKind::MultiSelect { options: vec![] }),
                ("Date", PropKind::Date),
                ("Checkbox", PropKind::Checkbox),
                ("URL", PropKind::Url),
            ];
            for (name, kind) in kinds {
                if ui.button(name).clicked() {
                    let n = if self.new_prop.trim().is_empty() { name.to_string() } else { self.new_prop.trim().to_string() };
                    self.run(|s| ed::add_property(s, &db.id, &n, kind));
                    self.new_prop.clear();
                    ui.close();
                }
            }
        });
    }

    fn header(&mut self, ui: &mut egui::Ui, db: &Block, view: &View, p: Option<&Property>, name: &str) {
        let prop = p.map(|p| p.id.clone()).unwrap_or_else(|| TITLE.into());
        let cur = view.sorts.first().filter(|s| s.prop == prop).map(|s| s.desc);
        let arrow = match cur { Some(false) => " ▲", Some(true) => " ▼", None => "" };
        let r = ui.add(egui::Button::new(RichText::new(format!("{name}{arrow}")).strong()).frame(false));
        let mut sort_to: Option<Option<bool>> = None;
        if r.clicked() {
            sort_to = Some(match cur { None => Some(false), Some(false) => Some(true), Some(true) => None });
        }
        let mut remove = false;
        let mut option: Option<String> = None;
        if let Some(p) = p {
            r.context_menu(|ui| {
                if let PropKind::Select { .. } | PropKind::MultiSelect { .. } = p.kind {
                    ui.add(TextEdit::singleline(&mut self.new_option).hint_text("New option").desired_width(120.0));
                    if ui.button("Add option").clicked() && !self.new_option.trim().is_empty() {
                        option = Some(self.new_option.trim().to_string());
                        self.new_option.clear();
                        ui.close();
                    }
                }
                if ui.button("Delete property").clicked() {
                    remove = true;
                    ui.close();
                }
            });
        }
        if let Some(s) = sort_to {
            // `view` here is the saved view, without the transient title filter.
            let mut v = view.clone();
            v.sorts = s.map(|d| vec![Sort { prop: prop.clone(), desc: d }]).unwrap_or_default();
            self.run(|st| ed::set_view(st, &db.id, v));
        }
        if remove {
            self.run(|s| ed::remove_property(s, &db.id, &prop));
        }
        if let Some(o) = option {
            self.run(|s| ed::add_option(s, &db.id, &prop, &o));
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, db: &Block, schema: &[Property], view: &View, base: &View) {
        let rows = database::rows(&self.store, &db.id, view).unwrap_or_default();
        let mut open: Option<String> = None;
        let mut del: Option<String> = None;
        egui::ScrollArea::horizontal().id_salt(("tbl", &db.id)).show(ui, |ui| {
            egui::Grid::new(("grid", &db.id)).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                ui.label("");
                self.header(ui, db, base, None, "Name");
                for p in schema {
                    self.header(ui, db, base, Some(p), &p.name);
                }
                ui.end_row();
                for r in &rows {
                    if ui.small_button("↗").on_hover_text("Open").clicked() {
                        open = Some(r.id.clone());
                    }
                    self.title_cell(ui, r);
                    for p in schema {
                        self.cell_editor(ui, r, p);
                    }
                    ui.menu_button("⋮", |ui| {
                        if ui.button("Delete row").clicked() {
                            del = Some(r.id.clone());
                            ui.close();
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if rows.is_empty() {
            ui.weak("No rows. Use “＋ Row”.");
        }
        if let Some(r) = open {
            self.select(&r);
        }
        if let Some(r) = del {
            self.run(|s| ed::delete(s, &r));
        }
    }

    fn title_cell(&mut self, ui: &mut egui::Ui, r: &Block) {
        let key = (r.id.clone(), TITLE.to_string());
        let buf = self.cell_buf.entry(key).or_insert_with(|| ed::source_of(r));
        let resp = ui.add_sized([190.0, 22.0], TextEdit::singleline(buf).hint_text("Untitled"));
        if resp.lost_focus() {
            let v = buf.clone();
            let id = r.id.clone();
            self.run(|s| ed::set_text(s, &id, &v));
        }
    }

    /// One editable cell for property `p` of `row`.
    fn cell_editor(&mut self, ui: &mut egui::Ui, row: &Block, p: &Property) {
        let cur = database::cell(row, &p.id);
        let mut set: Option<Option<Value>> = None;
        let key = (row.id.clone(), p.id.clone());
        match &p.kind {
            PropKind::Text | PropKind::Url | PropKind::Date | PropKind::Number => {
                let buf = self.cell_buf.entry(key).or_insert_with(|| cur.as_ref().map(Value::display).unwrap_or_default());
                let hint = if p.kind == PropKind::Date { "YYYY-MM-DD" } else { "" };
                let r = ui.add_sized([if p.kind == PropKind::Number { 70.0 } else { 130.0 }, 22.0], TextEdit::singleline(buf).hint_text(hint));
                if r.lost_focus() {
                    let t = buf.trim().to_string();
                    if t.is_empty() {
                        set = Some(None);
                    } else {
                        let parsed = match &p.kind {
                            PropKind::Number => t.parse().ok().map(Value::Number),
                            PropKind::Date => notion_import::parse_date(&t).map(Value::Date),
                            PropKind::Url => Some(Value::Url(t.clone())),
                            _ => Some(Value::Text(t.clone())),
                        };
                        match parsed {
                            Some(v) => set = Some(Some(v)),
                            None => {
                                self.status = format!("“{t}” is not a valid {}", if p.kind == PropKind::Number { "number" } else { "date" });
                                self.cell_buf.remove(&(row.id.clone(), p.id.clone()));
                            }
                        }
                    }
                }
            }
            PropKind::Checkbox => {
                let mut c = matches!(cur, Some(Value::Checkbox(true)));
                if ui.checkbox(&mut c, "").changed() {
                    set = Some(Some(Value::Checkbox(c)));
                }
            }
            PropKind::Select { options } => {
                let shown = cur.as_ref().map(Value::display).unwrap_or_default();
                egui::ComboBox::from_id_salt(("sel", &row.id, &p.id))
                    .selected_text(if shown.is_empty() { "—".to_string() } else { shown.clone() })
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(shown.is_empty(), "—").clicked() {
                            set = Some(None);
                        }
                        for o in options {
                            if ui.selectable_label(&shown == o, o).clicked() {
                                set = Some(Some(Value::Select(o.clone())));
                            }
                        }
                    });
            }
            PropKind::MultiSelect { options } => {
                let mut chosen: Vec<String> = match &cur { Some(Value::Multi(v)) => v.clone(), _ => vec![] };
                let shown = if chosen.is_empty() { "—".to_string() } else { chosen.join(", ") };
                ui.menu_button(shown, |ui| {
                    for o in options {
                        let mut on = chosen.contains(o);
                        if ui.checkbox(&mut on, o).changed() {
                            if on { chosen.push(o.clone()) } else { chosen.retain(|c| c != o) }
                            set = Some(if chosen.is_empty() { None } else { Some(Value::Multi(chosen.clone())) });
                        }
                    }
                    if options.is_empty() {
                        ui.weak("Add options from the column header menu");
                    }
                });
            }
            PropKind::Relation { .. } => {
                ui.weak(cur.as_ref().map(Value::display).unwrap_or_default());
            }
        }
        if let Some(v) = set {
            let (id, pid) = (row.id.clone(), p.id.clone());
            self.run(|s| ed::set_cell(s, &id, &pid, v));
        }
    }

    fn row_props(&mut self, ui: &mut egui::Ui, row: &Block) {
        let Some(db) = row.parent_id.clone() else { return };
        let Ok((schema, _)) = database::schema_of(&self.store, &db) else { return };
        egui::Grid::new(("props", &row.id)).num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            for p in &schema {
                ui.label(RichText::new(&p.name).weak());
                self.cell_editor(ui, row, p);
                ui.end_row();
            }
        });
    }

    fn board(&mut self, ui: &mut egui::Ui, db: &Block, schema: &[Property], view: &View, group_by: &str) {
        let cols = database::board(&self.store, &db.id, schema, view, group_by).unwrap_or_default();
        let labels: Vec<Option<String>> = cols.iter().map(|c| c.0.clone()).collect();
        let mut open = None;
        let mut mv: Option<(String, Option<String>)> = None;
        let mut add: Option<Option<String>> = None;
        if !schema.iter().any(|p| p.id == group_by) {
            ui.weak("This board's grouping property was deleted. Switch to another view.");
            return;
        }
        egui::ScrollArea::horizontal().id_salt(("board", &db.id)).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (ci, (label, rows)) in cols.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(210.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(label.as_deref().unwrap_or("No value")).strong());
                            ui.weak(rows.len().to_string());
                            if ui.small_button("＋").clicked() {
                                add = Some(label.clone());
                            }
                        });
                        for r in rows {
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.set_width(190.0);
                                let t = if r.text.is_empty() { "Untitled".to_string() } else { r.plain_text() };
                                if ui.link(t).clicked() {
                                    open = Some(r.id.clone());
                                }
                                ui.horizontal(|ui| {
                                    if ci > 0 && ui.small_button("◀").on_hover_text("Move left").clicked() {
                                        mv = Some((r.id.clone(), labels[ci - 1].clone()));
                                    }
                                    if ci + 1 < labels.len() && ui.small_button("▶").on_hover_text("Move right").clicked() {
                                        mv = Some((r.id.clone(), labels[ci + 1].clone()));
                                    }
                                });
                            });
                        }
                    });
                    ui.add_space(10.0);
                }
            });
        });
        if let Some(r) = open {
            self.select(&r);
        }
        if let Some((r, to)) = mv {
            let g = group_by.to_string();
            self.run(|s| ed::set_cell(s, &r, &g, to.map(Value::Select)));
        }
        if let Some(to) = add {
            let g = group_by.to_string();
            let dbid = db.id.clone();
            self.run(|s| {
                let id = ed::add_row(s, &dbid, "")?;
                ed::set_cell(s, &id, &g, to.map(Value::Select))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, Pos2, RawInput, Rect, Vec2};
    use tessera_core::markdown::export;

    struct H {
        ctx: egui::Context,
        app: App,
        t: f64,
    }

    impl H {
        fn new() -> H {
            let mut s = Store::in_memory().unwrap();
            tessera_core::demo::seed(&mut s);
            H { ctx: egui::Context::default(), app: App::new(s), t: 0.0 }
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.t += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 720.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(input, |ui| app.ui(ui));
            out.textures_delta.clear(); // no renderer here to consume it
        }

        fn key(&mut self, key: Key, mods: Modifiers) {
            self.frame(vec![Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: mods }]);
        }

        fn type_text(&mut self, t: &str) {
            self.frame(vec![Event::Text(t.into())]);
        }

        fn focus(&mut self, id: &str) {
            self.app.focus = Some(id.into());
            self.frame(vec![]);
            self.frame(vec![]);
        }

        /// Let a pending focus request take effect, as a real frame gap would.
        fn settle(&mut self) {
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn page(&self) -> String {
            tessera_core::markdown::export(&self.app.store, self.app.selected.as_ref().unwrap()).unwrap()
        }
    }

    fn select(h: &mut H, title: &str, view: usize) {
        h.app.select_title(title, view);
        h.frame(vec![]);
    }

    #[test]
    fn renders_every_view_without_panicking() {
        let mut h = H::new();
        for (title, view) in [("Welcome", 0), ("Tasks", 0), ("Tasks", 1), ("Build the UI", 0)] {
            select(&mut h, title, view);
            for _ in 0..3 {
                h.frame(vec![]);
            }
        }
        assert!(h.app.status.is_empty(), "{}", h.app.status);
    }

    fn first_block(h: &H) -> (String, String) {
        let page = h.app.selected.clone().unwrap();
        (page.clone(), h.app.store.children(Some(&page)).unwrap()[0].id.clone())
    }

    #[test]
    fn typing_enter_and_undo() {
        let mut h = H::new();
        select(&mut h, "Welcome", 0);
        let (page, first) = first_block(&h);
        let before = h.page();
        let n = h.app.store.children(Some(&page)).unwrap().len();

        // Type at the end of the heading, then Enter starts a new block.
        h.focus(&first);
        h.type_text("!");
        h.key(Key::Enter, Modifiers::NONE);
        let kids = h.app.store.children(Some(&page)).unwrap();
        assert_eq!(kids.len(), n + 1);
        assert_eq!(kids[0].plain_text(), "Welcome to Tessera!");
        assert!(kids[1].text.is_empty(), "new block is empty");
        assert_eq!(h.app.focus.as_deref(), Some(kids[1].id.as_str()), "new block is to be focused");
        h.settle();
        assert_eq!(h.app.focus, None, "focus request was consumed");
        assert!(h.ctx.memory(|m| m.has_focus(egui::Id::unique(("blk", &kids[1].id)))));

        // Ctrl+Z undoes the new block, then the text edit; Ctrl+Shift+Z redoes.
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.app.store.children(Some(&page)).unwrap().len(), n);
        h.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(h.page(), before);
        h.key(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert!(h.page().contains("Welcome to Tessera!"));
    }

    #[test]
    fn idle_typing_is_committed_without_leaving_the_field() {
        let mut h = H::new();
        select(&mut h, "Welcome", 0);
        let (_, first) = first_block(&h);
        h.focus(&first);
        h.type_text("?");
        assert!(h.app.pending.is_some());
        assert_eq!(h.app.store.get(&first).unwrap().unwrap().plain_text(), "Welcome to Tessera");
        for _ in 0..12 {
            h.frame(vec![]); // ~1.2s of idle frames
        }
        assert!(h.app.pending.is_none());
        assert_eq!(h.app.store.get(&first).unwrap().unwrap().plain_text(), "Welcome to Tessera?");
    }

    #[test]
    fn markdown_shortcut_and_slash_menu_convert_blocks() {
        let mut h = H::new();
        let page = ed::new_page(&mut h.app.store, None, "Scratch").unwrap();
        let b = ed::append(&mut h.app.store, &page, BlockKind::Paragraph, "").unwrap();
        h.app.select(&page);
        h.frame(vec![]);

        h.focus(&b);
        h.type_text("- ");
        assert_eq!(h.app.store.get(&b).unwrap().unwrap().kind, BlockKind::Bulleted);
        h.settle();
        h.type_text("item");
        h.key(Key::Enter, Modifiers::NONE); // new bullet
        h.settle();
        h.type_text("/todo");
        h.key(Key::Enter, Modifiers::NONE); // slash menu picks the first match
        h.settle();
        let kids = h.app.store.children(Some(&page)).unwrap();
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[1].kind, BlockKind::Todo { checked: false });
        assert!(kids[1].text.is_empty(), "slash command text is discarded");
        h.type_text("ship");
        h.key(Key::Tab, Modifiers::NONE); // nests under the bullet
        assert_eq!(h.page(), "- item\n  - [ ] ship\n");
        h.settle();
        h.key(Key::Tab, Modifiers::SHIFT);
        assert_eq!(h.page(), "- item\n\n- [ ] ship\n");
    }

    #[test]
    fn backspace_on_empty_block_deletes_it_and_focuses_previous() {
        let mut h = H::new();
        let page = ed::new_page(&mut h.app.store, None, "Scratch").unwrap();
        let a = ed::append(&mut h.app.store, &page, BlockKind::Paragraph, "a").unwrap();
        let b = ed::append(&mut h.app.store, &page, BlockKind::Paragraph, "").unwrap();
        h.app.select(&page);
        h.frame(vec![]);
        h.focus(&b);
        h.key(Key::Backspace, Modifiers::NONE);
        assert_eq!(h.app.store.children(Some(&page)).unwrap().len(), 1);
        assert_eq!(h.app.focus.as_deref(), Some(a.as_str()));
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.ctx.memory(|m| m.has_focus(egui::Id::unique(("blk", &a)))));
    }

    #[test]
    fn database_edits_and_navigation() {
        let mut h = H::new();
        select(&mut h, "Tasks", 0);
        let db = h.app.selected.clone().unwrap();
        let (schema, _) = database::schema_of(&h.app.store, &db).unwrap();
        let rows_before = h.app.store.children(Some(&db)).unwrap().len();
        h.app.run(|s| ed::add_row(s, &db, "New"));
        h.frame(vec![]);
        assert_eq!(h.app.store.children(Some(&db)).unwrap().len(), rows_before + 1);

        // Board move: card goes to the next column.
        select(&mut h, "Tasks", 1);
        let row = h.app.store.children(Some(&db)).unwrap().into_iter().find(|r| r.plain_text() == "Build the UI").unwrap();
        h.app.run(|s| ed::set_cell(s, &row.id, &schema[0].id, Some(Value::Select("Done".into()))));
        h.frame(vec![]);
        let cols = database::board(&h.app.store, &db, &schema, &database::schema_of(&h.app.store, &db).unwrap().1[1], &schema[0].id).unwrap();
        assert_eq!(cols[2].1.len(), 2); // Done: "Write the core" + "Build the UI"

        // Search finds block text and maps hits to the owning page.
        let hits = h.app.store.search("Tessera").unwrap();
        assert!(!hits.is_empty());
        assert_eq!(h.app.store.get(&ed::owning_page(&h.app.store, &hits[0].0).unwrap().unwrap()).unwrap().unwrap().plain_text(), "Welcome");

        // Row pages open and render with their property editor.
        h.app.select(&row.id);
        h.frame(vec![]);
        h.frame(vec![]);
        assert!(h.app.status.is_empty(), "{}", h.app.status);
        let _ = export(&h.app.store, &row.id).unwrap();
    }
}
