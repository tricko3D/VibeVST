use serde::Serialize;
use std::io;
use std::path::{Path, PathBuf};
use vibe_compiler::DiagnosticReport;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    #[default]
    Starting,
    Playing,
    Error,
    ChangedOnDisk,
    MissingFile,
    NoFile,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SlotName {
    pub slot: usize,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Status {
    pub plugin: &'static str,
    pub entry: Option<PathBuf>,
    pub health: Health,
    pub message: String,
    pub program: Option<String>,
    pub compile_ms: Option<f64>,
    pub diagnostics: Vec<DiagnosticReport>,
    pub rendered: String,
    pub params: Vec<SlotName>,
    pub proved: usize,
    pub tested: usize,
    pub silenced_samples: u64,
    pub cpu_muted: bool,
}

pub fn status_path(entry: &Path) -> PathBuf {
    entry.with_extension("status.json")
}

impl Status {
    pub fn write_beside(&self, entry: &Path) -> io::Result<()> {
        let path = status_path(entry);
        let staging = path.with_extension("json.partial");
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        std::fs::write(&staging, bytes)?;
        std::fs::rename(&staging, &path)
    }
}
