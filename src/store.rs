//! SQLite-backed store. All edits go through [`Store::apply`]: a batch of
//! [`Op`]s applied and logged in one SQL transaction, so a crash loses at
//! most the batch in flight, and the log drives undo/redo.

use crate::model::{Block, BlockKind, Op, Span};
use crate::order::key_between;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::fmt;
use std::path::Path;

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sql(e) => write!(f, "sqlite: {e}"),
            Error::Json(e) => write!(f, "json: {e}"),
            Error::Invalid(s) => write!(f, "invalid operation: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self { Error::Sql(e) }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self { Error::Json(e) }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS blocks (
    id        TEXT PRIMARY KEY,
    parent_id TEXT,
    kind      TEXT NOT NULL,
    text      TEXT NOT NULL,
    order_key TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS blocks_parent ON blocks(parent_id, order_key);
CREATE TABLE IF NOT EXISTS ops (
    seq    INTEGER PRIMARY KEY AUTOINCREMENT,
    tx     INTEGER NOT NULL,
    op     TEXT NOT NULL,
    undone INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ops_tx ON ops(tx);
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(id UNINDEXED, text);
";

pub struct Store {
    conn: Connection,
}

fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

fn row_to_block(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Block, String, String)> {
    // Decoding JSON happens outside the row closure; return raw columns.
    let kind: String = r.get(2)?;
    let text: String = r.get(3)?;
    Ok((
        Block {
            id: r.get(0)?,
            parent_id: r.get(1)?,
            kind: BlockKind::Paragraph,
            text: vec![],
            order_key: r.get(4)?,
        },
        kind,
        text,
    ))
}

fn decode(raw: (Block, String, String)) -> Result<Block> {
    let (mut b, kind, text) = raw;
    b.kind = serde_json::from_str(&kind)?;
    b.text = serde_json::from_str(&text)?;
    Ok(b)
}

fn expect_one(n: usize, what: &str, id: &str) -> Result<()> {
    if n == 1 { Ok(()) } else { Err(Error::Invalid(format!("{what}: no block {id}"))) }
}

fn apply_op(tx: &Transaction<'_>, op: &Op) -> Result<()> {
    match op {
        Op::Insert { block } => {
            tx.execute(
                "INSERT INTO blocks(id,parent_id,kind,text,order_key) VALUES (?1,?2,?3,?4,?5)",
                params![
                    block.id,
                    block.parent_id,
                    serde_json::to_string(&block.kind)?,
                    serde_json::to_string(&block.text)?,
                    block.order_key
                ],
            )?;
            tx.execute("INSERT INTO fts(id,text) VALUES (?1,?2)", params![block.id, plain(&block.text)])?;
        }
        Op::Remove { block } => {
            let kids: i64 =
                tx.query_row("SELECT COUNT(*) FROM blocks WHERE parent_id = ?1", [&block.id], |r| r.get(0))?;
            if kids > 0 {
                return Err(Error::Invalid(format!("remove: block {} still has children", block.id)));
            }
            expect_one(tx.execute("DELETE FROM blocks WHERE id = ?1", [&block.id])?, "remove", &block.id)?;
            tx.execute("DELETE FROM fts WHERE id = ?1", [&block.id])?;
        }
        Op::SetText { id, new, .. } => {
            let n = tx.execute(
                "UPDATE blocks SET text = ?1 WHERE id = ?2",
                params![serde_json::to_string(new)?, id],
            )?;
            expect_one(n, "set_text", id)?;
            tx.execute("UPDATE fts SET text = ?1 WHERE id = ?2", params![plain(new), id])?;
        }
        Op::SetKind { id, new, .. } => {
            let n = tx.execute(
                "UPDATE blocks SET kind = ?1 WHERE id = ?2",
                params![serde_json::to_string(new)?, id],
            )?;
            expect_one(n, "set_kind", id)?;
        }
        Op::Move { id, new_parent, new_key, .. } => {
            let n = tx.execute(
                "UPDATE blocks SET parent_id = ?1, order_key = ?2 WHERE id = ?3",
                params![new_parent, new_key, id],
            )?;
            expect_one(n, "move", id)?;
        }
    }
    Ok(())
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Store> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    pub fn in_memory() -> Result<Store> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    /// Apply and log one transaction. Clears the redo stack. Returns its id.
    /// On any error nothing is applied.
    pub fn apply(&mut self, ops: Vec<Op>) -> Result<i64> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM ops WHERE undone = 1", [])?;
        let id: i64 = tx.query_row("SELECT COALESCE(MAX(tx),0)+1 FROM ops", [], |r| r.get(0))?;
        for op in &ops {
            apply_op(&tx, op)?;
            tx.execute(
                "INSERT INTO ops(tx,op) VALUES (?1,?2)",
                params![id, serde_json::to_string(op)?],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    fn load_tx(tx: &Transaction<'_>, id: i64) -> Result<Vec<Op>> {
        let mut stmt = tx.prepare("SELECT op FROM ops WHERE tx = ?1 ORDER BY seq")?;
        let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
        rows.map(|s| Ok(serde_json::from_str(&s?)?)).collect()
    }

    /// Undo the most recent applied transaction. False if there is none.
    pub fn undo(&mut self) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let id: Option<i64> = tx
            .query_row("SELECT MAX(tx) FROM ops WHERE undone = 0", [], |r| r.get(0))
            .optional()?
            .flatten();
        let Some(id) = id else { return Ok(false) };
        for op in Self::load_tx(&tx, id)?.iter().rev() {
            apply_op(&tx, &op.invert())?;
        }
        tx.execute("UPDATE ops SET undone = 1 WHERE tx = ?1", [id])?;
        tx.commit()?;
        Ok(true)
    }

    /// Redo the most recently undone transaction. False if there is none.
    pub fn redo(&mut self) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let id: Option<i64> = tx
            .query_row("SELECT MIN(tx) FROM ops WHERE undone = 1", [], |r| r.get(0))
            .optional()?
            .flatten();
        let Some(id) = id else { return Ok(false) };
        for op in &Self::load_tx(&tx, id)? {
            apply_op(&tx, op)?;
        }
        tx.execute("UPDATE ops SET undone = 0 WHERE tx = ?1", [id])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn get(&self, id: &str) -> Result<Option<Block>> {
        let raw = self
            .conn
            .query_row(
                "SELECT id,parent_id,kind,text,order_key FROM blocks WHERE id = ?1",
                [id],
                row_to_block,
            )
            .optional()?;
        raw.map(decode).transpose()
    }

    /// Children in display order. `None` lists top-level pages.
    pub fn children(&self, parent: Option<&str>) -> Result<Vec<Block>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,parent_id,kind,text,order_key FROM blocks WHERE parent_id IS ?1 ORDER BY order_key",
        )?;
        let rows = stmt.query_map([parent], row_to_block)?;
        rows.map(|r| decode(r?)).collect()
    }

    /// An order key placing a new block after the parent's last child.
    pub fn next_key(&self, parent: Option<&str>) -> Result<String> {
        let last: Option<String> = self
            .conn
            .query_row(
                "SELECT MAX(order_key) FROM blocks WHERE parent_id IS ?1",
                [parent],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(key_between(last.as_deref(), None))
    }

    /// Ops that delete `id` and everything under it, children first, so
    /// the inverse re-inserts parents before children.
    pub fn remove_subtree_ops(&self, id: &str) -> Result<Vec<Op>> {
        fn walk(s: &Store, id: &str, out: &mut Vec<Op>) -> Result<()> {
            for c in s.children(Some(id))? {
                walk(s, &c.id, out)?;
            }
            let b = s.get(id)?.ok_or_else(|| Error::Invalid(format!("no block {id}")))?;
            out.push(Op::Remove { block: b });
            Ok(())
        }
        let mut out = vec![];
        walk(self, id, &mut out)?;
        Ok(out)
    }

    /// Full-text search over block text: every word must match (prefix
    /// match on the last one). Returns (block id, highlighted snippet).
    pub fn search(&self, query: &str) -> Result<Vec<(String, String)>> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(|w| w.replace('"', ""))
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() {
            return Ok(vec![]);
        }
        let last = words.len() - 1;
        let q = words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == last { format!("\"{w}\"*") } else { format!("\"{w}\"") })
            .collect::<Vec<_>>()
            .join(" ");
        let mut stmt = self.conn.prepare(
            "SELECT id, snippet(fts, 1, '[', ']', '…', 8) FROM fts WHERE fts MATCH ?1 ORDER BY rank LIMIT 50",
        )?;
        let rows = stmt.query_map([q], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
