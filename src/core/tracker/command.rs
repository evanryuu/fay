//! Process execution for tracker CLIs, behind a trait so tracker logic is testable without real accounts.
use crate::agent::executable;
use anyhow::{Context, Result, bail};
use std::{
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub trait Runner: Send + Sync {
    /// Runs `program args…` and returns stdout. A non-zero exit is an error carrying stderr.
    fn run(&self, program: &Path, args: &[String]) -> Result<String>;
}

pub struct SystemRunner {
    timeout: Duration,
}

impl Default for SystemRunner {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(60),
        }
    }
}

impl Runner for SystemRunner {
    fn run(&self, program: &Path, args: &[String]) -> Result<String> {
        let deadline = Instant::now() + self.timeout;
        let mut child = Command::new(program)
            .args(args)
            .env("PATH", search_path(program))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Own process group: a Node CLI may spawn helpers, and a timeout must stop them too.
            .process_group(0)
            .spawn()
            .with_context(|| format!("无法启动 {}", program.display()))?;
        // Pipes are drained on threads so a chatty CLI cannot block on a full buffer while we poll.
        let (sender, receiver) = mpsc::channel();
        for (stream, pipe) in [
            (
                Stream::Out,
                child
                    .stdout
                    .take()
                    .map(|p| Box::new(p) as Box<dyn Read + Send>),
            ),
            (
                Stream::Err,
                child
                    .stderr
                    .take()
                    .map(|p| Box::new(p) as Box<dyn Read + Send>),
            ),
        ] {
            let mut pipe = pipe.context("无法读取子进程输出")?;
            let sender = sender.clone();
            std::thread::spawn(move || {
                let mut text = String::new();
                let _ = sender.send((stream, pipe.read_to_string(&mut text).map(|_| text)));
            });
        }
        let timed_out = || {
            format!(
                "{} 超过 {} 秒没有返回",
                program.display(),
                self.timeout.as_secs()
            )
        };
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() > deadline => {
                    kill_group(&mut child);
                    bail!(timed_out());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => {
                    kill_group(&mut child);
                    return Err(error).context("无法获取子进程状态");
                }
            }
        };
        // A helper that inherited the pipes can keep them open after the CLI exits; bound that wait too.
        let (mut out, mut err) = (String::new(), String::new());
        for _ in 0..2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining) {
                Ok((Stream::Out, text)) => out = text.context("读取标准输出失败")?,
                Ok((Stream::Err, text)) => err = text.context("读取错误输出失败")?,
                Err(_) => {
                    kill_group(&mut child);
                    bail!(timed_out());
                }
            }
        }
        if !status.success() {
            let detail = if err.trim().is_empty() { &out } else { &err };
            bail!(
                "{} 执行失败（{}）：{}",
                program.display(),
                status,
                detail.trim().chars().take(2000).collect::<String>()
            );
        }
        Ok(out)
    }
}

#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

fn kill_group(child: &mut Child) {
    // The child leads its own group (process_group(0)), so -pid addresses the whole tree.
    if let Ok(pid) = i32::try_from(child.id()) {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.wait();
}

/// GUI launches get a short PATH; Node-based CLIs also need `node` from their own directory.
fn search_path(program: &Path) -> std::ffi::OsString {
    let mut dirs = vec![
        program
            .parent()
            .unwrap_or(Path::new("/usr/bin"))
            .to_path_buf(),
    ];
    dirs.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    std::env::join_paths(dirs).unwrap_or_default()
}

/// Finds a CLI the way a login shell would, including nvm installs that GUI apps never see on PATH.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    candidate_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| executable(path))
}

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.extend([
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
        ]);
        dirs.extend(nvm_bins(&home.join(".nvm/versions/node")));
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs
}

/// Newest Node version first, so the CLI matches what a fresh shell with `nvm use default` most likely runs.
fn nvm_bins(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let numbers = name
                .trim_start_matches('v')
                .split('.')
                .map(|part| part.parse().ok())
                .collect::<Option<Vec<u64>>>()?;
            Some((numbers, entry.path().join("bin")))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().map(|(_, bin)| bin).collect()
}

