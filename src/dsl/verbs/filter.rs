#[cfg(test)]
use crate::core::output_model::Group;
use crate::core::row::Row;
use anyhow::{Result, anyhow};
use regex::Regex;
use serde_json::Value;

use crate::dsl::{
    eval::{
        matchers::{contains_case_insensitive, eq_case_insensitive, render_value},
        numeric::{integer_value, parse_integer},
        resolve::{is_truthy, resolve_values},
    },
    parse::key_spec::{ExactMode, KeySpec},
    verbs::common::parse_stage_words,
};

use super::selector;

#[derive(Debug, Clone)]
pub(crate) struct FilterPlan {
    parsed: ParsedFilterSpec,
}

impl FilterPlan {
    pub(crate) fn matches(&self, row: &Row) -> bool {
        self.matches_values(self.values(row).into_iter())
    }

    fn values(&self, row: &Row) -> Vec<Value> {
        let key = &self.parsed.column.key_spec;
        resolve_values(row, &key.token, key.exact)
    }

    fn matches_group(&self, group: &crate::core::output_model::Group) -> bool {
        let mut header = crate::core::output_model::group_header_row(group);
        if let Some(value) = header.remove(self.parsed.column.token()) {
            return self.matches_values(std::iter::once(value));
        }
        let values = self.values(&header);
        if !values.is_empty() {
            return self.matches_values(values.into_iter());
        }

        // Negate once over the group. A teammate with another uid must not
        // make a group containing Ada pass `F uid!=ada`.
        self.matches_values(group.rows.iter().flat_map(|row| self.values(row)))
    }

    fn matches_values(&self, mut values: impl Iterator<Item = Value>) -> bool {
        let spec = &self.parsed;
        if spec.existence_check {
            return values.any(|value| is_truthy(&value)) != spec.column.key_spec.negated;
        }
        let Some(rhs) = &spec.value else {
            return false;
        };
        values.any(|value| matches_value(&value, spec.operator, rhs)) != spec.negated
    }
}

