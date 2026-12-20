use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const FORMAT: u32 = 1;
pub const LANGUAGE: &str = "1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedState {
    pub format: u32,
    pub language: String,
    pub plugin: String,
    #[serde(default)]
    pub entry: Option<PathBuf>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub slots: BTreeMap<String, usize>,
    #[serde(default)]
    pub values: BTreeMap<String, f64>,
}
