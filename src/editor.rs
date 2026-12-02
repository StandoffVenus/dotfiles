//! High-level editing commands. Each one is a single undoable
//! transaction; the UI calls these and never builds ops itself.

use crate::database::{new_property, schema_of, Cond, Filter, Layout, PropKind, Property, Sort, Value, View};
use crate::markdown::{classify, parse_inline, render_inline};
use crate::model::{Block, BlockKind, Op};
use crate::order::key_between;
use crate::store::{Error, Result, Store};
use std::collections::BTreeMap;

fn need(store: &Store, id: &str) -> Result<Block> {
    store.get(id)?.ok_or_else(|| Error::Invalid(format!("no block {id}")))
}

/// New page (top level when `parent` is `None`), appended last.
pub fn new_page(store: &mut Store, parent: Option<&str>, title: &str) -> Result<String> {
    let key = store.next_key(parent)?;
    let b = Block::new(parent, BlockKind::Page, title, key);
    let id = b.id.clone();
    store.apply(vec![Op::Insert { block: b }])?;
    Ok(id)
}

/// Append a block as the last child of `parent`.
pub fn append(store: &mut Store, parent: &str, kind: BlockKind, text: &str) -> Result<String> {
    let key = store.next_key(Some(parent))?;
    let b = Block::new(Some(parent), kind, "", key);
    let mut b = b;
    b.text = parse_inline(text);
    let id = b.id.clone();
    store.apply(vec![Op::Insert { block: b }])?;
    Ok(id)
}

/// A new sibling directly after `id`.
pub fn insert_after(store: &mut Store, id: &str, kind: BlockKind, text: &str) -> Result<String> {
    let cur = need(store, id)?;
    let sibs = store.children(cur.parent_id.as_deref())?;
    let next = sibs.iter().skip_while(|b| b.id != id).nth(1).map(|b| b.order_key.clone());
    let key = key_between(Some(&cur.order_key), next.as_deref());
    let mut b = Block::new(cur.parent_id.as_deref(), kind, "", key);
    b.text = parse_inline(text);
    let nid = b.id.clone();
    store.apply(vec![Op::Insert { block: b }])?;
    Ok(nid)
}

/// Commit edited text. `source` is inline Markdown, so marks round-trip.
/// Returns false if nothing changed.
pub fn set_text(store: &mut Store, id: &str, source: &str) -> Result<bool> {
    let cur = need(store, id)?;
    let new = parse_inline(source);
    if new == cur.text {
        return Ok(false);
    }
    store.apply(vec![Op::SetText { id: id.into(), old: cur.text, new }])?;
    Ok(true)
}

pub fn source_of(b: &Block) -> String {
    render_inline(&b.text)
}

/// Markdown shortcuts: typing `# `, `- `, `[] `, `1. `, `> `, `---` or
/// ``` at the start of a paragraph converts it. Returns the new block
/// text when a conversion happened.
pub fn shortcut(store: &mut Store, id: &str, source: &str) -> Result<Option<String>> {
    let cur = need(store, id)?;
    if cur.kind != BlockKind::Paragraph {
        return Ok(None);
    }
    let src = if let Some(r) = source.strip_prefix("[] ") { format!("- [ ] {r}") } else { source.to_string() };
    let converts = |s: &str| s == "---" || s.starts_with("```");
    let (kind, rest) = if let Some(lang) = src.strip_prefix("```") {
        (BlockKind::Code { lang: lang.trim().into() }, "")
    } else {
        let (k, r) = classify(&src);
        // Only convert once the marker is followed by a space (or is a rule).
        if k == BlockKind::Paragraph || (r.is_empty() && !converts(&src) && !src.ends_with(' ')) {
            return Ok(None);
        }
        (k, r)
    };
    let (new_text, shown) = (parse_inline(rest), rest.to_string());
    store.apply(vec![
        Op::SetKind { id: id.into(), old: cur.kind, new: kind },
        Op::SetText { id: id.into(), old: cur.text, new: new_text },
    ])?;
    Ok(Some(shown))
}

pub fn set_kind(store: &mut Store, id: &str, kind: BlockKind) -> Result<()> {
    let cur = need(store, id)?;
    if cur.kind != kind {
        store.apply(vec![Op::SetKind { id: id.into(), old: cur.kind, new: kind }])?;
    }
    Ok(())
}

fn list_like(k: &BlockKind) -> bool {
    matches!(k, BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Todo { .. })
}

/// Enter: an empty list item ends the list; otherwise add a sibling of
/// the same list kind (a fresh unchecked to-do), else a paragraph.
pub fn enter(store: &mut Store, id: &str) -> Result<String> {
    let cur = need(store, id)?;
    if list_like(&cur.kind) && cur.text.is_empty() {
        set_kind(store, id, BlockKind::Paragraph)?;
        return Ok(id.into());
    }
    let kind = match cur.kind {
        BlockKind::Todo { .. } => BlockKind::Todo { checked: false },
        ref k if list_like(k) => k.clone(),
        _ => BlockKind::Paragraph,
    };
    insert_after(store, id, kind, "")
}

