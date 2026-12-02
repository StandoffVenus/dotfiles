use tessera_core::database::*;
use tessera_core::editor::*;
use tessera_core::markdown::export;
use tessera_core::{BlockKind, Store};

fn page_with(s: &mut Store, lines: &[(&str, BlockKind)]) -> (String, Vec<String>) {
    let p = new_page(s, None, "p").unwrap();
    let ids = lines.iter().map(|(t, k)| append(s, &p, k.clone(), t).unwrap()).collect();
    (p, ids)
}

#[test]
fn enter_indent_outdent_move_delete() {
    let mut s = Store::in_memory().unwrap();
    let (p, ids) = page_with(&mut s, &[("a", BlockKind::Bulleted), ("b", BlockKind::Bulleted)]);

    // Enter makes a sibling of the same kind; an empty item exits the list.
    let c = enter(&mut s, &ids[1]).unwrap();
    assert_eq!(s.get(&c).unwrap().unwrap().kind, BlockKind::Bulleted);
    assert_eq!(enter(&mut s, &c).unwrap(), c);
    assert_eq!(s.get(&c).unwrap().unwrap().kind, BlockKind::Paragraph);
    delete(&mut s, &c).unwrap();

    // Tab nests b under a; Shift-Tab brings it back after a.
    assert!(indent(&mut s, &ids[1]).unwrap());
    assert_eq!(export(&s, &p).unwrap(), "- a\n  - b\n");
    assert!(!indent(&mut s, &ids[0]).unwrap()); // first item cannot nest
    assert!(outdent(&mut s, &ids[1]).unwrap());
    assert_eq!(export(&s, &p).unwrap(), "- a\n- b\n");
    assert!(!outdent(&mut s, &ids[1]).unwrap()); // already at page level

    // Move and delete (with children), each undoable.
    assert!(move_by(&mut s, &ids[1], -1).unwrap());
    assert_eq!(export(&s, &p).unwrap(), "- b\n- a\n");
    assert!(!move_by(&mut s, &ids[1], -1).unwrap());
    indent(&mut s, &ids[0]).unwrap();
    delete(&mut s, &ids[1]).unwrap();
    assert_eq!(export(&s, &p).unwrap(), "");
    s.undo().unwrap();
    assert_eq!(export(&s, &p).unwrap(), "- b\n  - a\n");
}

#[test]
fn shortcuts_convert_paragraphs() {
    let mut s = Store::in_memory().unwrap();
    let (p, ids) = page_with(&mut s, &(0..6).map(|_| ("", BlockKind::Paragraph)).collect::<Vec<_>>());
    assert_eq!(shortcut(&mut s, &ids[0], "## Title").unwrap().as_deref(), Some("Title"));
    assert_eq!(shortcut(&mut s, &ids[1], "[] buy milk").unwrap().as_deref(), Some("buy milk"));
    assert_eq!(shortcut(&mut s, &ids[2], "1. one").unwrap().as_deref(), Some("one"));
    assert_eq!(shortcut(&mut s, &ids[3], "---").unwrap().as_deref(), Some(""));
    assert_eq!(shortcut(&mut s, &ids[4], "```rust").unwrap().as_deref(), Some(""));
    // Plain prose and a bare marker without its space do not convert.
    assert_eq!(shortcut(&mut s, &ids[5], "just words").unwrap(), None);
    assert_eq!(shortcut(&mut s, &ids[5], "-").unwrap(), None);
    assert_eq!(shortcut(&mut s, &ids[5], "#").unwrap(), None);
    // Already-converted blocks are left alone.
    assert_eq!(shortcut(&mut s, &ids[0], "# again").unwrap(), None);
    let md = export(&s, &p).unwrap();
    assert!(md.starts_with("## Title\n\n- [ ] buy milk\n\n1. one\n\n---\n\n```rust\n```\n"), "{md}");
}

