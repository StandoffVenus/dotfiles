# Prompt: build out Tessera

Paste everything below the line into a coding agent running in a checkout of this branch.

---

You are continuing work on **Tessera**, a local-first, from-scratch Rust replacement for the Notion desktop app, for one person's daily use on Linux (NixOS, Wayland, x86_64). Read `README.md` first, then `src/lib.rs`, `src/store.rs`, `src/editor.rs`, `app/src/ui.rs`.

## What exists (v1, all tested)

- `tessera-core` (repo root, headless, no UI deps): block model (`model.rs`), SQLite store with an append-only op log giving undo/redo that survives restarts (`store.rs`), fractional ordering keys (`order.rs`), Markdown import/export with inline marks (`markdown.rs`), databases with typed properties, filters, sorts and board grouping (`database.rs`), high-level undoable editing commands (`editor.rs`), and an importer for Notion's "Markdown & CSV" export, zip or folder (`notion_import.rs`).
- `app/` is the egui/eframe front end (`ui.rs`, `main.rs`): block editor, page tree, search, table and board views, row pages, slash menu, import box. Its tests drive real egui frames with injected key events.
- `package.nix` / `flake.nix` build it with Nix (verified with `package.nix`; `flake.nix` was never evaluated and has no `flake.lock`).

Design rules to keep:

1. **Every state change is an `Op` batch applied through `Store::apply`.** That is what makes undo, redo, crash safety and (later) sync work. Do not write to SQLite any other way. Every new feature must be undoable and must have a test proving undo restores the exact prior state.
2. **`tessera-core` stays headless.** UI code calls `editor::*` commands and never builds ops itself.
3. **The store is the source of truth.** The UI keeps edit buffers only while a field is focused and clears them after commands.
4. Tests are the definition of done: core tests in `tests/`, UI tests in `app/src/ui.rs` that run frames through `Context::run_ui` (clear `textures_delta`), plus Xvfb screenshots for visual checks (`tessera --db X --screenshot out.png --select "Title" [--view N]`, run under `xvfb-run` with `WGPU_BACKEND=vulkan` and a software Vulkan driver such as Mesa lavapipe).

## Hard constraints

- **Written from scratch.** Never copy, decompile or reuse Notion's code, assets, icons, fonts or name. Imitating general layout and interaction patterns is fine. The formula language is a clean-room implementation from Notion's public documentation only.
- **No private Notion API** (`/api/v3`, loadPageChunk, submitTransaction, session tokens). Only the public API (developers.notion.com, version 2025-09-03 introduced "data sources"), with an internal integration token kept in the system keyring.
- Personal use. Do not add telemetry, accounts or network access except the optional Notion sync below.
- Do not commit secrets or real personal notes/exports. Use synthetic fixtures.

## Known gaps to fix first

1. **No schema versioning.** Add `PRAGMA user_version` migrations to `Store::open` before any schema change, with a test that opens a v1 database after migration.
2. **Op log grows forever.** Add compaction (keep the last N transactions undoable; drop older ones) without breaking undo.
3. **Real hardware is untested.** On a real Wayland desktop, check: window and scaling, key repeat, clipboard, and especially **IME composition (CJK via ibus/fcitx5)** in the block editor. egui's IME support is the main risk. If it is unusable, evaluate moving the UI layer to iced + cosmic-text or GPUI. Everything under `app/` is replaceable by design; `tessera-core` is not.
4. **The Notion importer was only tested on synthetic exports.** Import a real export (ask the user to run it; never commit it), fix every problem found, and add a synthetic regression fixture for each. Handle: attachments (copy into the blob store once it exists), page-to-page links (resolve to internal links after import), nested databases, duplicate titles, very large CSVs.
5. Cell and block editing details: Select option colors, multi-select tag chips, number formats, date pickers (calendar popup, ranges, times).

## Roadmap, in priority order

Work in small vertical slices, each with core logic, UI, tests, README update, and a commit.

**A. Editing quality**
- Multi-block selection, copy/paste (rich: blocks as Markdown + an internal format), cut, delete selection; drag-and-drop reordering and nesting with a drag handle.
- Nested inline marks (`**bold *italic***`), underline, text colors, inline code that does not interpret marks.
- `@` mentions and `[[` page links with backlinks panel; links resolve and navigate; keep links valid when a page is renamed.
- Images and files: content-addressed blob directory next to the database, paste/drop to insert, inline image rendering, file blocks. Bookmarks (URL title fetch is opt-in).
- Columns, callout icons, toggle headings, table (simple) blocks, equations (render LaTeX; pick or write a layout engine, document the choice), dividers, page icons/covers.
- Find in page (Ctrl+F), quick switcher (Ctrl+P / Ctrl+K), keyboard map, themes (light/dark/follow system), configurable font size.

**B. Databases**
- Views: add/rename/delete/duplicate; **gallery, calendar, list**, timeline if time permits. Per-view visible properties, column widths and order, group-by for table, sub-groups, "load more"/virtualization for 10k+ rows.
- Filter builder UI with AND/OR groups and per-type operators; multi-key sort UI.
- Property management: rename, reorder, change type (with lossless-as-possible conversion and undo), select option colors, delete.
- **Relations** (two-way), **rollups**, **formulas** (clean-room parser + evaluator + dependency graph; functions from the public docs; type checking; tests from a corpus you write), unique IDs, created/edited time and last-edited-by, status property with groups.
- Row templates, CSV export per database, import CSV as database.

**C. Notion sync (optional, off by default)**
- Public API only. Token via libsecret. Token-bucket limiter at ~3 req/s. Pull (search + recursive block children + data sources) and push (create/update pages, blocks, rows). Conflicts: compare `last_edited_time` per block; keep the loser as a conflict copy. Unsupported blocks stay as opaque read-only blocks. Mirror files (Notion file URLs expire hourly). Never claim two-way fidelity for what the API cannot represent (views, formulas are read-only); document the gaps.
- Add a mapping table (local id ↔ Notion id, last synced etag/time) via a migration.

**D. Shell and packaging**
- Single instance over D-Bus; `notion://` URL handler that opens the local mirrored page (or the browser if not mirrored); only take over the scheme when the user switches off the Electron stopgap.
- Tray icon (StatusNotifierItem) and reminders from date properties via the notification portal; native file dialogs via XDG portals (replace the path text box).
- Export: Markdown, HTML, CSV; full-workspace export to a folder of Markdown/CSV.
- Nix: lock the flake, add a `checks` output, a NixOS/home-manager module if useful, and keep `nix build` running the tests.

**E. Later, only if asked**
- Device sync using Loro (movable tree + rich text), reusing the op log. Not Notion sync.

## How to work

- Keep `cargo test --workspace` green at every commit; add clippy cleanliness (`cargo clippy --workspace --all-targets`).
- Prefer extending `editor.rs` commands over adding UI-side logic; add a headless test first, then the UI.
- When a decision is ambiguous, pick the option that keeps the core headless and data portable, record the decision and its reason in `docs/DECISIONS.md`, and move on rather than asking.
- Update `README.md` (features / "Not in v1") whenever behavior changes.
- Commit in small steps on a feature branch; never commit the user's notes, exports or database files.
- When finished with a slice, report what you verified (tests, screenshots) and what you could not (real hardware, IME, a real Notion export).
