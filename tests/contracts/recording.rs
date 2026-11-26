use crate::process_support::{osp_command, write_config, write_executable_script};
use crate::temp_support::make_temp_dir;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;

#[test]
fn recording_persists_private_redacted_command_groups_across_source_execution() {
    let home = make_temp_dir("osp-recording");
    let plugins = home.path().join("plugins");
    std::fs::create_dir(&plugins).unwrap();
    write_executable_script(
        &plugins.join("osp-record-probe"),
        r#"#!/bin/sh
case "$*" in
  --osp-describe) echo '{"name":"record-probe","about":"Recording fixture","args":[],"flags":{},"subcommands":[],"output":"json"}' ;;
  '') echo '{"protocol_version":1,"ok":true,"data":{"name":"fixture","token":"response-secret","mirror":"response-secret"},"error":null}' ;;
  *) exit 91 ;;
esac
"#,
    );
    write_config(
        home.path(),
        "[default]\nextensions.record.password = 'config-secret'\n",
    );
    let source = home.path().join("batch.osp");
    std::fs::write(
        &source,
        "theme list --json | nord | P id,name\nrecord-probe --json\n",
    )
    .unwrap();
    let recording = home.path().join("session.jsonl");
    let input = format!(
        "recording start '{}'\nrecording status\nsource '{}'\nconfig get extensions.record.password --show-secrets\n theme list\nrecording stop\nrecording status\ntheme list\nexit\n",
        recording.display(),
        source.display()
    );
    let output = osp_command(home.path())
        .env("OSP_PLUGIN_PATH", &plugins)
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(&format!("Saved recording to {}.", recording.display())),
        "{stdout}"
    );
    assert!(stdout.contains("Recording is not active."), "{stdout}");
    assert_eq!(
        std::fs::metadata(&recording).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let transcript = std::fs::read_to_string(&recording).unwrap();
    let events: Vec<Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let commands: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "command")
        .map(|event| event["line"].clone())
        .collect();
    assert_eq!(
        commands,
        vec![json!(format!("source '{}'", source.display()))]
    );
    let rendered: Vec<Value> = events
        .iter()
        .filter(|event| event["event"] == "output" && event["stream"] == "stdout")
        .filter_map(|event| serde_json::from_str(event["text"].as_str().unwrap()).ok())
        .collect();
    assert!(
        rendered.contains(&json!([{"id":"nord","name":"Nord"}])),
        "{transcript}"
    );
    assert!(
        rendered.contains(&json!([{"name":"fixture","token":"[redacted]","mirror":"[redacted]"}])),
        "{transcript}"
    );
    assert!(!transcript.contains("response-secret"), "{transcript}");
    assert!(!transcript.contains("config-secret"), "{transcript}");
}

#[test]
fn recording_without_a_file_goes_to_private_state_and_exit_says_where() {
    let home = make_temp_dir("osp-recording-default");
    let output = osp_command(home.path())
        .write_stdin("recording start\ntheme list | P id | L 1\nexit\n")
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let dir = home.path().join(".local/state/osp/recordings");
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [file] = files.as_slice() else {
        panic!("one recording expected: {files:?}");
    };
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        stdout.contains(&format!("Saved recording to {}.", file.display())),
        "{stdout}"
    );
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .contains("theme list | P id | L 1")
    );
}

#[test]
fn recording_export_writes_private_text_and_markdown_transcripts() {
    let home = make_temp_dir("osp-recording-export");
    let recording = home.path().join("session.jsonl");
    let input = format!(
        "recording start '{file}'\ntheme list | P id | L 1\nrecording stop\nrecording export '{file}'\nrecording export '{file}' --format md\nrecording export '{file}'\nexit\n",
        file = recording.display()
    );
    let output = osp_command(home.path())
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let text = recording.with_extension("txt");
    let markdown = recording.with_extension("md");
    assert!(
        stdout.contains(&format!("Exported 1 command to {}.", text.display())),
        "{stdout}"
    );
    assert!(stderr.contains("exists; choose another name"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(&text).unwrap(),
        "> theme list | P id | L 1\nid: catppuccin\n"
    );
    assert_eq!(
        std::fs::read_to_string(&markdown).unwrap(),
        "`theme list | P id | L 1`\n\n```\nid: catppuccin\n```\n"
    );
    for file in [&text, &markdown] {
        assert_eq!(
            std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn recording_started_or_stopped_inside_a_sourced_file_keeps_the_lines_it_covered() {
    let home = make_temp_dir("osp-recording-sourced");
    let recording = home.path().join("sourced.jsonl");
    let start = home.path().join("start.osp");
    std::fs::write(
        &start,
        format!(
            "recording start '{}'\ntheme list --json | nord | P id\n",
            recording.display()
        ),
    )
    .unwrap();
    let stop = home.path().join("stop.osp");
    std::fs::write(
        &stop,
        "theme list --json | nord | P name\nrecording stop\ntheme list --json | nord | P id,name\n",
    )
    .unwrap();
    osp_command(home.path())
        .write_stdin(format!(
            "source '{}'\nsource '{}'\nexit\n",
            start.display(),
            stop.display()
        ))
        .assert()
        .success();
    let events: Vec<Value> = std::fs::read_to_string(&recording)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let commands: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "command")
        .map(|event| event["line"].clone())
        .collect();
    assert_eq!(
        commands,
        vec![
            json!("theme list --json | nord | P id"),
            json!(format!("source '{}'", stop.display())),
        ]
    );
    let rendered: Vec<Value> = events
        .iter()
        .filter(|event| event["event"] == "output" && event["stream"] == "stdout")
        .filter_map(|event| serde_json::from_str(event["text"].as_str().unwrap()).ok())
        .collect();
    assert_eq!(
        rendered,
        vec![json!([{"id":"nord"}]), json!([{"name":"Nord"}])]
    );
}