#[test]
fn text_edits_keep_marks_and_skip_noops() {
    let mut s = Store::in_memory().unwrap();
    let (_p, ids) = page_with(&mut s, &[("hi", BlockKind::Paragraph)]);
    assert!(!set_text(&mut s, &ids[0], "hi").unwrap());
    assert!(set_text(&mut s, &ids[0], "hi **there**").unwrap());
    assert_eq!(source_of(&s.get(&ids[0]).unwrap().unwrap()), "hi **there**");
    s.undo().unwrap();
    assert_eq!(source_of(&s.get(&ids[0]).unwrap().unwrap()), "hi");
}

#[test]
fn previous_block_for_backspace() {
    let mut s = Store::in_memory().unwrap();
    let (_p, ids) = page_with(&mut s, &[("a", BlockKind::Bulleted), ("b", BlockKind::Paragraph)]);
    indent_child(&mut s, &ids[0]);
    // b follows a, whose last descendant is its child.
    let child = s.children(Some(&ids[0])).unwrap()[0].id.clone();
    assert_eq!(previous_in_page(&s, &ids[1]).unwrap(), Some(child.clone()));
    assert_eq!(previous_in_page(&s, &child).unwrap(), Some(ids[0].clone()));
    assert_eq!(previous_in_page(&s, &ids[0]).unwrap(), None);
}

fn indent_child(s: &mut Store, parent: &str) {
    append(s, parent, BlockKind::Bulleted, "child").unwrap();
}

#[test]
fn database_commands() {
    let mut s = Store::in_memory().unwrap();
    let db = new_database(&mut s, None, "Tasks").unwrap();
    let (schema, views) = schema_of(&s, &db).unwrap();
    assert_eq!((schema.len(), views.len()), (1, 2));
    let status = schema[0].id.clone();

    let r1 = add_row(&mut s, &db, "one").unwrap();
    let r2 = add_row(&mut s, &db, "two").unwrap();
    set_cell(&mut s, &r1, &status, Some(Value::Select("Doing".into()))).unwrap();
    add_property(&mut s, &db, "Points", PropKind::Number).unwrap();
    let pts = schema_of(&s, &db).unwrap().0[1].id.clone();
    set_cell(&mut s, &r2, &pts, Some(Value::Number(3.0))).unwrap();
    add_option(&mut s, &db, &status, "Blocked").unwrap();
    add_option(&mut s, &db, &status, "Blocked").unwrap(); // idempotent
    match &schema_of(&s, &db).unwrap().0[0].kind {
        PropKind::Select { options } => assert_eq!(options.len(), 4),
        _ => panic!(),
    }

    // Board view groups by status.
    let (schema, views) = schema_of(&s, &db).unwrap();
    let Layout::Board { group_by } = views[1].layout.clone() else { panic!() };
    let cols = board(&s, &db, &schema, &views[1], &group_by).unwrap();
    assert_eq!(cols.iter().find(|c| c.0.as_deref() == Some("Doing")).unwrap().1.len(), 1);
    assert_eq!(cols.last().unwrap().1.len(), 1); // "two" has no status

    // View edits persist; removing a property cleans filters and undoes cleanly.
    let mut v = views[0].clone();
    v.filters = vec![Filter { prop: pts.clone(), cond: Cond::Gt(1.0) }];
    set_view(&mut s, &db, v.clone()).unwrap();
    assert_eq!(rows(&s, &db, &schema_of(&s, &db).unwrap().1[0]).unwrap().len(), 1);
    remove_property(&mut s, &db, &pts).unwrap();
    assert!(schema_of(&s, &db).unwrap().1[0].filters.is_empty());
    s.undo().unwrap();
    assert_eq!(schema_of(&s, &db).unwrap().1[0].filters.len(), 1);
    assert_eq!(schema_of(&s, &db).unwrap().0.len(), 2);

    // Clearing a cell and a no-op set both behave.
    set_cell(&mut s, &r1, &status, None).unwrap();
    assert_eq!(cell(&s.get(&r1).unwrap().unwrap(), &status), None);
    assert!(set_cell(&mut s, &db, &status, None).is_err()); // not a row
}