/// Tab: nest under the previous sibling.
pub fn indent(store: &mut Store, id: &str) -> Result<bool> {
    let cur = need(store, id)?;
    let sibs = store.children(cur.parent_id.as_deref())?;
    let Some(pos) = sibs.iter().position(|b| b.id == id) else { return Ok(false) };
    if pos == 0 || !list_like(&cur.kind) && !matches!(cur.kind, BlockKind::Paragraph | BlockKind::Toggle) {
        return Ok(false);
    }
    let prev = &sibs[pos - 1];
    if matches!(prev.kind, BlockKind::Divider | BlockKind::Code { .. } | BlockKind::Database { .. }) {
        return Ok(false);
    }
    let key = store.next_key(Some(&prev.id))?;
    store.apply(vec![Op::Move {
        id: id.into(),
        old_parent: cur.parent_id,
        old_key: cur.order_key,
        new_parent: Some(prev.id.clone()),
        new_key: key,
    }])?;
    Ok(true)
}

/// Shift-Tab: lift to the parent's level, right after the parent.
pub fn outdent(store: &mut Store, id: &str) -> Result<bool> {
    let cur = need(store, id)?;
    let Some(pid) = cur.parent_id.clone() else { return Ok(false) };
    let parent = need(store, &pid)?;
    if matches!(parent.kind, BlockKind::Page | BlockKind::Database { .. } | BlockKind::Row { .. }) {
        return Ok(false);
    }
    let sibs = store.children(parent.parent_id.as_deref())?;
    let next = sibs.iter().skip_while(|b| b.id != pid).nth(1).map(|b| b.order_key.clone());
    let key = key_between(Some(&parent.order_key), next.as_deref());
    store.apply(vec![Op::Move {
        id: id.into(),
        old_parent: Some(pid),
        old_key: cur.order_key,
        new_parent: parent.parent_id,
        new_key: key,
    }])?;
    Ok(true)
}

/// Move up (`-1`) or down (`+1`) among siblings.
pub fn move_by(store: &mut Store, id: &str, delta: i32) -> Result<bool> {
    let cur = need(store, id)?;
    let sibs = store.children(cur.parent_id.as_deref())?;
    let Some(pos) = sibs.iter().position(|b| b.id == id) else { return Ok(false) };
    let key = if delta < 0 {
        if pos == 0 { return Ok(false) }
        key_between(pos.checked_sub(2).map(|i| sibs[i].order_key.as_str()), Some(&sibs[pos - 1].order_key))
    } else {
        if pos + 1 >= sibs.len() { return Ok(false) }
        key_between(Some(&sibs[pos + 1].order_key), sibs.get(pos + 2).map(|b| b.order_key.as_str()))
    };
    store.apply(vec![Op::Move {
        id: id.into(),
        old_parent: cur.parent_id.clone(),
        old_key: cur.order_key,
        new_parent: cur.parent_id,
        new_key: key,
    }])?;
    Ok(true)
}

/// Delete a block and everything under it.
pub fn delete(store: &mut Store, id: &str) -> Result<()> {
    let ops = store.remove_subtree_ops(id)?;
    store.apply(ops)?;
    Ok(())
}

/// The block shown just before `id` in a flat, depth-first reading of its
/// page (so Backspace on an empty block can focus it). Nested children
/// of the previous sibling come first.
pub fn previous_in_page(store: &Store, id: &str) -> Result<Option<String>> {
    let cur = need(store, id)?;
    let sibs = store.children(cur.parent_id.as_deref())?;
    let pos = sibs.iter().position(|b| b.id == id).unwrap_or(0);
    if pos == 0 {
        return Ok(cur.parent_id.filter(|p| store.get(p).ok().flatten().is_some_and(|b| !matches!(b.kind, BlockKind::Page | BlockKind::Database { .. } | BlockKind::Row { .. }))));
    }
    let mut last = sibs[pos - 1].id.clone();
    while let Some(c) = store.children(Some(&last))?.last() {
        last = c.id.clone();
    }
    Ok(Some(last))
}

pub fn toggle_todo(store: &mut Store, id: &str) -> Result<()> {
    let cur = need(store, id)?;
    if let BlockKind::Todo { checked } = cur.kind {
        set_kind(store, id, BlockKind::Todo { checked: !checked })?;
    }
    Ok(())
}

// ---------- databases ----------

fn edit_db(store: &mut Store, db: &str, f: impl FnOnce(&mut Vec<Property>, &mut Vec<View>)) -> Result<()> {
    let cur = need(store, db)?;
    let BlockKind::Database { mut schema, mut views } = cur.kind.clone() else {
        return Err(Error::Invalid(format!("{db} is not a database")));
    };
    f(&mut schema, &mut views);
    store.apply(vec![Op::SetKind { id: db.into(), old: cur.kind, new: BlockKind::Database { schema, views } }])?;
    Ok(())
}

