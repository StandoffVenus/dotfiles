//! Import of Notion's "Markdown & CSV" export (an extracted folder, or
//! the .zip itself). Pages become pages, folders of sub-pages nest under
//! their page, and each `.csv` becomes a database whose rows are pages.
//!
//! Notion's CSV carries no column types, so they are inferred from the
//! values. Attachments, images and cross-page links are not imported;
//! links stay as plain links. The whole import is one undo step.

use crate::database::{new_property, PropKind, Property, Value, View};
use crate::markdown::import_ops;
use crate::model::{Block, BlockKind, Op, Span};
use crate::order::key_between;
use crate::store::{Error, Result, Store};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub pages: usize,
    pub databases: usize,
    pub rows: usize,
    pub skipped: Vec<String>,
}

fn io(e: std::io::Error) -> Error {
    Error::Invalid(format!("io: {e}"))
}

/// "Title 0123…(32 hex)" -> "Title".
pub fn strip_id(stem: &str) -> &str {
    if let Some((head, tail)) = stem.rsplit_once(' ') {
        if tail.len() == 32 && tail.bytes().all(|b| b.is_ascii_hexdigit()) {
            return head;
        }
    }
    stem
}

// ---------- CSV ----------

/// RFC 4180: quoted fields, `""` escapes, embedded newlines, CRLF.
pub fn parse_csv(src: &str) -> Vec<Vec<String>> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let (mut rows, mut row, mut field) = (vec![], vec![], String::new());
    let (mut quoted, mut any) = (false, false);
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        any = true;
        if quoted {
            match c {
                '"' if it.peek() == Some(&'"') => {
                    field.push('"');
                    it.next();
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
        } else {
            match c {
                '"' => quoted = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    any = false;
                }
                _ => field.push(c),
            }
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn month(name: &str) -> Option<u32> {
    const M: [&str; 12] = [
        "january", "february", "march", "april", "may", "june", "july", "august", "september", "october",
        "november", "december",
    ];
    M.iter().position(|m| *m == name.to_lowercase()).map(|i| i as u32 + 1)
}

/// "January 10, 2026" or "2026-01-10" (a trailing " → …" range end is
/// dropped) to ISO.
pub fn parse_date(s: &str) -> Option<String> {
    let s = s.split('→').next()?.trim();
    let iso = |y: i64, m: u32, d: u32| ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| format!("{y:04}-{m:02}-{d:02}"));
    let p: Vec<&str> = s.split('-').collect();
    if p.len() == 3 && p[0].len() == 4 {
        return iso(p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
    }
    let (md, y) = s.rsplit_once(", ")?;
    let (mon, d) = md.split_once(' ')?;
    iso(y.trim().parse().ok()?, month(mon)?, d.trim().parse().ok()?)
}

pub fn infer(values: &[&str]) -> PropKind {
    let vals: Vec<&str> = values.iter().copied().filter(|v| !v.is_empty()).collect();
    if vals.is_empty() {
        return PropKind::Text;
    }
    if vals.iter().all(|v| v.parse::<f64>().is_ok()) {
        return PropKind::Number;
    }
    if vals.iter().all(|v| matches!(*v, "Yes" | "No")) {
        return PropKind::Checkbox;
    }
    if vals.iter().all(|v| parse_date(v).is_some()) {
        return PropKind::Date;
    }
    if vals.iter().all(|v| v.starts_with("http://") || v.starts_with("https://")) {
        return PropKind::Url;
    }
    let tokens: Vec<&str> = vals.iter().flat_map(|v| v.split(", ")).collect();
    let mut distinct: Vec<&str> = tokens.clone();
    distinct.sort();
    distinct.dedup();
    let repeating = distinct.len() < tokens.len();
    let multi = vals.iter().any(|v| v.contains(", "));
    if repeating && distinct.len() <= 12 {
        let options = distinct.iter().map(|s| s.to_string()).collect();
        return if multi { PropKind::MultiSelect { options } } else { PropKind::Select { options } };
    }
    PropKind::Text
}

fn to_value(kind: &PropKind, raw: &str) -> Option<Value> {
    if raw.is_empty() {
        return None;
    }
    Some(match kind {
        PropKind::Number => Value::Number(raw.parse().ok()?),
        PropKind::Checkbox => Value::Checkbox(raw == "Yes"),
        PropKind::Date => Value::Date(parse_date(raw)?),
        PropKind::Url => Value::Url(raw.into()),
        PropKind::Select { .. } => Value::Select(raw.into()),
        PropKind::MultiSelect { .. } => Value::Multi(raw.split(", ").map(String::from).collect()),
        PropKind::Relation { .. } | PropKind::Text => Value::Text(raw.into()),
    })
}

// ---------- tree walk ----------

struct Ctx<'a> {
    store: &'a Store,
    ops: Vec<Op>,
    report: Report,
    /// Last order key used per parent, since parents are pending.
    keys: HashMap<Option<String>, String>,
}

impl Ctx<'_> {
    fn add(&mut self, parent: Option<&str>, kind: BlockKind, title: &str) -> Result<String> {
        let slot = self.keys.entry(parent.map(String::from)).or_insert_with(String::new);
        let prev = if slot.is_empty() {
            self.store.children(parent)?.last().map(|b| b.order_key.clone())
        } else {
            Some(slot.clone())
        };
        let key = key_between(prev.as_deref(), None);
        *slot = key.clone();
        let mut b = Block::new(parent, kind, "", key);
        if !title.is_empty() {
            b.text = vec![Span::plain(title)];
        }
        let id = b.id.clone();
        self.ops.push(Op::Insert { block: b });
        Ok(id)
    }

    fn body(&mut self, parent: &str, md: &str) -> Result<()> {
        let (ops, _) = import_ops(self.store, Some(parent), md)?;
        self.ops.extend(ops);
        Ok(())
    }
}