pub(crate) fn compile(spec: &str) -> Result<FilterPlan> {
    Ok(FilterPlan {
        parsed: parse_filter_spec(spec)?,
    })
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
/// Filters flat rows according to the predicate in `spec`.
pub fn apply(rows: Vec<Row>, spec: &str) -> Result<Vec<Row>> {
    let plan = compile(spec)?;
    apply_with_plan(rows, &plan)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
/// Filters grouped output according to `spec`.
///
/// Headers and aggregates take precedence over matching member fields.
pub fn apply_groups(groups: Vec<Group>, spec: &str) -> Result<Vec<Group>> {
    let plan = compile(spec)?;
    apply_groups_with_plan(groups, &plan)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn apply_with_plan(rows: Vec<Row>, plan: &FilterPlan) -> Result<Vec<Row>> {
    let mut out = Vec::new();

    for row in rows {
        if plan.matches(&row) {
            out.push(row);
        }
    }

    Ok(out)
}

pub(crate) fn apply_set(
    mut set: crate::dsl::model::RowSet,
    plan: &FilterPlan,
) -> Result<crate::dsl::model::RowSet> {
    if set.grouped {
        set.partitions.retain(|group| plan.matches_group(group));
    } else {
        for partition in &mut set.partitions {
            partition.rows.retain(|row| plan.matches(row));
        }
    }
    Ok(set)
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
pub(crate) fn apply_groups_with_plan(groups: Vec<Group>, plan: &FilterPlan) -> Result<Vec<Group>> {
    Ok(apply_set(
        crate::dsl::model::RowSet {
            partitions: groups,
            grouped: true,
        },
        plan,
    )?
    .partitions)
}

#[derive(Debug, Clone)]
struct ParsedFilterSpec {
    column: selector::CompiledSelector,
    operator: Operator,
    value: Option<ComparisonValue>,
    negated: bool,
    existence_check: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    Regex,
}

#[derive(Debug, Clone)]
struct ComparisonValue {
    text: String,
    exact: bool,
    strict: bool,
    negated: bool,
    regex: Option<Regex>,
}

fn parse_filter_spec(spec: &str) -> Result<ParsedFilterSpec> {
    let words = parse_stage_words(spec)?;

    if words.is_empty() {
        return Err(anyhow!("F requires a predicate"));
    }

    let column = selector::CompiledSelector::from_key_spec(KeySpec::parse(&words[0]));
    let mut index = 1usize;

    let mut operator = Operator::Eq;
    let mut rhs_token: Option<String> = None;
    let mut value = ComparisonValue {
        text: String::new(),
        exact: false,
        strict: false,
        negated: false,
        regex: None,
    };

    if let Some(token) = words.get(index) {
        if let Some(parsed_op) = parse_operator_token(token) {
            operator = parsed_op;
            index += 1;
            let rhs = words
                .get(index)
                .ok_or_else(|| anyhow!("F: missing value after operator"))?;
            rhs_token = Some(rhs.to_string());
            let rhs_spec = KeySpec::parse(rhs);
            value = ComparisonValue {
                text: rhs_spec.token,
                exact: matches!(parsed_op, Operator::Eq | Operator::Ne),
                strict: token == "==" || rhs_spec.exact == ExactMode::CaseSensitive,
                negated: rhs_spec.negated,
                regex: None,
            };
        } else {
            rhs_token = Some(token.to_string());
            let rhs_spec = KeySpec::parse(token);
            value = ComparisonValue {
                text: rhs_spec.token,
                exact: rhs_spec.exact != ExactMode::None,
                strict: rhs_spec.exact == ExactMode::CaseSensitive,
                negated: rhs_spec.negated,
                regex: None,
            };
        }
        index += 1;
    }

    // A date and clock separated by whitespace are one timestamp operand.
    // Consume both explicitly rather than silently treating it as midnight.
    if index + 1 == words.len() && parse_date(&value.text).is_some() {
        let timestamp = format!("{} {}", value.text, words[index]);
        if words[index].contains(':') {
            value.text = timestamp;
            index += 1;
        }
    }
    if index < words.len() {
        return Err(anyhow!(
            "F: unexpected trailing predicate text; chain predicates with `| F ...`"
        ));
    }

    if matches!(
        operator,
        Operator::Gt | Operator::Ge | Operator::Lt | Operator::Le
    ) && value.text.get(..10).and_then(parse_date).is_some()
        && parse_timestamp(&value.text, false).is_none()
    {
        return Err(anyhow!(
            "F: invalid or ambiguous local timestamp; specify an RFC3339 time with Z or an explicit UTC offset"
        ));
    }

    if matches!(
        operator,
        Operator::Gt | Operator::Ge | Operator::Lt | Operator::Le
    ) && (value.text == "now" || value.text.starts_with("now-"))
    {
        let now = chrono::Utc::now();
        let seconds = if value.text == "now" {
            0
        } else {
            let duration = &value.text[4..];
            let split = duration.len().saturating_sub(1);
            let amount = duration
                .get(..split)
                .ok_or_else(|| anyhow!("F: invalid relative time"))?;
            let unit = &duration[split..];
            let multiplier = match unit {
                "s" => 1,
                "m" => 60,
                "h" => 3600,
                "d" => 86400,
                _ => {
                    return Err(anyhow!(
                        "F: relative time requires now-N followed by s, m, h, or d"
                    ));
                }
            };
            amount
                .chars()
                .all(|ch| ch.is_ascii_digit())
                .then(|| amount.parse::<i64>().ok())
                .flatten()
                .and_then(|amount| amount.checked_mul(multiplier))
                .ok_or_else(|| anyhow!("F: relative time duration is invalid or out of range"))?
        };
        value.text = chrono::Duration::try_seconds(seconds)
            .and_then(|duration| now.checked_sub_signed(duration))
            .ok_or_else(|| anyhow!("F: relative time is out of range"))?
            .to_rfc3339();
    }

    let original_operator = operator;
    if matches!(operator, Operator::Ne) {
        operator = Operator::Eq;
        value.exact = true;
    }

    let negated =
        column.key_spec.negated || matches!(original_operator, Operator::Ne) || value.negated;
    if matches!(operator, Operator::Regex) {
        value.regex =
            Some(Regex::new(&value.text).map_err(|err| anyhow!("F: invalid regex: {err}"))?);
    }

    let existence_check = column.key_spec.existence || rhs_token.is_none();

    Ok(ParsedFilterSpec {
        column,
        operator,
        value: rhs_token.map(|_| value),
        negated,
        existence_check,
    })
}

fn parse_operator_token(token: &str) -> Option<Operator> {
    match token {
        "=" | "==" => Some(Operator::Eq),
        "!=" => Some(Operator::Ne),
        ">" => Some(Operator::Gt),
        ">=" => Some(Operator::Ge),
        "<" => Some(Operator::Lt),
        "<=" => Some(Operator::Le),
        "~" => Some(Operator::Regex),
        _ => None,
    }
}

fn matches_value(value: &serde_json::Value, operator: Operator, rhs: &ComparisonValue) -> bool {
    if let serde_json::Value::Array(items) = value {
        return items.iter().any(|item| matches_scalar(item, operator, rhs));
    }

    matches_scalar(value, operator, rhs)
}

fn matches_scalar(value: &serde_json::Value, operator: Operator, rhs: &ComparisonValue) -> bool {
    match operator {
        Operator::Gt | Operator::Ge | Operator::Lt | Operator::Le => {
            compare_numbers(value, &rhs.text, operator)
        }
        Operator::Regex => rhs
            .regex
            .as_ref()
            .is_some_and(|regex| regex.is_match(&render_value(value))),
        Operator::Eq | Operator::Ne => compare_text_or_bool(value, rhs),
    }
}

fn compare_numbers(left: &serde_json::Value, rhs: &str, operator: Operator) -> bool {
    let ordering = integer_value(left)
        .zip(parse_integer(rhs))
        .map(|(left, right)| left.cmp(&right))
        .or_else(|| value_to_f64(left)?.partial_cmp(&rhs.parse::<f64>().ok()?))
        .or_else(|| {
            Some(value_to_timestamp(left)?.cmp(&parse_timestamp(rhs, operator == Operator::Le)?))
        });

    ordering.is_some_and(|ordering| match operator {
        Operator::Gt => ordering.is_gt(),
        Operator::Ge => ordering.is_ge(),
        Operator::Lt => ordering.is_lt(),
        Operator::Le => ordering.is_le(),
        _ => false,
    })
}

fn compare_text_or_bool(left: &serde_json::Value, rhs: &ComparisonValue) -> bool {
    let left_rendered = render_value(left);

    if rhs.strict {
        if rhs.exact {
            return left_rendered == rhs.text;
        }
        return left_rendered.contains(&rhs.text);
    }

    if let serde_json::Value::Bool(flag) = left {
        if eq_case_insensitive(&rhs.text, "true") {
            return *flag;
        }
        if eq_case_insensitive(&rhs.text, "false") {
            return !*flag;
        }
    }

    if rhs.exact {
        eq_case_insensitive(&left_rendered, &rhs.text)
    } else {
        contains_case_insensitive(&left_rendered, &rhs.text)
    }
}

fn value_to_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.parse::<f64>().ok(),
        _ => None,
    }
}

fn value_to_timestamp(value: &serde_json::Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    match value {
        serde_json::Value::String(text) => parse_timestamp(text, false),
        serde_json::Value::Number(number) => {
            chrono::DateTime::from_timestamp(number.as_i64()?, 0).map(|time| time.fixed_offset())
        }
        _ => None,
    }
}

pub(crate) fn parse_timestamp(
    input: &str,
    end_of_day: bool,
) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
    let text = input.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time);
    }
    let naive = [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .or_else(|| {
        let date = parse_date(text)?;
        if end_of_day {
            date.and_hms_nano_opt(23, 59, 59, 999_999_999)
        } else {
            date.and_hms_opt(0, 0, 0)
        }
    })?;
    Local
        .from_local_datetime(&naive)
        .single()
        .map(|time| time.fixed_offset())
}

