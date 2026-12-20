use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use vibe_ir::PluginKind;

pub const INSTRUMENT_TEMPLATE: &str = include_str!("../templates/instrument.vibe");
pub const EFFECT_TEMPLATE: &str = include_str!("../templates/effect.vibe");
const HOME_VARIABLE: &str = "VIBEVST_HOME";
const MAX_DEFAULT_FILES: u32 = 10_000;

pub fn default_home() -> PathBuf {
    if let Some(home) = std::env::var_os(HOME_VARIABLE) {
        return PathBuf::from(home);
    }
    let user = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    user.join("Music").join("VibeVST")
}

pub fn create_default_entry(home: &Path, kind: PluginKind) -> io::Result<PathBuf> {
    std::fs::create_dir_all(home)?;
    let (stem, template) = match kind {
        PluginKind::Instrument => ("Instrument", INSTRUMENT_TEMPLATE),
        PluginKind::Effect => ("Effect", EFFECT_TEMPLATE),
    };
    for number in 1..=MAX_DEFAULT_FILES {
        let path = home.join(format!("{stem} {number}.vibe"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(template.as_bytes())?;
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(format!(
        "{} already holds {MAX_DEFAULT_FILES} {stem} files",
        home.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vibe_compiler::{Options, Session};

    #[test]
    fn templates_compile_as_their_plugin_kind() {
        for (template, kind) in [
            (INSTRUMENT_TEMPLATE, PluginKind::Instrument),
            (EFFECT_TEMPLATE, PluginKind::Effect),
        ] {
            let session = Session::new("template.vibe", template);
            let compiled = session
                .compile(&Options::default())
                .unwrap_or_else(|errors| {
                    panic!(
                        "{}",
                        errors
                            .iter()
                            .map(|e| e.render(session.sources()))
                            .collect::<String>()
                    )
                });
            assert_eq!(compiled.program.kind, kind);
            assert!(compiled.warnings.is_empty());
        }
    }

    #[test]
    fn default_files_are_numbered_without_overwriting() {
        let home = std::env::temp_dir().join(format!("vibevst-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let first = create_default_entry(&home, PluginKind::Instrument).expect("created");
        let second = create_default_entry(&home, PluginKind::Instrument).expect("created");
        let effect = create_default_entry(&home, PluginKind::Effect).expect("created");
        assert_eq!(first.file_name().unwrap(), "Instrument 1.vibe");
        assert_eq!(second.file_name().unwrap(), "Instrument 2.vibe");
        assert_eq!(effect.file_name().unwrap(), "Effect 1.vibe");
        std::fs::remove_dir_all(&home).expect("cleaned up");
    }
}
