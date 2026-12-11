use serde_json::json;

use crate::{
    core::{
        output_model::{Group, OutputDocument, OutputItems, OutputResult},
        row::Row,
    },
    dsl::{apply_output_pipeline, apply_pipeline},
};

fn row(value: serde_json::Value) -> Row {
    value
        .as_object()
        .cloned()
        .expect("fixture should be object")
}

fn deep_array_document() -> serde_json::Value {
    json!({
        "clusters": [
            {
                "name": "alpha",
                "nodes": [
                    {
                        "host": "a1",
                        "disks": [
                            {"dev": "sda", "ssd": true},
                            {"dev": "sdb", "ssd": false}
                        ]
                    },
                    {"host": "a2", "disks": [{"dev": "sda", "ssd": true}]}
                ]
            },
            {"name": "beta", "nodes": [{"host": "b1", "disks": []}]}
        ]
    })
}

fn grouped_output() -> OutputResult {
    OutputResult {
        items: OutputItems::Groups(vec![Group {
            groups: row(json!({"team": "ops"})),
            aggregates: row(json!({"count": 2})),
            rows: vec![
                row(json!({"uid": "alice", "roles": ["eng", "ops"], "city": "Ålesund"})),
                row(json!({"uid": "bob", "roles": ["sales"], "city": "Oslo"})),
            ],
        }]),
        document: None,
        meta: Default::default(),
    }
}

#[test]
fn quoted_term_contract_is_shared_by_pipeline_stages() {
    let rows = vec![row(
        json!({"display,name": "Alice", "team ops": "platform"}),
    )];

    let projected = apply_pipeline(rows.clone(), &["P \"display,name\"".to_string()])
        .expect("quoted project term should work");
    let OutputItems::Rows(projected_rows) = projected.items else {
        panic!("expected row output");
    };
    assert_eq!(projected_rows, vec![row(json!({"display,name": "Alice"}))]);

    let mut labeled = OutputResult::from_rows(vec![row(json!({"status": "running", "uid": "42"}))]);
    labeled.meta.display_columns = Some(vec!["status".to_string(), "uid".to_string()]);
    labeled.meta.display_column_labels = Some(vec!["STATE".to_string(), "ID".to_string()]);
    let labeled_projection = apply_output_pipeline(labeled, &["P STATE,ID".to_string()])
        .expect("comma-separated display labels should project separately");
    assert_eq!(
        labeled_projection.as_rows().expect("row output"),
        &[row(json!({"status": "running", "uid": "42"}))]
    );

    let values = apply_pipeline(rows, &["VALUE \"display,name\"".to_string()])
        .expect("quoted value term should work");
    let OutputItems::Rows(value_rows) = values.items else {
        panic!("expected row output");
    };
    assert_eq!(value_rows, vec![row(json!({"value": "Alice"}))]);

    for stage in ["V \"hello world\"", "K \"team ops\"", "\"hello world\""] {
        let quick = apply_pipeline(
            vec![row(
                json!({"team ops": "hello world", "note": "hello world"}),
            )],
            &[stage.to_string()],
        )
        .expect("quoted quick phrase should work");
        assert_eq!(quick.as_rows().map(|rows| rows.len()), Some(1), "{stage}");
    }

    let quoted_sigil = apply_pipeline(
        vec![row(json!({"note": "prefix =hello suffix"}))],
        &["V \"=hello\"".to_string()],
    )
    .expect("quoted quick sigil should stay literal");
    assert_eq!(quoted_sigil.as_rows().map(|rows| rows.len()), Some(1));
}

