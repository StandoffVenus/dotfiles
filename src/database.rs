//! Databases: property schema, typed row values, and views (filter,
//! sort, group). Queries run in memory, which is fine at personal scale.

use crate::model::{Block, BlockKind};
use crate::store::{Result, Store};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// The pseudo-property that addresses a row's title.
pub const TITLE: &str = "title";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum PropKind {
    Text,
    Number,
    Select { options: Vec<String> },
    MultiSelect { options: Vec<String> },
    Date,
    Checkbox,
    Url,
    /// Rows of another database, by block id.
    Relation { target: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Property {
    pub id: String,
    pub name: String,
    pub kind: PropKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub enum Value {
    Text(String),
    Number(f64),
    Select(String),
    Multi(Vec<String>),
    /// ISO 8601 `YYYY-MM-DD`; sorts lexically.
    Date(String),
    Checkbox(bool),
    Url(String),
    Relation(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub enum Cond {
    /// Case-insensitive substring of the displayed value.
    Contains(String),
    Equals(Value),
    NotEquals(Value),
    IsEmpty,
    IsNotEmpty,
    Gt(f64),
    Lt(f64),
    /// Dates strictly before/after an ISO date.
    Before(String),
    After(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub prop: String,
    pub cond: Cond,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sort {
    pub prop: String,
    pub desc: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Layout {
    Table,
    /// Columns are the options of a select property, plus "No value".
    Board { group_by: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub id: String,
    pub name: String,
    pub layout: Layout,
    /// All filters must match.
    pub filters: Vec<Filter>,
    pub sorts: Vec<Sort>,
}

impl View {
    pub fn table(name: &str) -> View {
        View {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: name.into(),
            layout: Layout::Table,
            filters: vec![],
            sorts: vec![],
        }
    }
}

pub fn new_property(name: &str, kind: PropKind) -> Property {
    Property { id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(), name: name.into(), kind }
}

impl Value {
    /// How the value reads in a table cell or a text filter.
    pub fn display(&self) -> String {
        match self {
            Value::Text(s) | Value::Select(s) | Value::Date(s) | Value::Url(s) => s.clone(),
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Value::Number(n) => n.to_string(),
            Value::Multi(v) | Value::Relation(v) => v.join(", "),
            Value::Checkbox(b) => if *b { "Yes" } else { "No" }.into(),
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Value::Text(s) | Value::Select(s) | Value::Date(s) | Value::Url(s) => s.is_empty(),
            Value::Multi(v) | Value::Relation(v) => v.is_empty(),
            Value::Number(_) | Value::Checkbox(_) => false,
        }
    }
}

/// A row's value for `prop` (the title is synthesized as `Text`).
pub fn cell(row: &Block, prop: &str) -> Option<Value> {
    if prop == TITLE {
        return Some(Value::Text(row.plain_text()));
    }
    match &row.kind {
        BlockKind::Row { values } => values.get(prop).cloned(),
        _ => None,
    }
}

fn matches(row: &Block, f: &Filter) -> bool {
    let v = cell(row, &f.prop);
    let empty = v.as_ref().is_none_or(Value::is_empty);
    match &f.cond {
        Cond::IsEmpty => empty,
        Cond::IsNotEmpty => !empty,
        Cond::Contains(s) => v.is_some_and(|v| v.display().to_lowercase().contains(&s.to_lowercase())),
        Cond::Equals(x) => v.as_ref() == Some(x),
        Cond::NotEquals(x) => v.as_ref() != Some(x),
        Cond::Gt(n) => matches!(v, Some(Value::Number(x)) if x > *n),
        Cond::Lt(n) => matches!(v, Some(Value::Number(x)) if x < *n),
        Cond::Before(d) => matches!(&v, Some(Value::Date(x)) if !x.is_empty() && x < d),
        Cond::After(d) => matches!(&v, Some(Value::Date(x)) if x > d),
    }
}

fn compare(a: &Option<Value>, b: &Option<Value>) -> Ordering {
    // Empty values sort last in ascending order.
    let key = |v: &Option<Value>| v.as_ref().filter(|v| !v.is_empty()).cloned();
    match (key(a), key(b)) {
        (None, None) => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        (Some(Value::Checkbox(x)), Some(Value::Checkbox(y))) => x.cmp(&y),
        (Some(x), Some(y)) => x.display().to_lowercase().cmp(&y.display().to_lowercase()),
    }
}

/// Rows of `db` after the view's filters and sorts.
pub fn rows(store: &Store, db: &str, view: &View) -> Result<Vec<Block>> {
    let mut rows: Vec<Block> = store
        .children(Some(db))?
        .into_iter()
        .filter(|b| matches!(b.kind, BlockKind::Row { .. }))
        .filter(|b| view.filters.iter().all(|f| matches(b, f)))
        .collect();
    // Stable sorts applied last-to-first so the first sort key wins.
    for s in view.sorts.iter().rev() {
        rows.sort_by(|a, b| {
            let o = compare(&cell(a, &s.prop), &cell(b, &s.prop));
            // Keep empties last even when descending.
            let (ea, eb) = (
                cell(a, &s.prop).is_none_or(|v| v.is_empty()),
                cell(b, &s.prop).is_none_or(|v| v.is_empty()),
            );
            if ea || eb { o } else if s.desc { o.reverse() } else { o }
        });
    }
    Ok(rows)
}

/// Board columns: (option label or `None` for "No value", rows).
/// Empty columns for declared options are kept so cards can be dropped
/// into them.
pub fn board(
    store: &Store,
    db: &str,
    schema: &[Property],
    view: &View,
    group_by: &str,
) -> Result<Vec<(Option<String>, Vec<Block>)>> {
    let options = match schema.iter().find(|p| p.id == group_by).map(|p| &p.kind) {
        Some(PropKind::Select { options }) | Some(PropKind::MultiSelect { options }) => options.clone(),
        _ => vec![],
    };
    let mut cols: Vec<(Option<String>, Vec<Block>)> =
        options.iter().map(|o| (Some(o.clone()), vec![])).collect();
    cols.push((None, vec![]));
    for r in rows(store, db, view)? {
        let mut placed = false;
        if let Some(Value::Select(v)) = cell(&r, group_by) {
            if let Some(c) = cols.iter_mut().find(|(l, _)| l.as_deref() == Some(v.as_str())) {
                c.1.push(r.clone());
                placed = true;
            }
        }
        if !placed {
            cols.last_mut().unwrap().1.push(r);
        }
    }
    Ok(cols)
}

pub fn schema_of(store: &Store, db: &str) -> Result<(Vec<Property>, Vec<View>)> {
    match store.get(db)?.map(|b| b.kind) {
        Some(BlockKind::Database { schema, views }) => Ok((schema, views)),
        _ => Err(crate::store::Error::Invalid(format!("{db} is not a database"))),
    }
}

/// Convenience for building row values.
pub fn values(pairs: &[(&Property, Value)]) -> BTreeMap<String, Value> {
    pairs.iter().map(|(p, v)| (p.id.clone(), v.clone())).collect()
}