fn parse_date(input: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(input, "%Y-%m-%d").ok()
}

#[cfg(test)]
#[cfg_attr(coverage_nightly, coverage(off))]
mod tests {
    use crate::core::output_model::Group;
    use serde_json::json;

    use super::{apply, apply_groups, parse_filter_spec, parse_timestamp};

    #[test]
    fn filters_on_equals_predicate() {
        let rows = vec![
            json!({"uid": "oistes"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"uid": "andreasd"})
                .as_object()
                .cloned()
                .expect("object"),
        ];

        let output = apply(rows, "uid=oistes").expect("filter should work");
        assert_eq!(output.len(), 1);
    }

    #[test]
    fn supports_spaced_contains_syntax() {
        let rows = vec![
            json!({"status": "active"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"status": "inactive"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"status": "pending"})
                .as_object()
                .cloned()
                .expect("object"),
        ];

        let output = apply(rows, "status active").expect("filter should work");
        assert_eq!(output.len(), 2);
    }

    #[test]
    fn invalid_regex_fails_at_parse_time() {
        let rows = vec![
            json!({"status": "active"})
                .as_object()
                .cloned()
                .expect("object"),
        ];

        let error = apply(rows, "status ~ [unterminated").expect_err("regex should fail");
        assert!(
            error.to_string().contains("invalid regex"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn supports_existence_checks() {
        let rows = vec![
            json!({"name": "a", "val": null})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"name": "b", "val": "x"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"name": "c"}).as_object().cloned().expect("object"),
        ];

        let output = apply(rows, "?val").expect("filter should work");
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].get("name").and_then(|v| v.as_str()), Some("b"));
    }

    #[test]
    fn supports_negated_missing_keys() {
        let rows = vec![
            json!({"name": "a", "val": 1})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"name": "b"}).as_object().cloned().expect("object"),
        ];

        let output = apply(rows, "!val=1").expect("filter should work");
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].get("name").and_then(|v| v.as_str()), Some("b"));
    }

    #[test]
    fn parses_timestamps_for_ordered_comparison() {
        assert_eq!(
            parse_timestamp("2026-02-13", false),
            parse_timestamp("2026-02-13 00:00:00", false)
        );
        assert!(
            parse_timestamp("2026-02-13T20:00:00+00:00", false)
                > parse_timestamp("2026-02-13 00:00:00", false)
        );
    }

    #[test]
    fn group_selection_retains_teammates_of_matching_rows() {
        let groups = vec![Group {
            groups: json!({"team": "ops"}).as_object().cloned().expect("object"),
            aggregates: serde_json::Map::new(),
            rows: vec![
                json!({"uid": "alice", "score": 9})
                    .as_object()
                    .cloned()
                    .expect("object"),
                json!({"uid": "bob", "score": 15})
                    .as_object()
                    .cloned()
                    .expect("object"),
            ],
        }];

        let output = apply_groups(groups.clone(), "score >= 10").expect("group filter should work");
        assert_eq!(output, groups);
    }

    #[test]
    fn supports_numeric_timestamp_and_missing_negated_comparisons() {
        let rows = vec![
            json!({"uid": "alice", "score": 10, "created": "2024-01-01T12:00:00Z"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"uid": "bob", "score": 2, "created": "2023-01-01T12:00:00Z"})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"uid": "carol"})
                .as_object()
                .cloned()
                .expect("object"),
        ];

        let numeric = apply(rows.clone(), "score >= 10").expect("numeric comparison should work");
        assert_eq!(numeric.len(), 1);
        assert_eq!(numeric[0].get("uid"), Some(&json!("alice")));

        let timestamp =
            apply(rows.clone(), "created > 2023-12-31T23:59:59Z").expect("time comparison");
        assert_eq!(timestamp.len(), 1);
        assert_eq!(timestamp[0].get("uid"), Some(&json!("alice")));

        let negated_missing = apply(rows, "score != 2").expect("negated missing should work");
        assert_eq!(negated_missing.len(), 2);
        assert!(
            negated_missing
                .iter()
                .any(|row| row.get("uid") == Some(&json!("alice")))
        );
        assert!(
            negated_missing
                .iter()
                .any(|row| row.get("uid") == Some(&json!("carol")))
        );
    }

    #[test]
    fn supports_array_regex_and_boolean_matches() {
        let rows = vec![
            json!({"uid": "alice", "tags": ["dev", "ops"], "enabled": true})
                .as_object()
                .cloned()
                .expect("object"),
            json!({"uid": "bob", "tags": ["sales"], "enabled": false})
                .as_object()
                .cloned()
                .expect("object"),
        ];

        let array_match = apply(rows.clone(), "tags ops").expect("array contains should work");
        assert_eq!(array_match.len(), 1);
        assert_eq!(array_match[0].get("uid"), Some(&json!("alice")));

        let regex = apply(rows.clone(), "uid ~ ^a").expect("regex match should work");
        assert_eq!(regex.len(), 1);
        assert_eq!(regex[0].get("uid"), Some(&json!("alice")));

        let boolean = apply(rows, "enabled false").expect("bool compare should work");
        assert_eq!(boolean.len(), 1);
        assert_eq!(boolean[0].get("uid"), Some(&json!("bob")));
    }

    #[test]
    fn parse_treats_prefixed_path_filters_as_structural_selectors() {
        let parsed =
            parse_filter_spec("!sections[0].entries[0].name").expect("filter should parse");

        assert!(parsed.column.is_structural());
    }
}