#[test]
fn nested_path_contract_is_shared_by_filter_project_and_value_stages() {
    let rows = vec![row(json!({
        "metadata": {"owner": "Åse"},
        "members": [{"uid": "alice"}, {"uid": "bob"}]
    }))];

    let filtered = apply_pipeline(rows.clone(), &["F metadata.owner=åse".to_string()])
        .expect("nested filter path should work");
    let OutputItems::Rows(filtered_rows) = filtered.items else {
        panic!("expected row output");
    };
    assert_eq!(filtered_rows.len(), 1);

    let projected = apply_pipeline(rows.clone(), &["P metadata.owner".to_string()])
        .expect("nested project path should work");
    let OutputItems::Rows(projected_rows) = projected.items else {
        panic!("expected row output");
    };
    assert_eq!(
        projected_rows,
        vec![row(json!({"metadata": {"owner": "Åse"}}))]
    );

    let owner_values = apply_pipeline(rows.clone(), &["VALUE metadata.owner".to_string()])
        .expect("nested value path should work");
    let OutputItems::Rows(owner_rows) = owner_values.items else {
        panic!("expected row output");
    };
    assert_eq!(owner_rows, vec![row(json!({"value": "Åse"}))]);

    let member_values = apply_pipeline(rows, &["VALUE members[].uid".to_string()])
        .expect("selector value path should work");
    let OutputItems::Rows(member_rows) = member_values.items else {
        panic!("expected row output");
    };
    assert_eq!(
        member_rows,
        vec![row(json!({"value": "alice"})), row(json!({"value": "bob"}))]
    );
}

#[test]
fn nested_array_value_selection_preserves_every_branch_in_document_order() {
    let rows = vec![row(deep_array_document())];

    for selector in [
        "clusters[].nodes[].disks[].dev",
        "clusters.nodes.disks.dev",
        "dev",
    ] {
        let values = apply_pipeline(rows.clone(), &[format!("VALUE {selector}")])
            .expect("nested array value selection should work");
        let OutputItems::Rows(value_rows) = values.items else {
            panic!("expected row output");
        };

        assert_eq!(
            value_rows,
            vec![
                row(json!({"value": "sda"})),
                row(json!({"value": "sdb"})),
                row(json!({"value": "sda"})),
            ],
            "selector={selector}"
        );
    }
}

#[test]
fn nested_array_filter_preserves_every_matching_semantic_branch() {
    let document = deep_array_document();

    // This is a service record, not a declared Document. Filtering selects
    // the complete row; nested matching leaves do not become a new document.
    let mut filtered_outputs = Vec::new();
    for selector in ["clusters[].nodes[].disks[].ssd", "clusters.nodes.disks.ssd"] {
        let output = OutputResult::from_rows(Vec::new())
            .with_document(OutputDocument::Json(document.clone()));
        let filtered = apply_output_pipeline(output, &[format!("F {selector}=true")])
            .expect("nested semantic filter should work");
        filtered_outputs.push(filtered);
    }

    assert_eq!(filtered_outputs[0].items, filtered_outputs[1].items);
    for output in &filtered_outputs {
        let rows = output.as_rows().expect("canonical row output");
        assert_eq!(rows.len(), 1);
        let filtered = &rows[0];
        let clusters = filtered["clusters"]
            .as_array()
            .expect("clusters should remain an array");
        assert_eq!(clusters.len(), 2);
        let nodes = clusters[0]["nodes"]
            .as_array()
            .expect("matching nodes should remain an array");
        assert_eq!(nodes.len(), 2);
        assert!(nodes.iter().all(|node| {
            node["disks"]
                .as_array()
                .is_some_and(|disks| disks.iter().any(|disk| disk["ssd"] == true))
        }));
        assert_eq!(filtered, &row(deep_array_document()));
        assert_eq!(output.meta.key_index, vec!["clusters".to_string()]);
        assert!(!output.meta.grouped);
        assert!(output.document.is_none());
    }
}

#[test]
fn semantic_value_selection_flattens_leaves_into_value_rows() {
    let document = json!({
        "siteadmins": {
            "current": [
                {"name": "drift-team", "hosts": 42},
                {"name": "web-team", "hosts": 7}
            ]
        },
        "counts": {"current": 2}
    });
    let output = OutputResult::from_rows(Vec::new()).with_document(OutputDocument::Json(document));

    let extracted = apply_output_pipeline(output, &["VALUE siteadmins.current.name".to_string()])
        .expect("semantic value selection should work");
    let expected = vec![
        row(json!({"value": "drift-team"})),
        row(json!({"value": "web-team"})),
    ];

    assert_eq!(extracted.items, OutputItems::Rows(expected));
    assert_eq!(extracted.meta.key_index, vec!["value".to_string()]);
    assert!(!extracted.meta.grouped);
    assert!(extracted.document.is_none());
}

