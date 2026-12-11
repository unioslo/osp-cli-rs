//! Bare words search actual keys and scalar values. Object fields can
//! contribute separate words, but separate members of a list cannot.

use std::collections::HashSet;

use crate::core::{output_model::group_header_row, row::Row};
use crate::dsl::eval::matchers::{contains_case_insensitive, render_value};
use crate::dsl::model::RowSet;
use serde_json::Value;

pub(super) fn apply(set: &mut RowSet, terms: &[String]) -> bool {
    let single = !set.grouped && set.partitions[0].rows.len() == 1;
    for partition in &mut set.partitions {
        let mut needed = terms.iter().map(String::as_str).collect::<Vec<_>>();
        if set.grouped {
            let covered = search(&mut group_header_row(partition), &needed, true);
            needed.retain(|term| !covered.contains(term));
            if needed.is_empty() {
                continue;
            }
        }
        partition
            .rows
            .retain_mut(|row| search(row, &needed, !single).len() == needed.len());
    }
    single
}

pub(super) fn matches_document_row(row: &Row, terms: &[String]) -> bool {
    let terms = terms.iter().map(String::as_str).collect::<Vec<_>>();
    search(&mut row.clone(), &terms, true).len() == terms.len()
}

type Hits<'a> = HashSet<&'a str>;

fn hits<'a>(text: &str, terms: &[&'a str]) -> Hits<'a> {
    terms
        .iter()
        .copied()
        .filter(|term| contains_case_insensitive(text, term))
        .collect()
}

fn search<'a>(row: &mut Row, terms: &[&'a str], keep_context: bool) -> Hits<'a> {
    let mut found = Hits::new();
    // Parent keys and scalar values supply context. In an ops team,
    // `ops members ada` asks each member to match only `ada`.
    row.retain(|key, value| {
        let mut matched = hits(key, terms);
        let container = value.is_object() || value.is_array();
        if !container {
            matched.extend(search_value(value, terms, keep_context));
        }
        let keep = container || keep_context || !matched.is_empty();
        found.extend(matched);
        keep
    });
    let remaining = terms
        .iter()
        .copied()
        .filter(|term| !found.contains(term))
        .collect::<Vec<_>>();
    let needed = if remaining.is_empty() {
        terms
    } else {
        &remaining
    };
    row.retain(|key, value| {
        if !value.is_object() && !value.is_array() {
            return true;
        }
        let mut matched = hits(key, terms);
        if matched.is_empty() || !remaining.is_empty() {
            matched.extend(search_value(value, needed, keep_context));
        }
        let keep = keep_context || !matched.is_empty();
        found.extend(matched);
        keep
    });
    found
}

fn search_value<'a>(value: &mut Value, terms: &[&'a str], keep_context: bool) -> Hits<'a> {
    match value {
        Value::Object(row) => search(row, terms, keep_context),
        Value::Array(items) => {
            // Keep a matching member's context (uid, name, etc.) while still
            // narrowing the lists inside it. Only compact after matching.
            let members = items
                .iter_mut()
                .map(|item| search_value(item, terms, true))
                .collect::<Vec<_>>();
            let found = members.iter().flatten().copied().collect::<Hits>();
            if found.is_empty() || !members.contains(&found) {
                return Hits::new();
            }
            let mut members = members.into_iter();
            items.retain(|_| members.next().as_ref() == Some(&found));
            found
        }
        Value::String(text) => hits(text, terms),
        scalar => hits(&render_value(scalar), terms),
    }
}
