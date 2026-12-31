//! Subprocess plumbing shared by probe, sampler, and verify.

use std::env;
use std::fmt;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const INSTALL_HINT: &str = "\
scanverdict needs ffmpeg and ffprobe on PATH.
  Windows : winget install Gyan.FFmpeg   (or grab a build from https://www.gyan.dev/ffmpeg/builds/)
  macOS   : brew install ffmpeg
  Debian  : sudo apt install ffmpeg";

#[derive(Debug, Clone)]
pub enum ScanverdictError {
    Message(String),
    FFmpegNotFound(String),
    FFmpegFailed(String),
}

impl ScanverdictError {
    pub fn msg(s: impl Into<String>) -> Self {
        Self::Message(s.into())
    }
}

impl fmt::Display for ScanverdictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(s) | Self::FFmpegNotFound(s) | Self::FFmpegFailed(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for ScanverdictError {}

/// Contiguous row-major `(frames, height, width)` 8-bit grayscale buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frames {
    pub count: usize,
    pub height: usize,
    pub width: usize,
    pub data: Vec<u8>,
}

impl Frames {
    pub fn new(count: usize, height: usize, width: usize, data: Vec<u8>) -> Self {
        debug_assert_eq!(data.len(), count * height * width);
        Self {
            count,
            height,
            width,
            data,
        }
    }

    pub fn zeros(count: usize, height: usize, width: usize) -> Self {
        Self::new(count, height, width, vec![0u8; count * height * width])
    }

    #[inline]
    pub fn frame_stride(&self) -> usize {
        self.height * self.width
    }

    #[inline]
    pub fn frame(&self, idx: usize) -> &[u8] {
        let stride = self.frame_stride();
        let start = idx * stride;
        &self.data[start..start + stride]
    }

    #[inline]
    pub fn row(&self, frame: usize, y: usize) -> &[u8] {
        let start = frame * self.frame_stride() + y * self.width;
        &self.data[start..start + self.width]
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Crop rows `[top..bottom)` across all frames into a contiguous buffer.
    pub fn crop_rows(&self, top: usize, bottom: usize) -> Self {
        let top = top.min(self.height);
        let bottom = bottom.min(self.height).max(top);
        if top == 0 && bottom == self.height {
            return self.clone();
        }
        let new_h = bottom - top;
        let mut out = Vec::with_capacity(self.count * new_h * self.width);
        let row_start = top * self.width;
        let row_end = bottom * self.width;
        for f in 0..self.count {
            let fr = self.frame(f);
            out.extend_from_slice(&fr[row_start..row_end]);
        }
        Self {
            count: self.count,
            height: new_h,
            width: self.width,
            data: out,
        }
    }
}

pub fn which_tool(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let candidates: Vec<String> = {
        #[cfg(windows)]
        {
            let exts = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            let mut list = Vec::new();
            let lower = name.to_ascii_lowercase();
            let has_ext = exts
                .split(';')
                .filter(|e| !e.is_empty())
                .any(|e| lower.ends_with(&e.to_ascii_lowercase()));
            if has_ext {
                list.push(name.to_string());
            } else {
                for ext in exts.split(';').filter(|e| !e.is_empty()) {
                    list.push(format!("{name}{ext}"));
                }
            }
            list
        }
        #[cfg(not(windows))]
        {
            vec![name.to_string()]
        }
    };

    for dir in env::split_paths(&path_var) {
        for cand in &candidates {
            let full = dir.join(cand);
            if is_executable(&full) {
                return Some(full);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

pub fn require(tools: &[&str]) -> Result<(), ScanverdictError> {
    let missing: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|t| which_tool(t).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(ScanverdictError::FFmpegNotFound(format!(
            "{} not found.\n{INSTALL_HINT}",
            missing.join(" and ")
        )));
    }
    Ok(())
}

struct CmdOutput {
    status_ok: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_with_timeout(argv: &[String], timeout_secs: f64) -> Result<CmdOutput, ScanverdictError> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            ScanverdictError::FFmpegNotFound(format!("{} not found.\n{INSTALL_HINT}", argv[0]))
        } else {
            ScanverdictError::FFmpegFailed(format!("{} failed to start: {err}", argv[0]))
        }
    })?;

    let mut stdout_pipe = child.stdout.take().expect("stdout piped");
    let mut stderr_pipe = child.stderr.take().expect("stderr piped");

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    let safe_timeout = if timeout_secs.is_finite() {
        timeout_secs.max(0.1)
    } else {
        120.0
    };
    let deadline = Instant::now() + Duration::from_secs_f64(safe_timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(ScanverdictError::FFmpegFailed(format!(
                        "{} timed out after {:.0}s",
                        argv[0], timeout_secs
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ScanverdictError::FFmpegFailed(format!(
                    "{} wait failed: {err}",
                    argv[0]
                )));
            }
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(CmdOutput {
        status_ok: status.success(),
        stdout,
        stderr,
    })
}

pub fn text(argv: &[String], timeout_secs: f64) -> Result<String, ScanverdictError> {
    let out = run_with_timeout(argv, timeout_secs)?;
    if !out.status_ok {
        return Err(ScanverdictError::FFmpegFailed(tail(
            &argv[0],
            &out.stderr,
            6,
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run a command emitting `-f rawvideo -pix_fmt gray` on stdout and frame-slice it.
pub fn gray_frames(
    argv: &[String],
    height: usize,
    width: usize,
    timeout_secs: f64,
) -> Result<Frames, ScanverdictError> {
    let mut out = run_with_timeout(argv, timeout_secs)?;
    let stride = height.checked_mul(width).unwrap_or(0);
    let count = out.stdout.len().checked_div(stride).unwrap_or(0);
    if count == 0 {
        let detail = String::from_utf8_lossy(&out.stderr);
        let trimmed = detail.trim();
        let suffix = trimmed
            .lines()
            .last()
            .map(|line| format!(": {line}"))
            .unwrap_or_default();
        return Err(ScanverdictError::FFmpegFailed(format!(
            "ffmpeg decoded no frames here{suffix}"
        )));
    }
    out.stdout.truncate(count * stride);
    Ok(Frames::new(count, height, width, out.stdout))
}

fn tail(program: &str, stderr: &[u8], max_lines: usize) -> String {
    let decoded = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = decoded.trim().lines().collect();
    if lines.is_empty() {
        return format!("{program} failed: (no stderr)");
    }
    let start = lines.len().saturating_sub(max_lines);
    format!("{program} failed: {}", lines[start..].join("\n"))
}