#[test]
fn addressed_filter_keeps_complete_rows_and_sibling_branches() {
    let document = json!({
        "siteadmins": {
            "current": [
                {"name": "drift-team", "role": "primary", "hosts": 42},
                {"name": "web-team", "role": "secondary", "hosts": 7}
            ],
            "pending": [
                {"name": "new-team", "role": "primary", "hosts": 0}
            ]
        },
        "netgroup": "uio-drift",
        "counts": {"current": 2, "pending": 1}
    });
    let output = OutputResult::from_rows(Vec::new()).with_document(OutputDocument::Json(document));

    let filtered = apply_output_pipeline(output, &["F siteadmins.current[].hosts>10".to_string()])
        .expect("addressed semantic filter should work");

    assert_eq!(
        filtered.items,
        OutputItems::Rows(vec![row(json!({
            "siteadmins": {
                "current": [
                    {"name": "drift-team", "role": "primary", "hosts": 42},
                    {"name": "web-team", "role": "secondary", "hosts": 7}
                ],
                "pending": [
                    {"name": "new-team", "role": "primary", "hosts": 0}
                ]
            },
            "netgroup": "uio-drift",
            "counts": {"current": 2, "pending": 1}
        }))])
    );
    assert_eq!(
        filtered.meta.key_index,
        vec![
            "siteadmins".to_string(),
            "netgroup".to_string(),
            "counts".to_string()
        ]
    );
    assert!(!filtered.meta.grouped);
    assert!(filtered.document.is_none());
}

#[test]
fn implicit_and_explicit_array_descent_share_the_selector_contract() {
    let rows = vec![
        row(json!({
            "host": "web-01",
            "ifaces": [
                {"name": "eth0", "ip": "10.0.0.1", "vlan": 100},
                {"name": "eth1", "ip": "10.0.1.1", "vlan": 200}
            ]
        })),
        row(json!({
            "host": "db-01",
            "ifaces": [{"name": "eth0", "ip": "10.0.0.2", "vlan": 100}]
        })),
        row(json!({"host": "web-02", "ifaces": []})),
    ];

    for (implicit, explicit) in [
        ("F ifaces.vlan=200", "F ifaces[].vlan=200"),
        ("P ifaces.name", "P ifaces[].name"),
        ("VALUE ifaces.ip", "VALUE ifaces[].ip"),
        ("? ifaces.ip", "? ifaces[].ip"),
    ] {
        let implicit_output = apply_pipeline(rows.clone(), &[implicit.to_string()])
            .unwrap_or_else(|error| panic!("{implicit} should work: {error}"));
        let explicit_output = apply_pipeline(rows.clone(), &[explicit.to_string()])
            .unwrap_or_else(|error| panic!("{explicit} should work: {error}"));

        assert_eq!(implicit_output.items, explicit_output.items, "{implicit}");
    }

    let indexed = apply_pipeline(rows.clone(), &["VALUE ifaces[0].name".to_string()])
        .expect("explicit index selection should work");
    assert_eq!(
        indexed.items,
        OutputItems::Rows(vec![
            row(json!({"value": "eth0"})),
            row(json!({"value": "eth0"})),
        ])
    );

    let sliced = apply_pipeline(rows, &["VALUE ifaces[1:].name".to_string()])
        .expect("explicit slice selection should work");
    assert_eq!(
        sliced.items,
        OutputItems::Rows(vec![row(json!({"value": "eth1"}))])
    );
}

