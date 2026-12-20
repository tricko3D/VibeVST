use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const BUNDLE_NAME: &str = "VibeVST";
const LIBRARY_STEM: &str = "vibevst";
const BUNDLE_IDENTIFIER: &str = "com.vibevst.VibeVST";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["bundle"] => bundle(Profile::Release),
        ["bundle", "--debug"] => bundle(Profile::Debug),
        _ => Err("usage: cargo xtask bundle [--debug]".into()),
    };
    match result {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Clone, Copy)]
enum Profile {
    Release,
    Debug,
}

impl Profile {
    fn folder(self) -> &'static str {
        match self {
            Profile::Release => "release",
            Profile::Debug => "debug",
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("xtask lives two levels below the workspace root")
        .to_path_buf()
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|e| format!("cannot run {command:?}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed with {status}"))
    }
}

fn bundle(profile: Profile) -> Result<PathBuf, String> {
    let root = workspace_root();
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut build = Command::new(cargo);
    build
        .current_dir(&root)
        .args(["build", "--package", "vibe-plugin"]);
    if let Profile::Release = profile {
        build.arg("--release");
    }
    run(&mut build)?;
    let target = root.join("target");
    let library = target.join(profile.folder()).join(library_file());
    let bundle = target.join("bundle").join(format!("{BUNDLE_NAME}.vst3"));
    if bundle.exists() {
        std::fs::remove_dir_all(&bundle).map_err(|e| e.to_string())?;
    }
    let binary = bundle
        .join("Contents")
        .join(binary_folder()?)
        .join(binary_name());
    std::fs::create_dir_all(binary.parent().expect("binary has a folder"))
        .map_err(|e| e.to_string())?;
    std::fs::copy(&library, &binary)
        .map_err(|e| format!("cannot copy {}: {e}", library.display()))?;
    if cfg!(target_os = "macos") {
        let contents = bundle.join("Contents");
        std::fs::write(contents.join("Info.plist"), info_plist()).map_err(|e| e.to_string())?;
        std::fs::write(contents.join("PkgInfo"), "BNDL????").map_err(|e| e.to_string())?;
        run(Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle))?;
    }
    Ok(bundle)
}

fn library_file() -> String {
    if cfg!(target_os = "macos") {
        format!("lib{LIBRARY_STEM}.dylib")
    } else if cfg!(target_os = "windows") {
        format!("{LIBRARY_STEM}.dll")
    } else {
        format!("lib{LIBRARY_STEM}.so")
    }
}

fn binary_name() -> String {
    if cfg!(target_os = "macos") {
        BUNDLE_NAME.into()
    } else if cfg!(target_os = "windows") {
        format!("{BUNDLE_NAME}.vst3")
    } else {
        format!("{BUNDLE_NAME}.so")
    }
}

fn binary_folder() -> Result<String, String> {
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "macos") {
        Ok("MacOS".into())
    } else if cfg!(target_os = "windows") {
        match arch {
            "x86_64" => Ok("x86_64-win".into()),
            "aarch64" => Ok("arm64-win".into()),
            other => Err(format!("no VST3 folder for Windows on {other}")),
        }
    } else {
        Ok(format!("{arch}-linux"))
    }
}

fn info_plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>English</string>
    <key>CFBundleExecutable</key>
    <string>{BUNDLE_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>{BUNDLE_IDENTIFIER}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{BUNDLE_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>BNDL</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundleSignature</key>
    <string>????</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
</dict>
</plist>
"#
    )
}
