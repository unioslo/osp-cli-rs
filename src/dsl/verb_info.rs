/// Static metadata for one registered DSL verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerbInfo {
    /// Canonical verb spelling accepted by the parser.
    pub verb: &'static str,
    /// Short human-readable summary of the verb.
    pub summary: &'static str,
    /// Accepted syntax and a copyable pipeline example.
    pub help: &'static str,
}

const VERBS: &[VerbInfo] = &[
    VerbInfo {
        verb: "F",
        summary: "Keep complete matching rows or groups",
        help: "F field OP value; OP: = == != > >= < <= ~. F field text tests containment. F status=running keeps complete records. A bare search like | running narrows matching lists. Quote regex alternation: F name ~ 'foo|bar'. Ordered comparisons accept now and now-N{s,m,h,d} for fetched rows only. Naive dates/times use local timezone; use RFC3339 offsets for ambiguous DST times.",
    },
    VerbInfo {
        verb: "P",
        summary: "Project columns",
        help: "P field[,field...] [!field...]. Example: P id,status,created_at. Headings are canonical filter paths; use --json to inspect all fields. Nested paths and [] fanout are supported.",
    },
    VerbInfo {
        verb: "S",
        summary: "Sort rows",
        help: "S field [asc|desc] [AS num|str|ip] ...; -field and !field mean descending. Example: S -created_at id. Unknown fields in nonempty results are errors; missing values sort last.",
    },
    VerbInfo {
        verb: "G",
        summary: "Group rows",
        help: "G field [AS alias] [field ...]. Example: G provider. Group keys and aggregates are metadata; member rows remain canonical. F keeps a whole group by header or matching member. Filter before G to select members. S and L act on groups.",
    },
    VerbInfo {
        verb: "A",
        summary: "Aggregate rows/groups",
        help: "A count|sum|avg|min|max [field] [AS alias]. Example: A sum memory AS total. Computes one result on rows, or an aggregate per group. Empty input count is zero.",
    },
    VerbInfo {
        verb: "L",
        summary: "Limit rows",
        help: "L count [offset]. Example: L 10 20; L -5 takes the last five. On grouped output, limits groups.",
    },
    VerbInfo {
        verb: "Z",
        summary: "Collapse grouped output",
        help: "Z. Collapse group headers and aggregates into ordinary summary rows. Example: G provider | A count | Z.",
    },
    VerbInfo {
        verb: "C",
        summary: "Count rows",
        help: "C. Count current rows (including zero); groups become one count summary per group; no surviving groups yields count: 0. Example: F status=running | C. Service totals/cursors are discarded by a pipeline.",
    },
    VerbInfo {
        verb: "Y",
        summary: "Mark output for copy",
        help: "Y. Copy rendered output, or the text left after EDITOR closes. Sinks must follow data verbs and may be in any order. Example: P id | EDITOR | Y.",
    },
    VerbInfo {
        verb: "SAVE",
        summary: "Save output to a file",
        help: "SAVE FILE. Write rendered output, without colors and in the current format, to a new file (mode 0600); an existing file is refused. ~ is your home. Output still prints. Saves what you see, secrets included. Example: F status=running | SAVE ~/running.txt.",
    },
    VerbInfo {
        verb: "LESS",
        summary: "Page output",
        help: "LESS. Page rendered output even when short, using $PAGER or less. Without a terminal, print normally. Example: P id | LESS | Y.",
    },
    VerbInfo {
        verb: "EDITOR",
        summary: "Open output in editor",
        help: "EDITOR. Open rendered output in $VISUAL, $EDITOR or vi; wait, then delete the temporary file. Requires a terminal. Y copies the edited text. Example: P id | EDITOR | Y.",
    },
    VerbInfo {
        verb: "H",
        summary: "Show DSL help",
        help: "H [verb]. Example: H F. Help is shown before running the command.",
    },
    VerbInfo {
        verb: "V",
        summary: "Value-only quick search",
        help: "V [!|=|==|!=|%]text. Search values only. One object narrows to matching fields and items. Example: V running. != is negated case-insensitive equality.",
    },
    VerbInfo {
        verb: "K",
        summary: "Key-only quick search",
        help: "K [!|=|==|!=|%]field. Search keys only. One object narrows to matching fields. Example: K requester.",
    },
    VerbInfo {
        verb: "?",
        summary: "Clean rows / exists filter",
        help: "? removes empty fields. ?field checks truthy presence; !?field checks absence. Example: ?requester.",
    },
    VerbInfo {
        verb: "U",
        summary: "Unroll list field",
        help: "U field. Expand a list field into rows. Example: U contacts | VALUE contacts.",
    },
    VerbInfo {
        verb: "JQ",
        summary: "Run jq-like expression",
        help: "JQ 'expression'. The input is an array of canonical rows; quote jq pipes. Example: JQ '.[] | .id'. For each group, input is {groups, aggregates, rows}; use .rows to access members.",
    },
    VerbInfo {
        verb: "VAL",
        summary: "Extract values",
        help: "VAL [field...]. Extract matching values as value rows. Alias of VALUE. Example: VAL status.name.",
    },
    VerbInfo {
        verb: "VALUE",
        summary: "Extract values",
        help: "VALUE [field...]. Extract matching values as value rows. Example: VALUE status.name. Without fields, extracts all row values.",
    },
];

/// Returns metadata for all registered DSL verbs, including meta-only verbs.
pub fn registered_verbs() -> &'static [VerbInfo] {
    VERBS
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
/// Returns the registered non-meta DSL verb names used by tests.
pub fn registered_explicit_verbs() -> Vec<&'static str> {
    VERBS
        .iter()
        .filter(|info| info.verb != "H")
        .map(|info| info.verb)
        .collect()
}

/// Returns verb metadata for `verb`, matched case-insensitively.
pub fn verb_info(verb: &str) -> Option<&'static VerbInfo> {
    VERBS
        .iter()
        .find(|info| info.verb.eq_ignore_ascii_case(verb))
}

pub(crate) fn help_document(spec: &str) -> miette::Result<crate::core::document::Document> {
    use crate::core::document::{DocBlock, Document, DocumentEntry};
    let target = spec.split_whitespace().next().unwrap_or("");
    let verbs = if target.is_empty() {
        registered_verbs().iter().collect::<Vec<_>>()
    } else {
        vec![verb_info(target).ok_or_else(|| miette::miette!("Unknown DSL verb: {target}"))?]
    };
    Ok(Document {
        blocks: vec![DocBlock::section(
            "Commands",
            vec![DocBlock::Entries {
                entries: verbs
                    .into_iter()
                    .map(|info| DocumentEntry {
                        role: crate::core::document::EntryRole::Command,
                        name: info.verb.to_string(),
                        description: info.help.to_string(),
                    })
                    .collect(),
            }],
        )],
    })
}

/// Returns whether `verb` is a registered non-meta verb.
pub fn is_registered_explicit_verb(verb: &str) -> bool {
    VERBS
        .iter()
        .filter(|info| info.verb != "H")
        .any(|info| info.verb.eq_ignore_ascii_case(verb))
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use crate::dsl::verb_info::{is_registered_explicit_verb, registered_explicit_verbs};

    #[test]
    fn explicit_verb_registration_is_derived_from_metadata_unit() {
        let verbs = registered_explicit_verbs();
        assert!(verbs.contains(&"F"));
        assert!(verbs.contains(&"JQ"));
        assert!(!verbs.contains(&"H"));
        assert!(is_registered_explicit_verb("val"));
        assert!(!is_registered_explicit_verb("h"));
    }
}
