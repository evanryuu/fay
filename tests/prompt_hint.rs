use fay::{shell_env::INHERITED_PATH, storage::store::Store, tracker::TrackerKind};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn executable(path: &std::path::Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_prompt_hint_answers_at_once_inside_an_agent_even_when_the_login_shell_is_slow() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let bin = temp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    executable(&bin.join("meegle"), "#!/bin/sh\n");
    let slow_shell = temp.path().join("slow-shell");
    executable(&slow_shell, "#!/bin/sh\nsleep 20\n");
    Store::open(&data)
        .unwrap()
        .set_tracker_site(TrackerKind::Meegle, Some("https://meegle.example.com"))
        .unwrap();

    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fay"))
        .args(["--prompt-hint", data.to_str().unwrap(), "some-task"])
        .env("HOME", temp.path())
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", &slow_shell)
        .env(INHERITED_PATH, &bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(r#"{"prompt":"修一下登录页"}"#.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "Claude Code 的 hook 上限是 5 秒，这次用了 {:?}",
        started.elapsed()
    );
    assert!(
        stdout.contains("fay_conversation"),
        "Agent 传下来的 PATH 里有 meegle，应该照常提醒决定需求单：{stdout}"
    );
}
