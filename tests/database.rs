use tessera_core::database::*;
use tessera_core::{Block, BlockKind, Op, Store};

struct Fx {
    s: Store,
    db: String,
    status: Property,
    pts: Property,
    due: Property,
}

fn fixture() -> Fx {
    let mut s = Store::in_memory().unwrap();
    let status = new_property("Status", PropKind::Select { options: vec!["Todo".into(), "Doing".into(), "Done".into()] });
    let pts = new_property("Points", PropKind::Number);
    let due = new_property("Due", PropKind::Date);
    let k = s.next_key(None).unwrap();
    let dbb = Block::new(
        None,
        BlockKind::Database { schema: vec![status.clone(), pts.clone(), due.clone()], views: vec![View::table("All")] },
        "Tasks",
        k,
    );
    let db = dbb.id.clone();
    let mut ops = vec![Op::Insert { block: dbb }];
    let rows: [(&str, Option<&str>, Option<f64>, Option<&str>); 5] = [
        ("write core", Some("Done"), Some(5.0), Some("2026-01-10")),
        ("write ui", Some("Doing"), Some(8.0), Some("2026-03-01")),
        ("package", Some("Todo"), Some(3.0), None),
        ("Audit export", None, Some(2.0), Some("2026-02-01")),
        ("polish", Some("Todo"), None, Some("2026-04-01")),
    ];
    let mut key = None::<String>;
    for (title, st, pt, du) in rows {
        let mut vals = Vec::new();
        if let Some(x) = st { vals.push((&status, Value::Select(x.into()))); }
        if let Some(x) = pt { vals.push((&pts, Value::Number(x))); }
        if let Some(x) = du { vals.push((&due, Value::Date(x.into()))); }
        let k = tessera_core::order::key_between(key.as_deref(), None);
        key = Some(k.clone());
        ops.push(Op::Insert { block: Block::new(Some(&db), BlockKind::Row { values: values(&vals) }, title, k) });
    }
    s.apply(ops).unwrap();
    Fx { s, db, status, pts, due }
}

fn titles(rows: &[Block]) -> Vec<String> {
    rows.iter().map(|b| b.plain_text()).collect()
}

#[test]
fn filters_and_sorts() {
    let f = fixture();
    let mut v = View::table("v");
    assert_eq!(rows(&f.s, &f.db, &v).unwrap().len(), 5);

    v.filters = vec![Filter { prop: f.status.id.clone(), cond: Cond::Equals(Value::Select("Todo".into())) }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["package", "polish"]);

    v.filters = vec![Filter { prop: TITLE.into(), cond: Cond::Contains("WRITE".into()) }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["write core", "write ui"]);

    v.filters = vec![Filter { prop: f.pts.id.clone(), cond: Cond::Gt(4.0) }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["write core", "write ui"]);

    v.filters = vec![Filter { prop: f.status.id.clone(), cond: Cond::IsEmpty }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["Audit export"]);

    v.filters = vec![Filter { prop: f.due.id.clone(), cond: Cond::Before("2026-03-01".into()) }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["write core", "Audit export"]);

    // Numeric sort, empties last in both directions.
    v.filters = vec![];
    v.sorts = vec![Sort { prop: f.pts.id.clone(), desc: false }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["Audit export", "package", "write core", "write ui", "polish"]);
    v.sorts = vec![Sort { prop: f.pts.id.clone(), desc: true }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["write ui", "write core", "package", "Audit export", "polish"]);

    // Multi-key: status then title (first key wins); title is case-insensitive.
    v.sorts = vec![Sort { prop: f.status.id.clone(), desc: false }, Sort { prop: TITLE.into(), desc: true }];
    assert_eq!(titles(&rows(&f.s, &f.db, &v).unwrap()), ["write ui", "write core", "polish", "package", "Audit export"]);
}

#[test]
fn board_groups_by_select_with_no_value_column() {
    let f = fixture();
    let (schema, _) = schema_of(&f.s, &f.db).unwrap();
    let v = View::table("b");
    let cols = board(&f.s, &f.db, &schema, &v, &f.status.id).unwrap();
    let got: Vec<_> = cols.iter().map(|(l, r)| (l.clone(), titles(r))).collect();
    assert_eq!(got[0], (Some("Todo".into()), vec!["package".into(), "polish".into()]));
    assert_eq!(got[1], (Some("Doing".into()), vec!["write ui".into()]));
    assert_eq!(got[2], (Some("Done".into()), vec!["write core".into()]));
    assert_eq!(got[3], (None, vec!["Audit export".into()]));
}

#[test]
fn schema_and_cell_edits_are_undoable() {
    let mut f = fixture();
    // Move a card to another column = edit its Row values.
    let r = rows(&f.s, &f.db, &View::table("v")).unwrap().into_iter().find(|b| b.plain_text() == "package").unwrap();
    let mut new_kind = r.kind.clone();
    if let BlockKind::Row { values } = &mut new_kind {
        values.insert(f.status.id.clone(), Value::Select("Doing".into()));
    }
    f.s.apply(vec![Op::SetKind { id: r.id.clone(), old: r.kind.clone(), new: new_kind }]).unwrap();
    assert_eq!(cell(&f.s.get(&r.id).unwrap().unwrap(), &f.status.id), Some(Value::Select("Doing".into())));

    // Add a property to the schema.
    let d = f.s.get(&f.db).unwrap().unwrap();
    let mut nk = d.kind.clone();
    if let BlockKind::Database { schema, .. } = &mut nk {
        schema.push(new_property("Owner", PropKind::Text));
    }
    f.s.apply(vec![Op::SetKind { id: d.id.clone(), old: d.kind.clone(), new: nk }]).unwrap();
    assert_eq!(schema_of(&f.s, &f.db).unwrap().0.len(), 4);

    f.s.undo().unwrap();
    assert_eq!(schema_of(&f.s, &f.db).unwrap().0.len(), 3);
    f.s.undo().unwrap();
    assert_eq!(cell(&f.s.get(&r.id).unwrap().unwrap(), &f.status.id), Some(Value::Select("Todo".into())));
}
