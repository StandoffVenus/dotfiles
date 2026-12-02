use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tessera_core::database::*;
use tessera_core::markdown::export;
use tessera_core::notion_import::*;
use tessera_core::{BlockKind, Store};

const ID1: &str = "0123456789abcdef0123456789abcdef";
const ID2: &str = "fedcba9876543210fedcba9876543210";
const ID3: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn w(base: &Path, rel: &str, body: &str) {
    let p = base.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tessera-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn make_export(root: &Path) {
    // Wrapper folder, a page with a sub-page folder, a database with row pages.
    let r = "Export-1";
    w(root, &format!("{r}/Home {ID1}.md"), "# Home\n\nWelcome to **home**.\n\n- a\n- b\n");
    w(root, &format!("{r}/Home {ID1}/Child {ID2}.md"), "# Child\n\nHello from the child.\n");
    w(root, &format!("{r}/Home {ID1}/image.png"), "not really a png");
    w(
        root,
        &format!("{r}/Tasks {ID3}_all.csv"),
        "\u{feff}Name,Status,Points,Due,Tags,Done,Link\r\n\
         write core,Done,5,\"January 10, 2026\",\"a, b\",Yes,https://x.test/1\r\n\
         write ui,Doing,8,\"March 1, 2026\",b,No,https://x.test/2\r\n\
         \"quote \"\"me\"\"\",Todo,,,\"a, c\",No,\r\n\
         \"multi\nline\",Todo,3,,a,Yes,https://x.test/3\r\n",
    );
    w(root, &format!("{r}/Tasks {ID3}.csv"), "Name\nwrite core\n");
    w(
        root,
        &format!("{r}/Tasks/write core {ID2}.md"),
        "# write core\n\nStatus: Done\nPoints: 5\n\nRow body text.\n",
    );
}

fn first_db(s: &Store) -> tessera_core::Block {
    fn find(s: &Store, p: Option<&str>) -> Option<tessera_core::Block> {
        for b in s.children(p).unwrap() {
            if matches!(b.kind, BlockKind::Database { .. }) {
                return Some(b);
            }
            if let Some(f) = find(s, Some(&b.id)) {
                return Some(f);
            }
        }
        None
    }
    find(s, None).expect("a database")
}

#[test]
fn csv_parser_handles_quotes_newlines_and_bom() {
    let rows = parse_csv("\u{feff}a,b\r\n\"x,1\",\"he said \"\"hi\"\"\"\r\n\"l1\nl2\",\n");
    assert_eq!(rows, vec![vec!["a", "b"], vec!["x,1", "he said \"hi\""], vec!["l1\nl2", ""]]);
    assert_eq!(parse_csv("a,b"), vec![vec!["a", "b"]]);
}

#[test]
fn dates_and_types() {
    assert_eq!(parse_date("January 10, 2026").as_deref(), Some("2026-01-10"));
    assert_eq!(parse_date("2026-02-03").as_deref(), Some("2026-02-03"));
    assert_eq!(parse_date("March 1, 2026 → March 5, 2026").as_deref(), Some("2026-03-01"));
    assert_eq!(parse_date("nope"), None);
    assert_eq!(strip_id(&format!("Page {ID1}")), "Page");
    assert_eq!(strip_id("Page zzz"), "Page zzz");
    assert_eq!(infer(&["1", "2.5", ""]), PropKind::Number);
    assert_eq!(infer(&["Yes", "No"]), PropKind::Checkbox);
    assert!(matches!(infer(&["a", "a", "b"]), PropKind::Select { .. }));
    assert!(matches!(infer(&["a, b", "b", "a"]), PropKind::MultiSelect { .. }));
    assert_eq!(infer(&["unique one", "unique two"]), PropKind::Text);
}

#[test]
fn imports_pages_database_and_rows() {
    let root = tmp("dir");
    make_export(&root);
    let mut s = Store::in_memory().unwrap();
    let rep = import_dir(&mut s, None, &root).unwrap();
    assert_eq!((rep.pages, rep.databases, rep.rows), (2, 1, 4));

    // Pages: Home (with body) containing Child.
    let tops = s.children(None).unwrap();
    let home = tops.iter().find(|b| b.plain_text() == "Home").unwrap();
    let md = export(&s, &home.id).unwrap();
    assert!(md.contains("Welcome to **home**.") && md.contains("- a\n- b\n"), "{md}");
    assert!(s.children(Some(&home.id)).unwrap().iter().any(|b| b.plain_text() == "Child"));

    // Database: _all.csv wins, types inferred, values typed.
    let db = first_db(&s);
    assert_eq!(db.plain_text(), "Tasks");
    let (schema, _) = schema_of(&s, &db.id).unwrap();
    let kind = |n: &str| schema.iter().find(|p| p.name == n).unwrap().kind.clone();
    assert!(matches!(kind("Status"), PropKind::Select { .. }));
    assert_eq!(kind("Points"), PropKind::Number);
    assert_eq!(kind("Due"), PropKind::Date);
    assert!(matches!(kind("Tags"), PropKind::MultiSelect { .. }));
    assert_eq!(kind("Done"), PropKind::Checkbox);
    assert_eq!(kind("Link"), PropKind::Url);

    let view = View::table("v");
    let rs = rows(&s, &db.id, &view).unwrap();
    assert_eq!(rs.len(), 4);
    let pid = |n: &str| schema.iter().find(|p| p.name == n).unwrap().id.clone();
    let core = rs.iter().find(|r| r.plain_text() == "write core").unwrap();
    assert_eq!(cell(core, &pid("Due")), Some(Value::Date("2026-01-10".into())));
    assert_eq!(cell(core, &pid("Tags")), Some(Value::Multi(vec!["a".into(), "b".into()])));
    assert_eq!(cell(core, &pid("Done")), Some(Value::Checkbox(true)));
    assert!(rs.iter().any(|r| r.plain_text() == "quote \"me\""));
    assert!(rs.iter().any(|r| r.plain_text() == "multi\nline"));

    // Row page body: property lines stripped, prose kept.
    let body = export(&s, &core.id).unwrap();
    assert_eq!(body, "Row body text.\n");

    // The whole import is a single undo step.
    assert!(s.undo().unwrap());
    assert!(s.children(None).unwrap().is_empty());
    fs::remove_dir_all(&root).ok();
}

#[test]
fn imports_zip_with_nested_zip_and_rejects_path_traversal() {
    let src = tmp("zsrc");
    make_export(&src);
    let dir = tmp("zout");

    // Inner zip holds the export; outer zip holds the inner one.
    let zip_dir = |root: &Path, out: &Path| {
        let mut z = zip::ZipWriter::new(fs::File::create(out).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        fn rec(z: &mut zip::ZipWriter<fs::File>, base: &Path, d: &Path, opt: zip::write::SimpleFileOptions) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    rec(z, base, &p, opt);
                } else {
                    z.start_file(p.strip_prefix(base).unwrap().to_string_lossy(), opt).unwrap();
                    z.write_all(&fs::read(&p).unwrap()).unwrap();
                }
            }
        }
        rec(&mut z, root, root, opt);
        z.finish().unwrap();
    };
    let inner = dir.join("Part-1.zip");
    zip_dir(&src, &inner);
    let outer = dir.join("export.zip");
    {
        let mut z = zip::ZipWriter::new(fs::File::create(&outer).unwrap());
        z.start_file("Part-1.zip", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(&fs::read(&inner).unwrap()).unwrap();
        // A traversal entry must not escape the temp dir.
        z.start_file("../../evil.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }
    let mut s = Store::in_memory().unwrap();
    let rep = import_zip(&mut s, None, &outer).unwrap();
    assert_eq!((rep.pages, rep.databases, rep.rows), (2, 1, 4));
    assert!(!std::env::temp_dir().parent().unwrap().join("evil.txt").exists());
    fs::remove_dir_all(&src).ok();
    fs::remove_dir_all(&dir).ok();
}
