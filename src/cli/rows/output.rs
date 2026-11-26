//! Small adapters between row-oriented helpers and [`OutputResult`].
//!
//! These helpers keep command/builtin code from reimplementing the repetitive
//! "rows in, structured output out" and "plugin response metadata into output
//! metadata" conversions.

use crate::core::output_model::{
    ColumnAlignment, OutputDocument, OutputItems, OutputMeta, OutputResult, compute_key_index,
    rows_from_value,
};
use crate::core::plugin::{ColumnAlignmentV1, ResponseMetaV1};
use crate::core::row::Row;

pub(crate) fn rows_to_output_result(rows: Vec<Row>) -> OutputResult {
    OutputResult::from_rows(rows)
}

pub(crate) fn plugin_data_to_output_result(
    data: serde_json::Value,
    meta: Option<&ResponseMetaV1>,
) -> OutputResult {
    let document = meta
        .is_some_and(|meta| meta.preserve_json_document || meta.row_path.is_some())
        .then(|| OutputDocument::Json(data.clone()));
    let row_data = meta
        .and_then(|meta| meta.row_path.as_deref())
        .and_then(|row_path| data.get(row_path))
        .cloned()
        .unwrap_or(data);
    // Service JSON has no implicit knowledge of the engine's group envelope.
    let rows = rows_from_value(row_data);
    let key_index = compute_key_index(&rows);
    OutputResult {
        items: OutputItems::Rows(rows),
        document,
        meta: OutputMeta {
            display_notes: meta
                .map(|meta| meta.display_notes.clone())
                .unwrap_or_default(),
            context: meta.map(|m| m.context.clone()).unwrap_or_default(),
            key_index,
            display_columns: meta.and_then(|meta| meta.columns.clone()),
            title_field: meta.and_then(|meta| meta.title_field.clone()),
            display_column_labels: meta.and_then(|meta| {
                (!meta.column_labels.is_empty()).then(|| meta.column_labels.clone())
            }),
            display_rules: meta
                .map(|meta| meta.display_rules.clone())
                .unwrap_or_default(),
            unix_timestamp_columns: meta
                .map(|meta| meta.unix_timestamp_columns.clone())
                .unwrap_or_default(),
            column_align: meta
                .map(|value| {
                    value
                        .column_align
                        .iter()
                        .copied()
                        .map(column_alignment_from_plugin)
                        .collect()
                })
                .unwrap_or_default(),
            wants_copy: false,
            wants_page: false,
            wants_editor: false,
            save_to: None,
            grouped: false,
            document_rows: false,
            document_row_roles: Vec::new(),
            document_entry_gap: None,
            document_literal_commands: Vec::new(),
            document_command_prefixes: false,
            document_long_help: false,
            render_recommendation: None,
            display_limit: meta.and_then(|meta| meta.display_limit),
        },
    }
}

