//! Cross-platform process timeouts, sandbox directories, and snapshot copying for `verify`.

use crate::{checked, domain::mutate::MutationOutcome, Path, PathBuf, Process, Report};
use std::{
    fs,
    io::{self, Read},
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) struct TimedOutput {
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

impl TimedOutput {
    pub fn success(&self) -> bool {
        !self.timed_out && self.status.is_some_and(|s| s.success())
    }

    pub fn code(&self) -> Option<i32> {
        self.status.and_then(|s| s.code())
    }

    pub fn failure_summary(&self) -> String {
        if self.timed_out {
            return "timed out".into();
        }
        let err = String::from_utf8_lossy(&self.stderr);
        let tail = err.lines().rev().take(12).collect::<Vec<_>>();
        format!(
            "{}: {}",
            self.status
                .map_or_else(|| "terminated".into(), |s| s.to_string()),
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        )
    }
}

pub(crate) fn run_with_timeout(mut cmd: Process, limit: Duration) -> Result<TimedOutput, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("{cmd:?}: {e}"))?;
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(pipe) = out_pipe.as_mut() {
            pipe.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });
    let err_reader = std::thread::spawn(move || -> io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(pipe) = err_pipe.as_mut() {
            pipe.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });
    let started = Instant::now();
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                let elapsed = started.elapsed();
                if elapsed >= limit {
                    timed_out = true;
                    terminate_child(&mut child);
                    break;
                }
                if elapsed < Duration::from_millis(5) {
                    std::thread::yield_now();
                } else if elapsed < Duration::from_millis(50) {
                    std::thread::sleep(Duration::from_millis(1));
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            Err(e) => {
                terminate_child(&mut child);
                return Err(format!("wait child process: {e}"));
            }
        }
    }
    let stdout = out_reader
        .join()
        .map_err(|_| "subprocess stdout reader panicked".to_owned())?
        .map_err(|e| format!("read subprocess stdout: {e}"))?;
    let stderr = err_reader
        .join()
        .map_err(|_| "subprocess stderr reader panicked".to_owned())?
        .map_err(|e| format!("read subprocess stderr: {e}"))?;
    Ok(TimedOutput {
        status,
        stdout,
        stderr,
        timed_out,
    })
}

fn terminate_child(child: &mut std::process::Child) {
    if let Err(e) = child.kill() {
        if e.kind() != io::ErrorKind::InvalidInput {
            eprintln!("fplint: kill timed-out child: {e}");
        }
    }
    if let Err(e) = child.wait() {
        eprintln!("fplint: wait timed-out child: {e}");
    }
}

pub(crate) struct Sandbox(pub PathBuf);
impl Sandbox {
    pub fn new() -> io::Result<Self> {
        for index in 0..1024 {
            let path =
                std::env::temp_dir().join(format!("fplint-verify-{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no free mutation directory"))
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("{}: {e}", self.0.display());
        }
    }
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == ".fplint-seal.lock" {
            continue;
        }
        let ty = entry.file_type()?;
        let dest = to.join(&name);
        if ty.is_dir() {
            fs::create_dir(&dest)?;
            copy_dir(&entry.path(), &dest)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            return Err(io::Error::other(format!(
                "cannot isolate {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn clone_seed(seed: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    copy_dir(seed, dest).map_err(|e| format!("copy {}: {e}", seed.display()))
}

pub(crate) fn install_prior(dir: &Path, r: &Report) -> io::Result<()> {
    for (name, prior) in &r.prior_sources {
        let path = dir.join(name);
        if let Some(src) = prior {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, src)?;
        } else if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(crate) fn outcome(out: &TimedOutput) -> Result<MutationOutcome, String> {
    if out.timed_out {
        return Ok(MutationOutcome::TimedOut);
    }
    if out.success() {
        return Ok(MutationOutcome::Survived);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    if err.contains("test failed, to rerun")
        || err.contains("doctest failed")
        || stdout.contains("test result: FAILED.")
    {
        return Ok(MutationOutcome::Killed);
    }
    if err.contains("could not compile") {
        return Ok(MutationOutcome::Uncompilable);
    }
    Err(out.failure_summary())
}

pub(crate) fn copy_index(root: &Path, temp: &Path) -> Result<(), String> {
    let entries = checked(
        Process::new("git")
            .current_dir(root)
            .args(["ls-files", "--stage", "-z", "--", "."]),
    )?;
    for entry in entries.split_terminator('\0') {
        let (header, name) = entry.split_once('\t').ok_or("invalid index entry")?;
        let mut fields = header.split_whitespace();
        let mode = fields.next();
        let blob = fields.next().ok_or("missing blob")?;
        if !matches!(mode, Some("100644" | "100755")) || fields.next() != Some("0") {
            return Err(format!("unsupported index entry: {name}"));
        }
        let path = temp.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let dst = fs::File::create_new(&path).map_err(|e| e.to_string())?;
        let status = Process::new("git")
            .current_dir(root)
            .args(["cat-file", "blob", blob])
            .stdout(dst)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("cannot copy index blob for {name}"));
        }
        #[cfg(unix)]
        if mode == Some("100755") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
