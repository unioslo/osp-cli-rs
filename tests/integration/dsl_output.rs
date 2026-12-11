use osp_cli::core::{OutputDocument, OutputItems, OutputResult};
use osp_cli::dsl::apply_output_pipeline;
use osp_cli::row;
use osp_cli::ui::{RenderRequest, RenderSettings, render};
use serde_json::json;

fn pipeline(output: OutputResult, stages: &[&str]) -> OutputResult {
    apply_output_pipeline(
        output,
        &stages.iter().map(|s| (*s).to_string()).collect::<Vec<_>>(),
    )
    .unwrap()
}

#[test]
fn collection_operations_preserve_unrelated_nulls_and_empty_containers() {
    let input = json!({
        "note": null, "empty_map": {}, "empty_list": [],
        "metadata": {"label": "", "optional": null},
        "hosts": [{"name": "b", "team": "ops"}, {"name": "a", "team": "ops"}]
    });
    for stages in [
        vec!["L 1"],
        vec!["L 0"],
        vec!["S name"],
        vec!["G ?hosts"],
        vec!["A count()"],
    ] {
        let output = pipeline(
            OutputResult::from_rows(vec![]).with_document(OutputDocument::Json(input.clone())),
            &stages,
        );
        assert!(output.document.is_none());
        match stages[0] {
            "L 0" => assert!(output.as_rows().unwrap().is_empty()),
            "A count()" => assert_eq!(output.as_rows().unwrap(), &[row! {"count" => 1}]),
            "G ?hosts" => {
                let OutputItems::Groups(groups) = output.items else {
                    panic!("groups");
                };
                assert_eq!(groups[0].rows, vec![input.as_object().unwrap().clone()]);
            }
            _ => assert_eq!(
                output.as_rows().unwrap(),
                &[input.as_object().unwrap().clone()]
            ),
        }
    }
}

#[test]
fn group_shaped_service_records_do_not_lose_extra_fields() {
    let record =
        json!({"groups": {}, "aggregates": {}, "rows": [], "name": "host-a", "note": null});
    let input = OutputResult::from_rows(vec![])
        .with_document(OutputDocument::Json(json!([record.clone()])));
    let output = pipeline(input, &["S name"]);
    assert_eq!(
        serde_json::to_value(output.as_rows().unwrap()).unwrap(),
        json!([record])
    );
}

#[test]
fn only_explicit_grouping_creates_groups_and_continuations_keep_them() {
    let grouped = pipeline(
        OutputResult::from_rows(vec![row! {"team" => "ops"}]),
        &["G team"],
    );
    assert!(!pipeline(grouped, &["Z"]).meta.grouped);
    let record = json!({"groups": {}, "aggregates": {}, "rows": []});
    let input = OutputResult::from_rows(vec![])
        .with_document(OutputDocument::Json(json!([record.clone()])));
    let sorted = pipeline(input.clone(), &["S groups"]);
    assert!(matches!(sorted.items, OutputItems::Rows(_)));
    assert_eq!(
        serde_json::to_value(sorted.as_rows().unwrap()).unwrap(),
        json!([record])
    );
    assert_eq!(
        serde_json::to_value(pipeline(input, &["A count() AS total"]).as_rows().unwrap()).unwrap(),
        json!([{"total": 1}])
    );

    for nested in [false, true] {
        let rows = json!([{"team": "ops", "uid": "alice"}, {"team": "ops", "uid": "bob"}]);
        let value = if nested {
            json!({"hosts": rows, "note": null})
        } else {
            rows
        };
        let input = OutputResult::from_rows(vec![]).with_document(OutputDocument::Json(value));
        let input = if nested {
            pipeline(input, &["P hosts[]"])
        } else {
            input
        };
        let grouped = pipeline(input.clone(), &["G team"]);
        let counted = pipeline(grouped, &["A count() AS members"]);
        let collapsed = pipeline(counted, &["Z"]);
        let together = pipeline(input, &["G team", "A count() AS members", "Z"]);
        assert_eq!(collapsed, together);
        let expected = json!([{"team": "ops", "members": 2}]);
        assert_eq!(
            serde_json::to_value(collapsed.as_rows().unwrap()).unwrap(),
            expected
        );
    }
}

