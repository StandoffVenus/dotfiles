//! A small workspace for screenshots, tests and first-run exploration.

use crate::database::{schema_of, PropKind, Value};
use crate::editor as ed;
use crate::markdown;
use crate::Store;

const WELCOME: &str = "# Welcome to Tessera

A local-first block editor. Type `/` for commands, or use Markdown shortcuts.

- Press **Enter** for a new block
  - **Tab** nests it, **Shift+Tab** lifts it
- [x] Undo with Ctrl+Z
- [ ] Import your Notion export from the sidebar

> Everything is stored in one SQLite file.

```rust
fn main() { println!(\"hello\"); }
```
";

pub fn seed(s: &mut Store) {
    let home = ed::new_page(s, None, "Welcome").unwrap();
    markdown::import(s, Some(&home), WELCOME).unwrap();

    let db = ed::new_database(s, None, "Tasks").unwrap();
    ed::add_property(s, &db, "Points", PropKind::Number).unwrap();
    ed::add_property(s, &db, "Due", PropKind::Date).unwrap();
    let (schema, _) = schema_of(s, &db).unwrap();
    let rows = [
        ("Write the core", "Done", 5.0, "2026-01-10"),
        ("Build the UI", "Doing", 8.0, "2026-03-01"),
        ("Package with Nix", "Todo", 3.0, "2026-04-01"),
    ];
    for (t, st, pts, due) in rows {
        let r = ed::add_row(s, &db, t).unwrap();
        ed::set_cell(s, &r, &schema[0].id, Some(Value::Select(st.into()))).unwrap();
        ed::set_cell(s, &r, &schema[1].id, Some(Value::Number(pts))).unwrap();
        ed::set_cell(s, &r, &schema[2].id, Some(Value::Date(due.into()))).unwrap();
    }
}