#[test]
fn grouped_row_stage_contract_preserves_metadata_and_transforms_rows() {
    fn assert_group_metadata(output: &OutputResult, expected_rows: usize) {
        let OutputItems::Groups(groups) = &output.items else {
            panic!("expected grouped output");
        };
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0]
                .groups
                .get("team")
                .and_then(|value| value.as_str()),
            Some("ops")
        );
        assert_eq!(
            groups[0]
                .aggregates
                .get("count")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(groups[0].rows.len(), expected_rows);
    }

    let projected = apply_output_pipeline(grouped_output(), &["P uid".to_string()])
        .expect("grouped project should work");
    assert_group_metadata(&projected, 2);

    let filtered = apply_output_pipeline(grouped_output(), &["F uid=alice".to_string()])
        .expect("grouped filter should work");
    assert_group_metadata(&filtered, 2);

    let quick = apply_output_pipeline(grouped_output(), &["ops".to_string()])
        .expect("grouped quick should work");
    assert_group_metadata(&quick, 2);

    let value_only = apply_output_pipeline(grouped_output(), &["V åle".to_string()])
        .expect("grouped value quick should work");
    assert_group_metadata(&value_only, 1);

    let key_only = apply_output_pipeline(grouped_output(), &["K uid".to_string()])
        .expect("grouped key quick should work");
    assert_group_metadata(&key_only, 2);

    let values = apply_output_pipeline(grouped_output(), &["VALUE uid".to_string()])
        .expect("grouped values should work");
    assert_group_metadata(&values, 2);

    let unrolled = apply_output_pipeline(grouped_output(), &["U roles".to_string()])
        .expect("grouped unroll should work");
    assert_group_metadata(&unrolled, 3);

    let cleaned = apply_output_pipeline(grouped_output(), &["? uid".to_string()])
        .expect("grouped clean should work");
    assert_group_metadata(&cleaned, 2);
}

#[test]
fn unsupported_group_only_stage_fails_loudly() {
    let rows = vec![row(json!({"uid": "alice"}))];
    let err = apply_pipeline(rows, &["Z".to_string()]).expect_err("flat collapse should fail");
    assert!(err.to_string().contains("Z requires grouped output"));
}

#[test]
fn unicode_case_insensitive_matching_is_shared_by_quick_and_filter() {
    let rows = vec![
        row(json!({"city": "Ålesund", "Grønn": true})),
        row(json!({"city": "Oslo", "status": true})),
    ];

    let value_quick = apply_pipeline(rows.clone(), &["V åle".to_string()])
        .expect("unicode quick value match should work");
    let OutputItems::Rows(value_rows) = value_quick.items else {
        panic!("expected row output");
    };
    assert_eq!(value_rows.len(), 1);

    let exact_value_quick = apply_pipeline(rows.clone(), &["V =ålesund".to_string()])
        .expect("unicode exact quick value match should work");
    let OutputItems::Rows(exact_value_rows) = exact_value_quick.items else {
        panic!("expected row output");
    };
    assert_eq!(exact_value_rows.len(), 1);

    let key_quick = apply_pipeline(rows.clone(), &["K grønn".to_string()])
        .expect("unicode quick key match should work");
    let OutputItems::Rows(key_rows) = key_quick.items else {
        panic!("expected row output");
    };
    assert_eq!(key_rows.len(), 1);

    let filtered = apply_pipeline(rows, &["F city=ålesund".to_string()])
        .expect("unicode filter match should work");
    let OutputItems::Rows(filtered_rows) = filtered.items else {
        panic!("expected row output");
    };
    assert_eq!(filtered_rows.len(), 1);
}

#[test]
fn quick_contract_keeps_complete_matching_objects_in_arrays() {
    let rows = vec![row(json!({
        "commands": [
            {
                "name": "alpha",
                "short_help": "shared help text"
            },
            {
                "name": "beta",
                "short_help": "shared help text"
            }
        ]
    }))];

    let output =
        apply_pipeline(rows, &["shared".to_string()]).expect("quick should keep matching commands");
    let OutputItems::Rows(result_rows) = output.items else {
        panic!("expected row output");
    };
    assert_eq!(
        result_rows,
        vec![row(json!({
            "commands": [
                {
                    "name": "alpha",
                    "short_help": "shared help text"
                },
                {
                    "name": "beta",
                    "short_help": "shared help text"
                }
            ]
        }))]
    );
}