#[test]
fn grouped_search_counts_matches_and_group_filters_count_teammates() {
    let input = OutputResult::from_rows(vec![
        row! {"dept" => "ops", "uid" => "alice"},
        row! {"dept" => "ops", "uid" => "bob"},
        row! {"dept" => "dev", "uid" => "carol"},
    ]);
    for (stages, count) in [
        (["G dept", "F uid=alice", "C"], 2),
        (["G dept", "ops", "C"], 2),
        (["G dept", "ops alice", "C"], 1),
        (["F uid=alice", "G dept", "C"], 1),
    ] {
        let output = pipeline(input.clone(), &stages);
        assert_eq!(
            output.as_rows().unwrap(),
            &[row! {"dept" => "ops", "count" => count}],
            "{stages:?}"
        );
    }
    for (predicate, expected) in [
        ("F uid!=alice", vec!["carol"]),
        ("F dept!=ops", vec!["carol"]),
    ] {
        let output = pipeline(input.clone(), &["G dept", predicate]);
        let OutputItems::Groups(groups) = output.items else {
            panic!("groups expected")
        };
        let names = groups
            .iter()
            .flat_map(|group| &group.rows)
            .map(|row| row["uid"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, expected, "{predicate}");
    }
}

#[test]
fn filter_rejects_unconsumed_predicate_text() {
    for stage in ["F uid=alice garbage", "F uid=alice AND active=true"] {
        let err =
            apply_output_pipeline(OutputResult::from_rows(vec![]), &[stage.into()]).unwrap_err();
        assert!(err.to_string().contains("unexpected"), "{err}");
    }
}

#[test]
fn aggregates_require_fields_and_consume_the_whole_expression() {
    for stage in [
        "A sum",
        "A avg",
        "A min",
        "A max",
        "A sum amount AS total garbage",
    ] {
        assert!(
            apply_output_pipeline(OutputResult::from_rows(vec![]), &[stage.into()]).is_err(),
            "{stage}"
        );
    }
}

#[test]
fn date_filters_do_not_normalize_invalid_dates_or_malformed_seconds() {
    let input = OutputResult::from_rows(vec![
        row! {"date" => "2024-02-29T00:00:00Z"},
        row! {"date" => "2023-02-29T00:00:00Z"},
        row! {"date" => "2024-04-31T00:00:00Z"},
        row! {"date" => "2024-02-29T00:00:nopeZ"},
    ]);
    let output = pipeline(input, &["F date>=2023-01-01"]);
    assert_eq!(
        output.as_rows().unwrap(),
        &[row! {"date" => "2024-02-29T00:00:00Z"}]
    );
}

#[test]
fn mixed_sort_is_consistent_and_missing_stays_last_in_both_directions() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let values = ["2", "10", "1a"];
        let mut rows = vec![row! {"name" => "missing"}];
        rows.extend(order.map(|index| row! {"value" => values[index]}));
        for (stage, expected) in [
            ("S value", vec!["2", "10", "1a"]),
            ("S !value", vec!["1a", "10", "2"]),
        ] {
            let output = pipeline(OutputResult::from_rows(rows.clone()), &[stage]);
            let sorted = output.as_rows().unwrap();
            assert_eq!(sorted.last().unwrap()["name"], "missing");
            assert_eq!(
                sorted[..3]
                    .iter()
                    .map(|row| row["value"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}

#[test]
fn scalar_document_sort_uses_the_requested_direction_and_cast() {
    let input = OutputResult::from_rows(vec![])
        .with_document(OutputDocument::Json(json!(["2", "10", "1"])));
    assert_eq!(
        serde_json::to_value(pipeline(input, &["S !value AS num"]).as_rows().unwrap()).unwrap(),
        json!([{"value":"10"},{"value":"2"},{"value":"1"}])
    );
}

#[test]
fn values_have_the_same_selector_order_for_rows_and_documents() {
    let rows = vec![row! {"a" => 1, "b" => 2}, row! {"a" => 3, "b" => 4}];
    for document in [None, Some(OutputDocument::Json(json!(rows)))] {
        let mut input = OutputResult::from_rows(rows.clone());
        input.document = document;
        let output = pipeline(input, &["VALUE a b"]);
        assert_eq!(
            output.as_rows().unwrap(),
            &[
                row! {"value" => 1},
                row! {"value" => 3},
                row! {"value" => 2},
                row! {"value" => 4}
            ]
        );
    }
    let input =
        OutputResult::from_rows(vec![]).with_document(OutputDocument::Json(json!({"a":1,"b":2})));
    assert_eq!(
        pipeline(input, &["VALUE"]).as_rows().unwrap(),
        &[row! {"value" => 1}, row! {"value" => 2}]
    );
}

#[test]
fn jq_evaluates_empty_input_instead_of_skipping_the_expression() {
    for (expression, expected) in [
        ("JQ 'length'", json!([{"value":0}])),
        ("JQ '42'", json!([{"value":42}])),
        ("JQ 'empty'", json!([])),
    ] {
        let output = pipeline(OutputResult::from_rows(vec![]), &[expression]);
        assert_eq!(
            serde_json::to_value(output.as_rows().unwrap()).unwrap(),
            expected
        );
    }
}

#[test]
fn search_narrows_nested_lists_without_combining_different_members() {
    let input = OutputResult::from_rows(vec![
        row! {"provider" => "nrec", "project" => "ops", "vms" => json!([
            {"name": "atlas", "image": "RHEL 9", "roles": ["worker", "web", "web"]},
            {"name": "boreas", "image": "RHEL 8", "roles": ["web"]}
        ])},
        row! {"provider" => "nrec", "project" => "dev", "vms" => json!([
            {"name": "calypso", "image": "RHEL 9", "roles": ["worker"]},
            {"name": "dione", "image": "RHEL 8", "roles": ["web"]}
        ])},
    ]);
    let selected = pipeline(input.clone(), &[r#"nrec "RHEL 9" web"#]);
    assert_eq!(
        selected.as_rows().unwrap(),
        &[row! {
            "provider" => "nrec", "project" => "ops",
            "vms" => json!([{"name": "atlas", "image": "RHEL 9", "roles": ["web", "web"]}])
        }]
    );

    let scoped = pipeline(input.clone(), &["P project vms", r#""RHEL 9""#]);
    let continued = pipeline(scoped, &["web"]);
    let together = pipeline(input.clone(), &["P project vms", r#""RHEL 9""#, "web"]);
    assert_eq!(continued.items, together.items);
    assert_eq!(
        continued.as_rows().unwrap(),
        &[row! {
            "project" => "ops", "vms" => selected.as_rows().unwrap()[0]["vms"].clone()
        }]
    );
    let complete = pipeline(input.clone(), &["F vms.name=atlas"]);
    assert_eq!(complete.as_rows().unwrap(), &input.as_rows().unwrap()[..1]);
}

#[test]
fn parent_fields_supply_context_for_a_member_search() {
    let members = json!([{"uid":"ada", "role":"dev"}, {"uid":"bob", "role":"ops membership"}]);
    let input = OutputResult::from_rows(vec![
        row! {"team" => "ops", "members" => members.clone()},
        row! {"team" => "research", "members" => members},
    ]);
    for query in ["ops ada", "ada ops ops", "ops  'ada'"] {
        let output = pipeline(input.clone(), &[query]);
        assert_eq!(
            output.as_rows().unwrap(),
            &[row! {
                "team" => "ops", "members" => json!([{"uid":"ada", "role":"dev"}])
            }],
            "{query}"
        );
    }
    let team = pipeline(input, &["L 1"]);
    let ada = pipeline(team.clone(), &["members ada"]);
    assert_eq!(
        ada.as_rows().unwrap(),
        &[row! {"members" => json!([{"uid":"ada", "role":"dev"}])}]
    );
    assert_eq!(pipeline(team.clone(), &["ops members"]).items, team.items);
}

#[test]
fn exact_table_columns_take_precedence_and_quotes_search_literal_text() {
    let mut input = OutputResult::from_rows(vec![
        row! {"id" => 1, "state" => "F", "note" => "service"},
        row! {"id" => 2, "state" => "H", "note" => "service"},
        row! {"id" => 3, "note" => "state", "state_code" => 7},
    ]);
    input.meta.display_columns = Some(vec!["id".into(), "state".into()]);
    input.meta.display_column_labels = Some(vec!["ID".into(), "STATUS".into()]);
    for stage in ["state", "status"] {
        let output = pipeline(input.clone(), &[stage]);
        assert_eq!(
            output.as_rows().unwrap(),
            &[row! {"state" => "F"}, row! {"state" => "H"}]
        );
    }
    let partial = pipeline(input.clone(), &["stat"]);
    assert_eq!(partial.items, input.items);
    for (stage, id) in [(r#""F""#, 1), (r#""H""#, 2)] {
        let output = pipeline(input.clone(), &[stage, "P id"]);
        assert_eq!(output.as_rows().unwrap(), &[row! {"id" => id}]);
    }
}

#[test]
fn scoped_quick_search_keeps_complete_matching_document_members() {
    let document = json!({"commands":[{"name":"doctor", "about":"diagnostics"}, {"name":"config", "about":"settings"}]});
    for stage in ["doctor", "V doctor"] {
        let input =
            OutputResult::from_rows(vec![]).with_document(OutputDocument::Json(document.clone()));
        let output = pipeline(input, &[stage]);
        assert_eq!(
            serde_json::to_value(output.as_rows().unwrap()).unwrap(),
            json!([{"commands":[{"name":"doctor", "about":"diagnostics"}]}]),
            "{stage}"
        );
    }
}

#[test]
fn single_account_quick_search_renders_matching_names_values_and_list_items() {
    let account = json!({
        "uid": "oistes",
        "uioAffiliation": ["employee", "staff"],
        "uioPrimaryAffiliation": "ANSATT@373034",
        "uioPersonScopedAffiliation": ["employee@uio.no", "member@example.org"],
        "netgroups": ["it-uio-azure-users", "los-alle", "mattermost-uio", "uio-ans", "usit"],
        "dn": "uid=oistes,cn=users,dc=uio,dc=no"
    });
    let expected = json!([{
        "uioAffiliation": ["employee", "staff"],
        "uioPrimaryAffiliation": "ANSATT@373034",
        "uioPersonScopedAffiliation": ["employee@uio.no", "member@example.org"],
        "netgroups": ["it-uio-azure-users", "mattermost-uio", "uio-ans"],
        "dn": "uid=oistes,cn=users,dc=uio,dc=no"
    }]);
    for document in [false, true] {
        let mut input = OutputResult::from_rows(vec![account.as_object().unwrap().clone()]);
        input.meta.display_columns = Some(vec!["uid".into()]);
        if document {
            input = input.with_document(OutputDocument::Json(account.clone()));
        }
        let output = pipeline(input, &["uio"]);
        let mut settings = RenderSettings::test_plain(osp_cli::core::OutputFormat::Json);
        settings.format_explicit = true;
        let rendered = render(&output, &RenderRequest::new(&settings));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&rendered).unwrap(),
            expected
        );

        settings.format = osp_cli::core::OutputFormat::Mreg;
        settings.width = Some(120);
        let rendered = render(&output, &RenderRequest::new(&settings));
        for item in ["it-uio-azure-users", "mattermost-uio", "uio-ans", "dc=uio"] {
            assert!(rendered.contains(item), "{rendered}");
        }
        assert!(rendered.contains("netgroups (3)"), "{rendered}");
    }
}
