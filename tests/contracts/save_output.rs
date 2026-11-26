use crate::process_support::osp_command;
use crate::temp_support::make_temp_dir;
use std::os::unix::fs::PermissionsExt;

#[test]
fn save_sink_writes_a_new_private_file_and_is_not_replayed_by_last() {
    let home = make_temp_dir("osp-save");
    let saved = home.path().join("themes.txt");
    let path = saved.display().to_string();

    let first = osp_command(home.path())
        .args([
            "theme", "list", "|", "P", "id", "|", "L", "2", "|", "SAVE", &path,
        ])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(first.stdout).unwrap();
    let text = std::fs::read_to_string(&saved).unwrap();
    assert_eq!(
        std::fs::metadata(&saved).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        text.contains("catppuccin") && text.contains("dracula"),
        "{text}"
    );
    assert!(
        stdout.contains("catppuccin"),
        "output still prints: {stdout}"
    );
    assert!(
        String::from_utf8(first.stderr)
            .unwrap()
            .contains("Saved 2 rows to"),
        "save is confirmed"
    );

    let again = osp_command(home.path())
        .args(["theme", "list", "|", "SAVE", &path])
        .assert()
        .failure()
        .get_output()
        .clone();
    assert!(
        String::from_utf8(again.stderr)
            .unwrap()
            .contains("exists; choose another name"),
        "an existing file is refused"
    );
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), text);

    let replayed = home.path().join("replayed.txt");
    let output = osp_command(home.path())
        .write_stdin(format!(
            "theme list | P id | L 1\n| SAVE '{}'\nlast\nexit\n",
            replayed.display()
        ))
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        std::fs::read_to_string(&replayed)
            .unwrap()
            .contains("catppuccin")
    );
    assert_eq!(stderr.matches("Saved 1 row to").count(), 1, "{stderr}");
    assert!(
        !stderr.contains("exists"),
        "last must not save again: {stderr}"
    );
}
