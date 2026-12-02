//! Markdown import/export. Import is line-based (headings, lists with
//! nesting, to-dos, quotes, fenced code, dividers, paragraphs) with
//! non-nested inline marks: **bold**, *italic*, ~~strike~~, `code`,
//! [text](url). Export writes the same subset back, so canonical input
//! round-trips byte for byte.

use crate::model::{Block, BlockKind, Mark, Op, Span};
use crate::order::key_between;
use crate::store::{Result, Store};
use std::collections::HashMap;

fn is_list(k: &BlockKind) -> bool {
    matches!(k, BlockKind::Bulleted | BlockKind::Numbered | BlockKind::Todo { .. } | BlockKind::Row { .. })
}

// ---------- inline ----------

fn find_close(chars: &[char], from: usize, delim: &[char]) -> Option<usize> {
    let mut i = from;
    while i + delim.len() <= chars.len() {
        if chars[i..i + delim.len()] == *delim {
            return (i > from).then_some(i);
        }
        i += 1;
    }
    None
}

pub fn parse_inline(s: &str) -> Vec<Span> {
    let c: Vec<char> = s.chars().collect();
    let mut spans: Vec<Span> = vec![];
    let mut plain = String::new();
    let flush = |plain: &mut String, spans: &mut Vec<Span>| {
        if !plain.is_empty() {
            spans.push(Span::plain(std::mem::take(plain)));
        }
    };
    let mut i = 0;
    while i < c.len() {
        let delims: [(&[char], Mark); 4] = [
            (&['*', '*'], Mark::Bold),
            (&['~', '~'], Mark::Strike),
            (&['`'], Mark::Code),
            (&['*'], Mark::Italic),
        ];
        let mut matched = false;
        for (d, mark) in delims {
            if c[i..].starts_with(d) {
                if let Some(end) = find_close(&c, i + d.len(), d) {
                    flush(&mut plain, &mut spans);
                    spans.push(Span { text: c[i + d.len()..end].iter().collect(), marks: vec![mark] });
                    i = end + d.len();
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        if c[i] == '[' {
            if let Some(close) = find_close(&c, i + 1, &[']']) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(end) = find_close(&c, close + 2, &[')']) {
                        flush(&mut plain, &mut spans);
                        spans.push(Span {
                            text: c[i + 1..close].iter().collect(),
                            marks: vec![Mark::Link(c[close + 2..end].iter().collect())],
                        });
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        plain.push(c[i]);
        i += 1;
    }
    flush(&mut plain, &mut spans);
    spans
}

/// How a run of inline source text should be styled while editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seg {
    Plain,
    /// Syntax characters (`**`, `[`, `](`, a URL …), shown dimmed.
    Marker,
    Bold,
    Italic,
    Strike,
    Code,
    Link,
}

/// Split inline source into styled runs. Concatenating the runs always
/// reproduces `s` exactly (an editor layout must match its buffer), and
/// the recognised spans are the same ones [`parse_inline`] turns into
/// marks.
pub fn inline_segments(s: &str) -> Vec<(String, Seg)> {
    let c: Vec<char> = s.chars().collect();
    let mut out: Vec<(String, Seg)> = vec![];
    let mut plain = String::new();
    fn flush(plain: &mut String, out: &mut Vec<(String, Seg)>) {
        if !plain.is_empty() {
            out.push((std::mem::take(plain), Seg::Plain));
        }
    }
    let mut i = 0;
    while i < c.len() {
        let delims: [(&[char], Seg); 4] =
            [(&['*', '*'], Seg::Bold), (&['~', '~'], Seg::Strike), (&['`'], Seg::Code), (&['*'], Seg::Italic)];
        let mut matched = false;
        for (d, seg) in delims {
            if c[i..].starts_with(d) {
                if let Some(end) = find_close(&c, i + d.len(), d) {
                    flush(&mut plain, &mut out);
                    let mark: String = d.iter().collect();
                    out.push((mark.clone(), Seg::Marker));
                    out.push((c[i + d.len()..end].iter().collect(), seg));
                    out.push((mark, Seg::Marker));
                    i = end + d.len();
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
        }
        if c[i] == '[' {
            if let Some(close) = find_close(&c, i + 1, &[']']) {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(end) = find_close(&c, close + 2, &[')']) {
                        flush(&mut plain, &mut out);
                        out.push(("[".into(), Seg::Marker));
                        out.push((c[i + 1..close].iter().collect(), Seg::Link));
                        out.push(("](".into(), Seg::Marker));
                        out.push((c[close + 2..end].iter().collect(), Seg::Marker));
                        out.push((")".into(), Seg::Marker));
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        plain.push(c[i]);
        i += 1;
    }
    flush(&mut plain, &mut out);
    out
}

pub fn render_inline(spans: &[Span]) -> String {
    spans
        .iter()
        .map(|s| {
            let mut t = s.text.clone();
            for m in &s.marks {
                t = match m {
                    Mark::Bold => format!("**{t}**"),
                    Mark::Italic => format!("*{t}*"),
                    Mark::Strike => format!("~~{t}~~"),
                    Mark::Code => format!("`{t}`"),
                    Mark::Link(u) => format!("[{t}]({u})"),
                };
            }
            t
        })
        .collect()
}

// ---------- import ----------

pub fn classify(line: &str) -> (BlockKind, &str) {
    if matches!(line, "---" | "***" | "___") {
        return (BlockKind::Divider, "");
    }
    let hashes = line.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) {
        if let Some(rest) = line[hashes..].strip_prefix(' ') {
            return (BlockKind::Heading { level: hashes as u8 }, rest);
        }
    }
    for p in ["- [ ] ", "* [ ] ", "+ [ ] "] {
        if let Some(r) = line.strip_prefix(p) {
            return (BlockKind::Todo { checked: false }, r);
        }
    }
    for p in ["- [x] ", "* [x] ", "+ [x] ", "- [X] ", "* [X] ", "+ [X] "] {
        if let Some(r) = line.strip_prefix(p) {
            return (BlockKind::Todo { checked: true }, r);
        }
    }
    for p in ["- ", "* ", "+ "] {
        if let Some(r) = line.strip_prefix(p) {
            return (BlockKind::Bulleted, r);
        }
    }
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        if let Some(r) = line[digits..].strip_prefix(". ") {
            return (BlockKind::Numbered, r);
        }
    }
    if let Some(r) = line.strip_prefix("> ") {
        return (BlockKind::Quote, r);
    }
    (BlockKind::Paragraph, line)
}

/// Parse `md` into blocks under `parent` and apply them as ONE
/// transaction (a single undo step). Returns the new top-level block ids.
pub fn import(store: &mut Store, parent: Option<&str>, md: &str) -> Result<Vec<String>> {
    let (ops, top) = import_ops(store, parent, md)?;
    if !ops.is_empty() {
        store.apply(ops)?;
    }
    Ok(top)
}

/// Like [`import`] but returns the ops instead of applying them, so
/// callers can batch several imports into one transaction. `parent` may
/// be a block that is itself still pending in the same batch.
pub fn import_ops(store: &Store, parent: Option<&str>, md: &str) -> Result<(Vec<Op>, Vec<String>)> {
    let mut last_key: HashMap<Option<String>, Option<String>> = HashMap::new();
    let seed = store.children(parent)?.last().map(|b| b.order_key.clone());
    last_key.insert(parent.map(String::from), seed);

    let mut ops = vec![];
    let mut top = vec![];
    let mut list_stack: Vec<(usize, String)> = vec![]; // (indent, block id)

    let mut emit = |p: Option<&str>, kind: BlockKind, text: Vec<Span>, ops: &mut Vec<Op>| -> String {
        let slot = last_key.entry(p.map(String::from)).or_insert(None);
        let key = key_between(slot.as_deref(), None);
        *slot = Some(key.clone());
        let mut b = Block::new(p, kind, "", key);
        b.text = text;
        let id = b.id.clone();
        ops.push(Op::Insert { block: b });
        id
    };

    let mut lines = md.lines();
    while let Some(raw) = lines.next() {
        if raw.trim().is_empty() {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        let line = raw.trim_start();

        if let Some(lang) = line.strip_prefix("```") {
            let mut body = vec![];
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                body.push(l);
            }
            list_stack.clear();
            let id = emit(
                parent,
                BlockKind::Code { lang: lang.trim().to_string() },
                if body.is_empty() { vec![] } else { vec![Span::plain(body.join("\n"))] },
                &mut ops,
            );
            top.push(id);
            continue;
        }

        let (kind, rest) = classify(line);
        let text = if kind == BlockKind::Divider { vec![] } else { parse_inline(rest) };
        if is_list(&kind) {
            while list_stack.last().is_some_and(|(i, _)| *i >= indent) {
                list_stack.pop();
            }
            let p = list_stack.last().map(|(_, id)| id.clone());
            let eff = p.as_deref().or(parent);
            let id = emit(eff, kind, text, &mut ops);
            if p.is_none() {
                top.push(id.clone());
            }
            list_stack.push((indent, id));
        } else {
            list_stack.clear();
            let id = emit(parent, kind, text, &mut ops);
            top.push(id);
        }
    }
    Ok((ops, top))
}

// ---------- export ----------

fn write_children(store: &Store, parent: &str, depth: usize, out: &mut String) -> Result<()> {
    let mut prev: Option<std::mem::Discriminant<BlockKind>> = None;
    let mut number = 0;
    for b in store.children(Some(parent))? {
        let list = is_list(&b.kind);
        // Consecutive items of the same list kind stay tight; anything
        // else gets a blank line.
        let this = std::mem::discriminant(&b.kind);
        if prev.is_some_and(|p| !(list && p == this)) {
            out.push('\n');
        }
        prev = Some(this);
        let pad = "  ".repeat(depth);
        let text = render_inline(&b.text);
        match &b.kind {
            BlockKind::Numbered => {
                number += 1;
                out.push_str(&format!("{pad}{number}. {text}\n"));
            }
            _ => {
                number = 0;
                match &b.kind {
                    BlockKind::Heading { level } => {
                        out.push_str(&format!("{} {text}\n", "#".repeat(*level as usize)))
                    }
                    BlockKind::Database { .. } => out.push_str(&format!("## {text}\n")),
                    BlockKind::Row { .. } => out.push_str(&format!("- {text}\n")),
                    BlockKind::Bulleted => out.push_str(&format!("{pad}- {text}\n")),
                    BlockKind::Todo { checked } => {
                        out.push_str(&format!("{pad}- [{}] {text}\n", if *checked { 'x' } else { ' ' }))
                    }
                    BlockKind::Quote | BlockKind::Callout => out.push_str(&format!("> {text}\n")),
                    BlockKind::Divider => out.push_str("---\n"),
                    BlockKind::Code { lang } => {
                        out.push_str(&format!("```{lang}\n"));
                        if !b.text.is_empty() {
                            out.push_str(&b.plain_text());
                            out.push('\n');
                        }
                        out.push_str("```\n");
                    }
                    _ => out.push_str(&format!("{text}\n")),
                }
            }
        }
        write_children(store, &b.id, if list { depth + 1 } else { depth }, out)?;
    }
    Ok(())
}

/// Render the children of `parent` (a page) as Markdown.
pub fn export(store: &Store, parent: &str) -> Result<String> {
    let mut out = String::new();
    write_children(store, parent, 0, &mut out)?;
    Ok(out)
}