fn column_alignment_from_plugin(value: ColumnAlignmentV1) -> ColumnAlignment {
    match value {
        ColumnAlignmentV1::Default => ColumnAlignment::Default,
        ColumnAlignmentV1::Left => ColumnAlignment::Left,
        ColumnAlignmentV1::Center => ColumnAlignment::Center,
        ColumnAlignmentV1::Right => ColumnAlignment::Right,
    }
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use super::{plugin_data_to_output_result, rows_to_output_result};
    use crate::core::output::OutputFormat;
    use crate::core::output_model::{
        ColumnAlignment, Group, OutputItems, OutputMeta, OutputResult, output_items_to_rows,
    };
    use crate::core::plugin::{ColumnAlignmentV1, ResponseMetaV1};
    use crate::dsl::apply_output_pipeline;
    use crate::ui::{RenderSettings, render};
    use serde_json::Value;
    use serde_json::json;

    #[test]
    fn plugin_meta_and_data_shapes_preserve_alignment_and_normalize_rows_unit() {
        let output = plugin_data_to_output_result(
            json!([{ "name": "alice", "count": 2 }]),
            Some(&ResponseMetaV1 {
                title_field: None,
                context_not_found: false,
                detail_columns: Vec::new(),
                display_notes: Vec::new(),
                context: Default::default(),
                format_hint: Some("table".to_string()),
                columns: Some(vec!["name".to_string(), "count".to_string()]),
                column_align: vec![ColumnAlignmentV1::Left, ColumnAlignmentV1::Right],
                column_labels: Vec::new(),
                row_path: None,
                unix_timestamp_columns: Vec::new(),
                display_rules: Vec::new(),
                preserve_json_document: false,
                progress_replace: false,
                display_limit: None,
                partial_rows: None,
            }),
        );

        assert_eq!(
            output.meta.key_index,
            vec!["name".to_string(), "count".to_string()]
        );
        assert_eq!(
            output.meta.column_align,
            vec![ColumnAlignment::Left, ColumnAlignment::Right]
        );

        let output = plugin_data_to_output_result(
            json!([{ "name": "alice", "count": 2, "status": "ok", "notes": "ready" }]),
            Some(&ResponseMetaV1 {
                title_field: None,
                context_not_found: false,
                detail_columns: Vec::new(),
                display_notes: Vec::new(),
                context: Default::default(),
                format_hint: Some("table".to_string()),
                columns: Some(vec![
                    "name".to_string(),
                    "count".to_string(),
                    "status".to_string(),
                    "notes".to_string(),
                ]),
                column_align: vec![
                    ColumnAlignmentV1::Default,
                    ColumnAlignmentV1::Left,
                    ColumnAlignmentV1::Center,
                    ColumnAlignmentV1::Right,
                ],
                column_labels: Vec::new(),
                row_path: None,
                unix_timestamp_columns: Vec::new(),
                display_rules: Vec::new(),
                preserve_json_document: false,
                progress_replace: false,
                display_limit: None,
                partial_rows: None,
            }),
        );

        assert_eq!(
            output.meta.column_align,
            vec![
                ColumnAlignment::Default,
                ColumnAlignment::Left,
                ColumnAlignment::Center,
                ColumnAlignment::Right,
            ]
        );

        let scalar = plugin_data_to_output_result(json!("hello"), None);
        let object = plugin_data_to_output_result(json!({ "uid": "alice", "count": 2 }), None);
        let empty_object = plugin_data_to_output_result(json!({}), None);
        let scalar_array = plugin_data_to_output_result(json!(["alice", "bob"]), None);
        let empty_array = plugin_data_to_output_result(json!([]), None);

        let scalar_rows = output_items_to_rows(&scalar.items);
        let object_rows = output_items_to_rows(&object.items);
        let scalar_array_rows = output_items_to_rows(&scalar_array.items);
        let empty_array_rows = output_items_to_rows(&empty_array.items);

        assert_eq!(scalar_rows, vec![crate::row! { "value" => "hello" }]);
        assert_eq!(
            object_rows,
            vec![crate::row! { "uid" => "alice", "count" => 2 }]
        );
        assert_eq!(
            render(
                &empty_object,
                &crate::ui::RenderRequest::new(&RenderSettings::test_plain(OutputFormat::Mreg))
            ),
            "No results.\n"
        );
        assert_eq!(
            scalar_array_rows,
            vec![
                crate::row! { "value" => "alice" },
                crate::row! { "value" => "bob" }
            ]
        );
        assert!(empty_array_rows.is_empty());
        assert_eq!(
            render(
                &empty_array,
                &crate::ui::RenderRequest::new(&RenderSettings::test_plain(OutputFormat::Table))
            ),
            "No results.\n"
        );
    }

    #[test]
    fn plugin_document_metadata_preserves_the_canonical_json_value_unit() {
        let data = json!({
            "mreg": {"name": "db01.uio.no"},
            "ldap": {"host": "db01.uio.no"}
        });
        let output = plugin_data_to_output_result(
            data.clone(),
            Some(&ResponseMetaV1 {
                context_not_found: false,
                context: Default::default(),
                unix_timestamp_columns: Vec::new(),
                display_rules: Vec::new(),
                preserve_json_document: true,
                ..ResponseMetaV1::default()
            }),
        );

        assert_eq!(
            output
                .document
                .as_ref()
                .map(|document| document.json_value()),
            Some(data.clone())
        );
    }

    #[test]
    fn plugin_row_path_renders_rows_but_keeps_canonical_json_unit() {
        let data = json!({
            "items": [
                {"name": "db01.uio.no", "provider": "vmware"},
                {"name": "api01.uio.no", "provider": "nrec"}
            ],
            "page": {"next_cursor": "cursor-2"},
            "targets": ["vmware:local", "nrec:local"]
        });
        let output = plugin_data_to_output_result(
            data.clone(),
            Some(&ResponseMetaV1 {
                context_not_found: false,
                context: Default::default(),
                columns: Some(vec!["name".to_string(), "provider".to_string()]),
                row_path: Some("items".to_string()),
                ..ResponseMetaV1::default()
            }),
        );

        let table = render(
            &output,
            &crate::ui::RenderRequest::new(&RenderSettings::test_plain(OutputFormat::Table)),
        );
        assert!(table.contains("db01.uio.no"));
        assert!(table.contains("api01.uio.no"));
        assert!(!table.contains("next_cursor"));
        assert!(!table.contains("targets"));

        let mut json_settings = RenderSettings::test_plain(OutputFormat::Json);
        json_settings.format_explicit = true;
        let rendered_json = render(&output, &crate::ui::RenderRequest::new(&json_settings));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&rendered_json)
                .expect("rendered output should be JSON"),
            data
        );
    }

    #[test]
    fn plugin_row_path_keeps_raw_fields_and_renders_display_labels_unit() {
        let output = plugin_data_to_output_result(
            json!({
                "items": [{
                    "name": "db01.uio.no",
                    "provider": {"name": "vmware"},
                    "compute": {"display": "4 CPU / 8 GiB"},
                    "error_code": null
                }]
            }),
            Some(&ResponseMetaV1 {
                context_not_found: false,
                context: Default::default(),
                columns: Some(vec![
                    "name".to_string(),
                    "provider.name".to_string(),
                    "compute.display".to_string(),
                    "error_code".to_string(),
                ]),
                column_labels: vec![
                    "NAME".to_string(),
                    "PROVIDER".to_string(),
                    "COMPUTE".to_string(),
                    "ERROR".to_string(),
                ],
                row_path: Some("items".to_string()),
                ..ResponseMetaV1::default()
            }),
        );

        assert_eq!(
            output_items_to_rows(&output.items),
            vec![crate::row! {
                "name" => "db01.uio.no",
                "provider" => json!({"name": "vmware"}),
                "compute" => json!({"display": "4 CPU / 8 GiB"}),
                "error_code" => Value::Null
            }]
        );
        let rendered = render(
            &output,
            &crate::ui::RenderRequest::new(&RenderSettings::test_plain(OutputFormat::Table)),
        );
        assert!(rendered.contains("NAME"));
        assert!(rendered.contains("PROVIDER"));
        assert!(rendered.contains("COMPUTE"));
        assert!(!rendered.contains("ERROR"));
        assert!(!rendered.contains("provider.name"));
    }

    #[test]
    fn plugin_document_projects_a_curated_record_but_keeps_canonical_json_unit() {
        let data = json!({
            "task_id": 1855,
            "action": "reboot",
            "target": {"display": "db02.uio.no"},
            "status": {"name": "waiting_approval", "code": 301},
            "request": {"force": false}
        });
        let output = plugin_data_to_output_result(
            data.clone(),
            Some(&ResponseMetaV1 {
                context_not_found: false,
                context: Default::default(),
                columns: Some(vec![
                    "task_id".to_string(),
                    "action".to_string(),
                    "target.display".to_string(),
                    "status.name".to_string(),
                    "approval.progress".to_string(),
                ]),
                column_labels: vec![
                    "Task".to_string(),
                    "Action".to_string(),
                    "Target".to_string(),
                    "Status".to_string(),
                    "Approval".to_string(),
                ],
                unix_timestamp_columns: Vec::new(),
                display_rules: Vec::new(),
                preserve_json_document: true,
                ..ResponseMetaV1::default()
            }),
        );

        assert_eq!(
            output_items_to_rows(&output.items),
            vec![data.as_object().unwrap().clone()]
        );
        assert_eq!(
            output
                .document
                .as_ref()
                .map(|document| document.json_value()),
            Some(data.clone())
        );
        let rendered = render(
            &output,
            &crate::ui::RenderRequest::new(&RenderSettings::test_plain(OutputFormat::Mreg)),
        );
        assert!(rendered.contains("Task:"));
        assert!(rendered.contains("1855"));
        assert!(rendered.contains("Target:"));
        assert!(rendered.contains("db02.uio.no"));
        assert!(!rendered.contains("Approval:"));
        assert!(!rendered.contains("task_id:"));
        assert!(!rendered.contains("force"));
    }

    #[test]
    fn plugin_row_path_dsl_starts_from_canonical_rows_without_page_metadata_unit() {
        let output = plugin_data_to_output_result(
            json!({
                "items": [{"name": "db01.uio.no"}],
                "page": {"next_cursor": "cursor-2"}
            }),
            Some(&ResponseMetaV1 {
                context_not_found: false,
                context: Default::default(),
                row_path: Some("items".to_string()),
                ..ResponseMetaV1::default()
            }),
        );

        let projected = apply_output_pipeline(output, &["P name".to_string()])
            .expect("pipeline should see canonical collection rows");
        assert_eq!(
            output_items_to_rows(&projected.items),
            vec![crate::row! {"name" => "db01.uio.no"}]
        );

        assert_eq!(
            projected
                .document
                .as_ref()
                .map(|document| document.json_value()),
            None
        );
    }

    #[test]
    fn output_row_helpers_round_trip_and_flatten_groups_unit() {
        let rows = vec![
            crate::row! { "uid" => "alice", "count" => 2 },
            crate::row! { "uid" => "bob", "count" => 3 },
        ];

        let output = rows_to_output_result(rows.clone());

        assert_eq!(output_items_to_rows(&output.items), rows);
        assert_eq!(
            output.meta.key_index,
            vec!["uid".to_string(), "count".to_string()]
        );

        let output = OutputResult {
            items: OutputItems::Groups(vec![
                Group {
                    groups: crate::row! { "team" => "ops" },
                    aggregates: crate::row! { "count" => 2 },
                    rows: vec![
                        crate::row! { "user" => "alice" },
                        crate::row! { "user" => "bob" },
                    ],
                },
                Group {
                    groups: crate::row! { "team" => "infra" },
                    aggregates: crate::row! { "count" => 0 },
                    rows: Vec::new(),
                },
            ]),
            document: None,
            meta: OutputMeta {
                title_field: None,
                display_notes: Vec::new(),
                context: Default::default(),
                key_index: vec!["team".to_string(), "count".to_string(), "user".to_string()],
                unix_timestamp_columns: Vec::new(),
                display_rules: Vec::new(),
                display_columns: None,
                display_column_labels: None,
                column_align: Vec::new(),
                wants_copy: false,
                wants_page: false,
                wants_editor: false,
                save_to: None,
                grouped: true,
                document_rows: false,
                document_row_roles: Vec::new(),
                document_entry_gap: None,
                document_literal_commands: Vec::new(),
                document_command_prefixes: false,
                document_long_help: false,
                render_recommendation: None,
                display_limit: None,
            },
        };

        let rows = output_items_to_rows(&output.items);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["team"], Value::String("ops".to_string()));
        assert_eq!(rows[0]["count"], Value::from(2));
        assert_eq!(rows[0]["user"], Value::String("alice".to_string()));
        assert_eq!(rows[1]["user"], Value::String("bob".to_string()));
        assert_eq!(rows[2]["team"], Value::String("infra".to_string()));
        assert_eq!(rows[2]["count"], Value::from(0));
        assert_eq!(rows[2].get("user"), None);
    }
}
