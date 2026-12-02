use tessera_core::markdown::{export, import, parse_inline, render_inline};
use tessera_core::{Block, BlockKind, Mark, Op, Span, Store};

fn page(s: &mut Store, title: &str) -> String {
    let key = s.next_key(None).unwrap();
    let p = Block::new(None, BlockKind::Page, title, key);
    let id = p.id.clone();
    s.apply(vec![Op::Insert { block: p }]).unwrap();
    id
}

const DOC: &str = "# Title

Some **bold**, *italic*, `code`, ~~gone~~ and a [link](https://example.com).

- one
  - nested
    - deeper
- two

1. first
2. second

- [ ] todo
- [x] done

> quoted

---

```rust
fn main() {}
```
";

#[test]
fn markdown_round_trips() {
    let mut s = Store::in_memory().unwrap();
    let p = page(&mut s, "p");
    import(&mut s, Some(&p), DOC).unwrap();
    assert_eq!(export(&s, &p).unwrap(), DOC);
}

#[test]
fn import_is_one_undo_step() {
    let mut s = Store::in_memory().unwrap();
    let p = page(&mut s, "p");
    import(&mut s, Some(&p), DOC).unwrap();
    assert!(!s.children(Some(&p)).unwrap().is_empty());
    assert!(s.undo().unwrap());
    assert!(s.children(Some(&p)).unwrap().is_empty());
    assert!(s.redo().unwrap());
    assert_eq!(export(&s, &p).unwrap(), DOC);
}

#[test]
fn undo_redo_text_move_and_subtree_delete() {
    let mut s = Store::in_memory().unwrap();
    let p = page(&mut s, "p");
    let ids = import(&mut s, Some(&p), "- a\n  - a1\n- b\n").unwrap();
    let before = export(&s, &p).unwrap();

    // Edit text.
    let a = s.get(&ids[0]).unwrap().unwrap();
    s.apply(vec![Op::SetText { id: a.id.clone(), old: a.text.clone(), new: vec![Span::plain("A!")] }]).unwrap();
    assert!(export(&s, &p).unwrap().starts_with("- A!"));
    s.undo().unwrap();
    assert_eq!(export(&s, &p).unwrap(), before);

    // Delete a subtree, undo restores children after parents.
    let ops = s.remove_subtree_ops(&a.id).unwrap();
    s.apply(ops).unwrap();
    assert_eq!(export(&s, &p).unwrap(), "- b\n");
    s.undo().unwrap();
    assert_eq!(export(&s, &p).unwrap(), before);

    // Move b to the front.
    let b = s.get(&ids[1]).unwrap().unwrap();
    let first = s.children(Some(&p)).unwrap()[0].order_key.clone();
    let new_key = tessera_core::order::key_between(None, Some(&first));
    s.apply(vec![Op::Move {
        id: b.id.clone(),
        old_parent: b.parent_id.clone(),
        old_key: b.order_key.clone(),
        new_parent: b.parent_id.clone(),
        new_key,
    }])
    .unwrap();
    assert!(export(&s, &p).unwrap().starts_with("- b\n- a"));
    s.undo().unwrap();
    assert_eq!(export(&s, &p).unwrap(), before);
}

#[test]
fn new_edit_clears_redo_and_failed_tx_applies_nothing() {
    let mut s = Store::in_memory().unwrap();
    let p = page(&mut s, "p");
    import(&mut s, Some(&p), "x\n").unwrap();
    s.undo().unwrap();
    import(&mut s, Some(&p), "y\n").unwrap();
    assert!(!s.redo().unwrap());

    // Second op fails (no such block): the first must roll back too.
    let good = Block::new(Some(&p), BlockKind::Paragraph, "z", "zz".into());
    let bad = Op::SetText { id: "missing".into(), old: vec![], new: vec![] };
    assert!(s.apply(vec![Op::Insert { block: good.clone() }, bad]).is_err());
    assert!(s.get(&good.id).unwrap().is_none());
    // Removing a block that still has children is rejected.
    let kids = s.children(Some(&p)).unwrap();
    assert!(!kids.is_empty());
    assert!(s.apply(vec![Op::Remove { block: s.get(&p).unwrap().unwrap() }]).is_err());
}

#[test]
fn search_follows_edits_and_undo() {
    let mut s = Store::in_memory().unwrap();
    let p = page(&mut s, "Reading list");
    let ids = import(&mut s, Some(&p), "Dune is a novel\n\nNeuromancer too\n").unwrap();
    assert_eq!(s.search("dun").unwrap().len(), 1);
    assert_eq!(s.search("novel dune").unwrap().len(), 1);
    assert_eq!(s.search("neuro").unwrap()[0].0, ids[1]);
    let b = s.get(&ids[0]).unwrap().unwrap();
    s.apply(vec![Op::SetText { id: b.id.clone(), old: b.text.clone(), new: vec![Span::plain("Hyperion")] }]).unwrap();
    assert!(s.search("dune").unwrap().is_empty());
    assert_eq!(s.search("hyperion").unwrap().len(), 1);
    s.undo().unwrap();
    assert_eq!(s.search("dune").unwrap().len(), 1);
    assert!(s.search("\"").unwrap().is_empty()); // hostile input is safe
}

#[test]
fn persists_across_reopen_and_keeps_undo_log() {
    let dir = std::env::temp_dir().join(format!("tessera-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("db.sqlite");
    let p;
    {
        let mut s = Store::open(&path).unwrap();
        p = page(&mut s, "p");
        import(&mut s, Some(&p), "hello\n").unwrap();
    }
    let mut s = Store::open(&path).unwrap();
    assert_eq!(export(&s, &p).unwrap(), "hello\n");
    assert!(s.undo().unwrap()); // undo survives a restart
    assert_eq!(export(&s, &p).unwrap(), "");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn inline_marks_round_trip() {
    let spans = parse_inline("a **b** c [d](http://x)");
    assert_eq!(spans[1].marks, vec![Mark::Bold]);
    assert_eq!(render_inline(&spans), "a **b** c [d](http://x)");
    assert_eq!(render_inline(&parse_inline("2 * 3 and [not a link]")), "2 * 3 and [not a link]");
}

#[test]
fn inline_segments_reproduce_source_and_agree_with_marks() {
    use tessera_core::markdown::{inline_segments, Seg};
    for src in [
        "", "plain", "a **b** c", "*i* and `c` and ~~s~~", "[t](http://x) tail", "2 * 3 *", "**unclosed",
        "[no link]", "mixed **bold** *it* `co` [l](u) end", "日本語 **太字** ok", "***", "**",
    ] {
        let segs = inline_segments(src);
        assert_eq!(segs.iter().map(|(t, _)| t.as_str()).collect::<String>(), src, "lossless for {src:?}");
        // The visible (non-marker) text matches what parse_inline keeps,
        // except that a link's URL lives in its mark.
        let visible: String = segs.iter().filter(|(_, k)| *k != Seg::Marker).map(|(t, _)| t.as_str()).collect();
        let parsed: String = parse_inline(src).iter().map(|s| s.text.as_str()).collect();
        assert_eq!(visible, parsed, "visible text for {src:?}");
    }
}
