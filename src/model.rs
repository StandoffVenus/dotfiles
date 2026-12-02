use crate::database::{Property, Value, View};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum BlockKind {
    Page,
    Paragraph,
    Heading { level: u8 },
    Bulleted,
    Numbered,
    Todo { checked: bool },
    Quote,
    Divider,
    Code { lang: String },
    Callout,
    Toggle,
    /// A database: schema and saved views live on the block itself so
    /// schema edits are ordinary, undoable `SetKind` ops. Its children
    /// are `Row`s.
    Database { schema: Vec<Property>, views: Vec<View> },
    /// A database row; it is also a page (it can have child blocks) and
    /// its title is the block text.
    Row { values: BTreeMap<String, Value> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub enum Mark {
    Bold,
    Italic,
    Strike,
    Code,
    Link(String),
}

/// A run of text sharing one set of marks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Self {
        Span { text: text.into(), marks: vec![] }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    /// `None` only for top-level pages.
    pub parent_id: Option<String>,
    pub kind: BlockKind,
    pub text: Vec<Span>,
    pub order_key: String,
}

impl Block {
    pub fn new(parent_id: Option<&str>, kind: BlockKind, text: &str, order_key: String) -> Block {
        Block {
            id: uuid::Uuid::new_v4().simple().to_string(),
            parent_id: parent_id.map(String::from),
            kind,
            text: if text.is_empty() { vec![] } else { vec![Span::plain(text)] },
            order_key,
        }
    }

    pub fn plain_text(&self) -> String {
        self.text.iter().map(|s| s.text.as_str()).collect()
    }
}

/// One reversible edit. Every op carries the state it replaces, so
/// inverting never needs the database.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Insert { block: Block },
    Remove { block: Block },
    SetText { id: String, old: Vec<Span>, new: Vec<Span> },
    SetKind { id: String, old: BlockKind, new: BlockKind },
    Move {
        id: String,
        old_parent: Option<String>,
        old_key: String,
        new_parent: Option<String>,
        new_key: String,
    },
}

impl Op {
    pub fn invert(&self) -> Op {
        match self.clone() {
            Op::Insert { block } => Op::Remove { block },
            Op::Remove { block } => Op::Insert { block },
            Op::SetText { id, old, new } => Op::SetText { id, old: new, new: old },
            Op::SetKind { id, old, new } => Op::SetKind { id, old: new, new: old },
            Op::Move { id, old_parent, old_key, new_parent, new_key } => Op::Move {
                id,
                old_parent: new_parent,
                old_key: new_key,
                new_parent: old_parent,
                new_key: old_key,
            },
        }
    }
}