pub fn new_database(store: &mut Store, parent: Option<&str>, title: &str) -> Result<String> {
    let key = store.next_key(parent)?;
    let status = new_property("Status", PropKind::Select { options: vec!["Todo".into(), "Doing".into(), "Done".into()] });
    let mut board = View::table("Board");
    board.layout = Layout::Board { group_by: status.id.clone() };
    let b = Block::new(
        parent,
        BlockKind::Database { schema: vec![status], views: vec![View::table("Table"), board] },
        title,
        key,
    );
    let id = b.id.clone();
    store.apply(vec![Op::Insert { block: b }])?;
    Ok(id)
}

pub fn add_property(store: &mut Store, db: &str, name: &str, kind: PropKind) -> Result<()> {
    edit_db(store, db, |schema, _| schema.push(new_property(name, kind)))
}

pub fn add_option(store: &mut Store, db: &str, prop: &str, option: &str) -> Result<()> {
    edit_db(store, db, |schema, _| {
        if let Some(p) = schema.iter_mut().find(|p| p.id == prop) {
            if let PropKind::Select { options } | PropKind::MultiSelect { options } = &mut p.kind {
                if !options.iter().any(|o| o == option) {
                    options.push(option.into());
                }
            }
        }
    })
}

pub fn remove_property(store: &mut Store, db: &str, prop: &str) -> Result<()> {
    // Schema change only; stale values on rows are ignored and undo
    // brings the property back with its data.
    edit_db(store, db, |schema, views| {
        schema.retain(|p| p.id != prop);
        for v in views.iter_mut() {
            v.filters.retain(|f| f.prop != prop);
            v.sorts.retain(|s| s.prop != prop);
        }
    })
}

pub fn set_view(store: &mut Store, db: &str, view: View) -> Result<()> {
    edit_db(store, db, |_, views| match views.iter_mut().find(|v| v.id == view.id) {
        Some(v) => *v = view,
        None => views.push(view),
    })
}

pub fn add_row(store: &mut Store, db: &str, title: &str) -> Result<String> {
    schema_of(store, db)?;
    let key = store.next_key(Some(db))?;
    let mut b = Block::new(Some(db), BlockKind::Row { values: BTreeMap::new() }, title, key);
    b.text = parse_inline(title);
    let id = b.id.clone();
    store.apply(vec![Op::Insert { block: b }])?;
    Ok(id)
}

/// Set (or with `None`, clear) one cell.
pub fn set_cell(store: &mut Store, row: &str, prop: &str, value: Option<Value>) -> Result<()> {
    let cur = need(store, row)?;
    let BlockKind::Row { mut values } = cur.kind.clone() else {
        return Err(Error::Invalid(format!("{row} is not a row")));
    };
    let changed = match &value {
        Some(v) => values.insert(prop.into(), v.clone()).as_ref() != Some(v),
        None => values.remove(prop).is_some(),
    };
    if changed {
        store.apply(vec![Op::SetKind { id: row.into(), old: cur.kind, new: BlockKind::Row { values } }])?;
    }
    Ok(())
}

/// Convenience used by the UI: filter by title substring.
pub fn title_filter(text: &str) -> Vec<Filter> {
    if text.is_empty() { vec![] } else { vec![Filter { prop: crate::database::TITLE.into(), cond: Cond::Contains(text.into()) }] }
}

pub fn sort_by(prop: &str, desc: bool) -> Vec<Sort> {
    vec![Sort { prop: prop.into(), desc }]
}

/// Convert a block to `kind` and clear its text, as one undo step
/// (used by the slash menu, where the typed `/command` is discarded).
pub fn convert_clear(store: &mut Store, id: &str, kind: BlockKind) -> Result<()> {
    let cur = need(store, id)?;
    store.apply(vec![
        Op::SetKind { id: id.into(), old: cur.kind, new: kind },
        Op::SetText { id: id.into(), old: cur.text, new: vec![] },
    ])?;
    Ok(())
}

/// The nearest page, database or row at or above `id`: where a search
/// hit or a block link should navigate to.
pub fn owning_page(store: &Store, id: &str) -> Result<Option<String>> {
    let mut cur = store.get(id)?;
    while let Some(b) = cur {
        if matches!(b.kind, BlockKind::Page | BlockKind::Database { .. } | BlockKind::Row { .. }) {
            return Ok(Some(b.id));
        }
        cur = match b.parent_id {
            Some(p) => store.get(&p)?,
            None => None,
        };
    }
    Ok(None)
}

/// Ancestors of `id` from the top down, excluding `id` itself.
pub fn ancestors(store: &Store, id: &str) -> Result<Vec<Block>> {
    let mut out = vec![];
    let mut cur = store.get(id)?.and_then(|b| b.parent_id);
    while let Some(p) = cur {
        let Some(b) = store.get(&p)? else { break };
        cur = b.parent_id.clone();
        out.push(b);
    }
    out.reverse();
    Ok(out)
}
