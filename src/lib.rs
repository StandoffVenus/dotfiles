//! Tessera core: block model, SQLite store with an op log (undo/redo,
//! crash recovery), full-text search and Markdown import/export.
//!
//! Headless by design; the editor UI sits on top of this crate.

pub mod database;
pub mod demo;
pub mod editor;
pub mod markdown;
pub mod model;
pub mod notion_import;
pub mod order;
pub mod store;

pub use model::{Block, BlockKind, Mark, Op, Span};
pub use store::Store;