/// Drop the leading `# Title` and, when `props` is non-empty, the
/// `Key: value` property lines Notion writes under it for database rows.
fn strip_header<'a>(md: &'a str, props: &[String]) -> String {
    let mut lines = md.lines().peekable();
    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }
    if lines.peek().is_some_and(|l| l.starts_with("# ")) {
        lines.next();
    }
    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }
    while lines.peek().is_some_and(|l| {
        l.split_once(": ").is_some_and(|(k, _)| props.iter().any(|p| p == k))
            || props.iter().any(|p| l.trim_end() == format!("{p}:"))
    }) {
        lines.next();
    }
    lines.collect::<Vec<_>>().join("\n")
}

struct Listing {
    md: Vec<PathBuf>,
    csv: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

fn list(dir: &Path) -> Result<Listing> {
    let mut l = Listing { md: vec![], csv: vec![], dirs: vec![] };
    let mut entries: Vec<PathBuf> = fs::read_dir(dir).map_err(io)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            l.dirs.push(p);
        } else {
            match p.extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
                Some("md") => l.md.push(p),
                Some("csv") => l.csv.push(p),
                _ => {}
            }
        }
    }
    Ok(l)
}

fn stem(p: &Path) -> String {
    p.file_stem().unwrap().to_string_lossy().to_string()
}

fn csv_title(p: &Path) -> String {
    let s = stem(p);
    strip_id(s.strip_suffix("_all").unwrap_or(&s)).to_string()
}

fn walk(ctx: &mut Ctx<'_>, dir: &Path, parent: Option<&str>) -> Result<()> {
    let l = list(dir)?;
    let mut used_dirs: Vec<&Path> = vec![];

    // Databases first: prefer the `_all.csv` (every column) over `.csv`.
    let mut csvs: BTreeMap<String, &PathBuf> = BTreeMap::new();
    for c in &l.csv {
        let t = csv_title(c);
        let all = stem(c).ends_with("_all");
        if all || !csvs.contains_key(&t) {
            csvs.insert(t, c);
        }
    }
    for (title, csv) in &csvs {
        let row_dir = l.dirs.iter().find(|d| strip_id(&d.file_name().unwrap().to_string_lossy()) == title.as_str());
        if let Some(d) = row_dir {
            used_dirs.push(d);
        }
        database(ctx, parent, title, csv, row_dir.map(|d| d.as_path()))?;
    }

    for md in &l.md {
        let raw = fs::read_to_string(md).map_err(io)?;
        let t = stem(md);
        let title = strip_id(&t).to_string();
        let id = ctx.add(parent, BlockKind::Page, &title)?;
        ctx.report.pages += 1;
        ctx.body(&id, &strip_header(&raw, &[]))?;
        if let Some(d) = l.dirs.iter().find(|d| d.file_name().unwrap().to_string_lossy() == t.as_str()
            || strip_id(&d.file_name().unwrap().to_string_lossy()) == title.as_str())
        {
            used_dirs.push(d);
            walk(ctx, d, Some(&id))?;
        }
    }

    // Folders with neither a page nor a database of their own.
    for d in &l.dirs {
        if used_dirs.contains(&d.as_path()) {
            continue;
        }
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        let sub = list(d)?;
        if sub.md.is_empty() && sub.csv.is_empty() && sub.dirs.is_empty() {
            continue; // attachments only
        }
        let id = ctx.add(parent, BlockKind::Page, strip_id(&name))?;
        ctx.report.pages += 1;
        walk(ctx, d, Some(&id))?;
    }
    Ok(())
}