#[cfg(test)]
pub(crate) mod fake {
    use super::Runner;
    use anyhow::{Result, anyhow};
    use std::{path::Path, sync::Mutex};

    /// Answers the first script whose every needle appears in the arguments; records all calls.
    #[derive(Default)]
    pub struct ScriptedRunner {
        scripts: Vec<(Vec<String>, Result<String, String>)>,
        pub calls: Mutex<Vec<Vec<String>>>,
    }

    impl ScriptedRunner {
        pub fn on(mut self, needles: &[&str], stdout: &str) -> Self {
            self.scripts.push((
                needles.iter().map(|s| s.to_string()).collect(),
                Ok(stdout.to_string()),
            ));
            self
        }
        pub fn fail(mut self, needles: &[&str], message: &str) -> Self {
            self.scripts.push((
                needles.iter().map(|s| s.to_string()).collect(),
                Err(message.to_string()),
            ));
            self
        }
        pub fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Runner for ScriptedRunner {
        fn run(&self, _program: &Path, args: &[String]) -> Result<String> {
            self.calls.lock().unwrap().push(args.to_vec());
            let matched = self.scripts.iter().find(|(needles, _)| {
                needles
                    .iter()
                    .all(|needle| args.iter().any(|arg| arg == needle))
            });
            match matched {
                Some((_, Ok(out))) => Ok(out.clone()),
                Some((_, Err(message))) => Err(anyhow!(message.clone())),
                None => Err(anyhow!("unscripted call: {args:?}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvm_versions_sort_newest_first() {
        let root = std::env::temp_dir().join(format!("fay-nvm-{}", uuid::Uuid::new_v4()));
        for version in ["v18.20.8", "v22.9.0", "v22.21.1", "not-a-version"] {
            std::fs::create_dir_all(root.join(version).join("bin")).unwrap();
        }
        let bins = nvm_bins(&root);
        assert_eq!(bins.len(), 3);
        assert!(bins[0].ends_with("v22.21.1/bin"));
        assert!(bins[1].ends_with("v22.9.0/bin"));
        assert!(bins[2].ends_with("v18.20.8/bin"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn system_runner_returns_stdout_and_reports_failures() {
        let runner = SystemRunner::default();
        let echo = Path::new("/bin/echo");
        assert_eq!(runner.run(echo, &["hi".into()]).unwrap(), "hi\n");
        let error = runner
            .run(
                Path::new("/bin/sh"),
                &["-c".into(), "echo boom >&2; exit 3".into()],
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("boom"), "{error}");
    }

    #[test]
    fn timeout_also_stops_grandchildren() {
        let runner = SystemRunner {
            timeout: Duration::from_millis(300),
        };
        let marker = std::env::temp_dir().join(format!("fay-grandchild-{}", uuid::Uuid::new_v4()));
        // The grandchild would create the marker after 1s if the timeout left it running.
        let script = format!("(sleep 1; touch {}) & sleep 5", marker.display());
        let started = Instant::now();
        let error = runner
            .run(Path::new("/bin/sh"), &["-c".into(), script])
            .unwrap_err()
            .to_string();
        assert!(error.contains("没有返回"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!marker.exists(), "the grandchild survived the timeout");
    }

    #[test]
    fn a_helper_holding_the_pipe_open_cannot_outlive_the_deadline() {
        let runner = SystemRunner {
            timeout: Duration::from_millis(300),
        };
        let started = Instant::now();
        let error = runner
            .run(
                Path::new("/bin/sh"),
                &["-c".into(), "sleep 5 & echo done".into()],
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("没有返回"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn system_runner_times_out() {
        let runner = SystemRunner {
            timeout: Duration::from_millis(100),
        };
        let error = runner
            .run(Path::new("/bin/sleep"), &["5".into()])
            .unwrap_err()
            .to_string();
        assert!(error.contains("没有返回"), "{error}");
    }
}
