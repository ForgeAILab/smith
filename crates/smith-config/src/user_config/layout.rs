//! `DocumentMut` groups dotted keys by parent, reuses the first spelling of
//! each path component, and emits LF after every statement. Keep its rendering
//! for new declarations, but put existing ones back in their original slots.

use std::collections::BTreeMap;
use std::ops::Range;

use toml_edit::{Decor, Document, DocumentMut, Item, Table, Value};

use super::UserConfigEditError;

pub(super) fn render(original: &str, edited: &DocumentMut) -> Result<String, UserConfigEditError> {
    let mut text = edited.to_string();
    if original.is_empty() || original == text {
        return Ok(text);
    }
    let newline = if original
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'))
    {
        text = text.replace('\n', "\r\n");
        "\r\n"
    } else {
        "\n"
    };
    // Treat the last declaration like any other, even if a new one follows it.
    let terminated = (!original.ends_with('\n')).then(|| format!("{original}{newline}"));
    let source = terminated.as_deref().unwrap_or(original);
    let parse = |s| Document::parse(s).map_err(|_| UserConfigEditError::InvalidCandidate);
    let before = parse(source)?;
    let after = parse(text.as_str())?;
    let mut edits = Vec::new();
    retain_layout(
        source,
        before.as_table(),
        &text,
        after.as_table(),
        &mut edits,
    );
    edits.sort_unstable_by_key(|(range, _)| range.start);
    for (range, replacement) in edits.into_iter().rev() {
        text.replace_range(range, &replacement);
    }
    if terminated.is_some() && text.ends_with(newline) {
        text.truncate(text.len() - newline.len());
    }
    Ok(text)
}

fn retain_layout(
    source: &str,
    old: &Table,
    rendered: &str,
    new: &Table,
    edits: &mut Vec<(Range<usize>, String)>,
) {
    if !old.is_implicit() && !new.is_implicit() {
        if let (Some(a), Some(b)) = (old.span(), new.span())
            && !a.is_empty()
            && !b.is_empty()
        {
            let a = statement(source, old.decor(), &a);
            let b = statement(rendered, new.decor(), &b);
            if source[a.clone()] != rendered[b.clone()] {
                edits.push((b, source[a].to_owned()));
            }
        }
        let values: BTreeMap<_, _> = new.get_values().into_iter().collect();
        let mut slots = Vec::new();
        let mut statements = Vec::new();
        for (path, value) in old.get_values() {
            let Some((new_path, new_value)) = values.get_key_value(&path) else {
                continue;
            };
            let old_value = value.span().expect("parsed value");
            let replacement = new_value.span().expect("parsed value");
            let a = statement(source, path.last().unwrap().leaf_decor(), &old_value);
            let b = statement(
                rendered,
                new_path.last().unwrap().leaf_decor(),
                &replacement,
            );
            let mut line = source[a.clone()].to_owned();
            let mut changes = Vec::new();
            value_changes(value, new_value, &mut changes);
            changes.sort_unstable_by_key(|(old, _)| old.start);
            for (old, new) in changes.into_iter().rev() {
                if source[old.clone()] != rendered[new.clone()] {
                    line.replace_range(old.start - a.start..old.end - a.start, &rendered[new]);
                }
            }
            slots.push(b);
            statements.push((a.start, line));
        }
        slots.sort_unstable_by_key(|s| s.start);
        statements.sort_unstable_by_key(|(start, _)| *start);
        for (slot, (_, line)) in slots.into_iter().zip(statements) {
            if rendered[slot.clone()] != line {
                edits.push((slot, line));
            }
        }
    }
    for (key, item) in old.iter() {
        match (item, new.get(key)) {
            (Item::Table(a), Some(Item::Table(b))) => retain_layout(source, a, rendered, b, edits),
            (Item::ArrayOfTables(a), Some(Item::ArrayOfTables(b))) => {
                for (a, b) in a.iter().zip(b.iter()) {
                    retain_layout(source, a, rendered, b, edits);
                }
            }
            _ => {}
        }
    }
}

// Include leading comments and the entire dotted key, not just its last segment.
fn statement(text: &str, decor: &Decor, span: &Range<usize>) -> Range<usize> {
    let start = decor.prefix().and_then(|s| s.span()).map_or_else(
        || text[..span.start].rfind('\n').map_or(0, |i| i + 1),
        |s| s.start,
    );
    let end = text[span.end..]
        .find('\n')
        .map_or(text.len(), |i| span.end + i + 1);
    start..end
}

// Inline tables can themselves contain interleaved dotted keys. If their
// membership is unchanged, replace only the value spans inside the braces.
fn value_changes(old: &Value, new: &Value, changes: &mut Vec<(Range<usize>, Range<usize>)>) {
    if let (Some(a), Some(b)) = (old.as_inline_table(), new.as_inline_table()) {
        let a = a.get_values();
        let b: BTreeMap<_, _> = b.get_values().into_iter().collect();
        if a.len() == b.len() && a.iter().all(|(path, _)| b.contains_key(path)) {
            for (path, value) in a {
                value_changes(value, b[&path], changes);
            }
            return;
        }
    }
    changes.push((
        old.span().expect("parsed value"),
        new.span().expect("parsed value"),
    ));
}