fn database(ctx: &mut Ctx<'_>, parent: Option<&str>, title: &str, csv: &Path, row_dir: Option<&Path>) -> Result<()> {
    let table = parse_csv(&fs::read_to_string(csv).map_err(io)?);
    let Some((header, data)) = table.split_first() else {
        ctx.report.skipped.push(format!("{title}: empty csv"));
        return Ok(());
    };
    // Column 0 is the title; the rest become properties.
    let props: Vec<Property> = header
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, name)| {
            let col: Vec<&str> = data.iter().map(|r| r.get(i).map(String::as_str).unwrap_or("")).collect();
            new_property(name, infer(&col))
        })
        .collect();
    let prop_names: Vec<String> = props.iter().map(|p| p.name.clone()).collect();

    let mut view = View::table("All");
    view.name = "Table".into();
    let db = ctx.add(parent, BlockKind::Database { schema: props.clone(), views: vec![view] }, title)?;
    ctx.report.databases += 1;

    // Row pages live in a folder named after the database.
    let mut bodies: HashMap<String, String> = HashMap::new();
    if let Some(d) = row_dir {
        for md in list(d)?.md {
            let t = stem(&md);
            bodies.insert(strip_id(&t).to_string(), fs::read_to_string(&md).map_err(io)?);
        }
    }

    for r in data {
        let name = r.first().map(String::as_str).unwrap_or("");
        let mut values = BTreeMap::new();
        for (p, raw) in props.iter().zip(r.iter().skip(1)) {
            if let Some(v) = to_value(&p.kind, raw) {
                values.insert(p.id.clone(), v);
            }
        }
        let id = ctx.add(Some(&db), BlockKind::Row { values }, name)?;
        ctx.report.rows += 1;
        if let Some(md) = bodies.get(name) {
            ctx.body(&id, &strip_header(md, &prop_names))?;
        }
    }
    Ok(())
}

/// Import an extracted export folder under `parent`.
pub fn import_dir(store: &mut Store, parent: Option<&str>, dir: &Path) -> Result<Report> {
    // Exports usually wrap everything in one folder; look through it.
    let mut dir = dir.to_path_buf();
    loop {
        let l = list(&dir)?;
        if l.md.is_empty() && l.csv.is_empty() && l.dirs.len() == 1 {
            dir = l.dirs[0].clone();
        } else {
            break;
        }
    }
    let mut ctx = Ctx { store, ops: vec![], report: Report::default(), keys: HashMap::new() };
    walk(&mut ctx, &dir, parent)?;
    let (ops, report) = (ctx.ops, ctx.report);
    if !ops.is_empty() {
        store.apply(ops)?;
    }
    Ok(report)
}

fn unzip(zip_path: &Path, dest: &Path) -> Result<()> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip_path).map_err(io)?)
        .map_err(|e| Error::Invalid(format!("zip: {e}")))?;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(|e| Error::Invalid(format!("zip: {e}")))?;
        // `enclosed_name` rejects absolute paths and `..` traversal.
        let Some(rel) = f.enclosed_name() else { continue };
        let out = dest.join(rel);
        if f.is_dir() {
            fs::create_dir_all(&out).map_err(io)?;
        } else {
            if let Some(p) = out.parent() {
                fs::create_dir_all(p).map_err(io)?;
            }
            let mut w = fs::File::create(&out).map_err(io)?;
            std::io::copy(&mut f, &mut w).map_err(io)?;
        }
    }
    Ok(())
}

/// Import a Notion export `.zip`. Large workspaces arrive as a zip of
/// zips ("Part-1.zip", …); nested archives are unpacked too.
pub fn import_zip(store: &mut Store, parent: Option<&str>, zip_path: &Path) -> Result<Report> {
    let tmp = std::env::temp_dir().join(format!("tessera-import-{}-{}", std::process::id(), uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&tmp).map_err(io)?;
    let result = (|| {
        unzip(zip_path, &tmp)?;
        let mut pending = vec![tmp.clone()];
        while let Some(d) = pending.pop() {
            for e in fs::read_dir(&d).map_err(io)?.filter_map(|e| e.ok()) {
                let p = e.path();
                if p.is_dir() {
                    pending.push(p);
                } else if p.extension().is_some_and(|x| x == "zip") {
                    let sub = p.with_extension("");
                    fs::create_dir_all(&sub).map_err(io)?;
                    unzip(&p, &sub)?;
                    fs::remove_file(&p).map_err(io)?;
                    pending.push(sub);
                }
            }
        }
        import_dir(store, parent, &tmp)
    })();
    let _ = fs::remove_dir_all(&tmp);
    result
}
