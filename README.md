# Tessera

A local-first block editor with databases, written from scratch in Rust.
Your notes live in one SQLite file on your machine. There is no account,
no server and no sync service. It is a Notion-style app, not a Notion
client, and shares no code or assets with Notion.

## v1 features

**Editor**
- Blocks: text, headings 1–3, bulleted / numbered / to-do lists, toggle,
  quote, callout, code, divider; nesting to any depth.
- Inline marks, styled while you type: `**bold**`, `*italic*`,
  `~~strike~~`, `` `code` ``, `[link](url)`.
- Markdown shortcuts (`# `, `- `, `1. `, `[] `, `> `, `---`, ```` ``` ````),
  a `/` slash menu, and a per-block `⋮` menu (turn into, move, delete).
- Enter, Tab / Shift+Tab (nest / lift), Backspace on an empty block.
- Unlimited undo / redo (Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y), one step per
  edit, kept across restarts.
- Edits are saved as you type (after 0.8 s idle, on leaving a field, and
  on exit). A crash loses at most the last unsaved keystrokes.

**Pages and search**
- Nested page tree in the sidebar, breadcrumbs, full-text search
  (SQLite FTS5) with highlighted snippets.

**Databases**
- Properties: text, number, select, multi-select, date, checkbox, URL.
- Table view (inline editing, click a header to sort, title filter) and
  board view (grouped by a select property, move cards with ◀ ▶).
- Every row is also a page with its own blocks.

**Import / export**
- Imports Notion's "Markdown & CSV" export, as a `.zip` (including zips
  of zips) or an extracted folder: pages, sub-pages, databases and rows.
  Column types are inferred from the CSV values. The whole import is one
  undo step.
- Export a page as Markdown ("Copy page as Markdown").

## Running

```bash
cargo run -p tessera --release                         # your notes
cargo run -p tessera --release -- --import export.zip  # import, then exit
cargo run -p tessera --release -- --demo --db /tmp/demo.db
```

The database defaults to `$XDG_DATA_HOME/tessera/notes.db`
(`~/.local/share/tessera/notes.db`). Back it up by copying that file
while the app is closed.

With Nix: `nix build` (or `nix run`) from this directory. `package.nix`
needs no flake. To use it from home-manager, add this repository as an
input, apply `tessera.overlays.default`, and put `tessera` in
`home.packages`.

## Not in v1

Deliberately deferred; the data model leaves room for most of them.

- Sync of any kind (with Notion, or between your own devices).
- Multi-user collaboration, sharing, permissions, publishing.
- Gallery, calendar and list database views; relations, rollups and
  formulas (relation values are stored but have no editor); filter
  builder UI beyond the title filter; saved multi-key sorts.
- Images, files and embeds; equations; columns; synced blocks; templates;
  backlinks and `@` mentions. Notion export attachments and cross-page
  links are not imported (links stay as plain links).
- Nested inline marks (`**bold *italic***`), drag-and-drop reordering
  (use the `⋮` menu), reminders, tray icon, `notion://` handler.
- The editor is egui, so IME composition and accessibility are weaker
  than a native toolkit's. If that matters, the UI is a thin layer
  (`app/src/ui.rs`) over `tessera-core`, which has no UI dependencies.

## Layout and development

- `src/` is `tessera-core`: block model, SQLite store with an op log
  (undo/redo), ordering keys, Markdown, databases, editing commands,
  Notion import. All of it is headless and tested.
- `app/` is the egui front end. Its tests drive real egui frames with
  injected keyboard events.
- `cargo test --workspace` runs everything. Screenshots under Xvfb:
  `tessera --db X --screenshot out.png --select "Page title" [--view N]`.
