//! Builds what cargo alone cannot: `cargo xtask apk`, `cargo xtask dist` and `cargo xtask installer`.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail, ensure};
use sha2::{Digest, Sha256};

const BUILD_TOOLS: &str = "37.0.0";
const NDK: &str = "28.2.13676358";
const MIN_SDK: &str = "30";
const TARGET_SDK: &str = "36";
const RUST_TARGET: &str = "aarch64-linux-android";
/// The Java on `PATH` may be too old for the Android tools.
const JAVA_BIN: &str = r"C:\Program Files\Android\Android Studio\jbr\bin";
/// Protects nothing: the key only has to stay the same, so that updates install.
const KEY_PASSWORD: &str = "castnoah";

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["apk"] => apk(),
        ["dist"] => dist(),
        ["installer"] => installer(),
        _ => bail!("usage: cargo xtask apk|dist|installer"),
    }
}

/// Makes everything that a PC needs, in `dist`.
fn dist() -> anyhow::Result<()> {
    apk()?;
    let root = root()?;
    let target_dir = root.join("target");
    run(Command::new(env!("CARGO"))
        .args(["build", "--release", "--package", "castnoah-host"])
        .args(["--bin", "castnoah"])
        .args([OsStr::new("--target-dir"), target_dir.as_ref()])
        .current_dir(root)
        // With the C runtime inside, other PCs need no Visual C++ package.
        .env(
            "CARGO_ENCODED_RUSTFLAGS",
            rustflags(root, &["-Ctarget-feature=+crt-static"])?,
        ))?;
    let output = root.join("dist/castnoah.exe");
    fs::copy(target_dir.join("release/castnoah.exe"), &output)
        .with_context(|| format!("cannot replace {}; is it running?", output.display()))?;
    println!("{}", output.display());
    Ok(())
}

/// Packs the files in `dist`, as `cargo xtask dist` left them, into one installer.
fn installer() -> anyhow::Result<()> {
    let root = root()?;
    let dist = root.join("dist");
    for file in ["castnoah.exe", "castnoah.apk", "castnoah.version"] {
        ensure!(
            dist.join(file).is_file(),
            "no dist/{file}; run `cargo xtask dist` first"
        );
    }
    let version = env!("CARGO_PKG_VERSION");
    let made = fs::read_to_string(dist.join("castnoah.version"))?;
    ensure!(
        made.split('+').next() == Some(version),
        "dist holds version {made}, not {version}; run `cargo xtask dist` first"
    );
    let output = dist.join(format!("Cast_{version}_x64-setup.exe"));
    let define = |name: &str, value: &Path| format!("/D{name}={}", value.display());
    run(Command::new(makensis()?)
        .args(["/V2", "/WX", "/INPUTCHARSET", "UTF8"])
        .arg(define("VERSION", Path::new(version)))
        .arg(define("DIST", &dist))
        .arg(define("OUT", &output))
        .arg(root.join("installer/castnoah.nsi")))?;
    println!("{}", output.display());
    Ok(())
}

/// NSIS as its own installer or the Tauri tools put it on this PC.
fn makensis() -> anyhow::Result<PathBuf> {
    let mut folders = vec![PathBuf::from(r"C:\Program Files (x86)\NSIS")];
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let tauri = Path::new(&local).join("tauri");
        if let Ok(entries) = fs::read_dir(tauri) {
            folders.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
    folders
        .into_iter()
        .map(|folder| folder.join("makensis.exe"))
        .find(|program| program.is_file())
        .context("NSIS was not found; get it with `winget install NSIS.NSIS`")
}

/// Compiler flags, in cargo's encoding, that keep the paths of this PC, and so the user's name,
/// out of what is given to others.
fn rustflags(root: &Path, more: &[&str]) -> anyhow::Result<String> {
    let home = env::var("USERPROFILE").context("USERPROFILE is not set")?;
    let mut flags = vec![
        format!("--remap-path-prefix={home}=~"),
        // The last one that fits counts.
        format!("--remap-path-prefix={}=castnoah", root.display()),
    ];
    flags.extend(more.iter().map(|flag| flag.to_string()));
    Ok(flags.join("\u{1f}"))
}

fn root() -> anyhow::Result<&'static Path> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask has no parent folder")
}

/// Makes `dist/castnoah.apk` and `dist/castnoah.version`.
fn apk() -> anyhow::Result<()> {
    let root = root()?;
    let sdk = PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?)
        .join(r"Android\Sdk");
    let tools = sdk.join("build-tools").join(BUILD_TOOLS);
    let java = Path::new(JAVA_BIN);

    let library = build_library(root, &sdk)?;
    let android = root.join("crates/android");
    let manifest = android.join("AndroidManifest.xml");
    let mut parts = vec![fs::read(&manifest)?];
    let java_files = files(&android.join("java"))?;
    for file in java_files.iter().chain(&files(&android.join("res"))?) {
        parts.push(fs::read(file)?);
    }
    let version = version(&library, &parts);

    // Start empty, so that nothing old gets into the package.
    let work = root.join("target/apk");
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    let in_apk = "lib/arm64-v8a/libcastnoah.so";
    fs::create_dir_all(work.join("lib/arm64-v8a"))?;
    fs::write(work.join(in_apk), &library)?;

    let resources = work.join("resources.zip");
    run(Command::new(tools.join("aapt2.exe"))
        .arg("compile")
        .args([OsStr::new("--dir"), android.join("res").as_ref()])
        .args([OsStr::new("-o"), resources.as_ref()]))?;
    let unaligned = work.join("unaligned.apk");
    let generated = work.join("generated");
    let platform = sdk.join(format!("platforms/android-{TARGET_SDK}/android.jar"));
    run(Command::new(tools.join("aapt2.exe"))
        .arg("link")
        .args([OsStr::new("-o"), unaligned.as_ref()])
        .args([OsStr::new("--manifest"), manifest.as_ref()])
        .args([OsStr::new("-I"), platform.as_ref()])
        .args([OsStr::new("--java"), generated.as_ref()])
        .args(["--min-sdk-version", MIN_SDK])
        .args(["--target-sdk-version", TARGET_SDK])
        .args(["--version-code", "1", "--version-name", &version])
        .arg(&resources))?;
    let classes = work.join("classes");
    fs::create_dir_all(&classes)?;
    run(Command::new(java.join("javac.exe"))
        .args(["-encoding", "UTF-8", "-source", "11", "-target", "11"])
        .args(["-Xlint:all,-options", "-Werror"])
        .args([OsStr::new("-classpath"), platform.as_ref()])
        .args([OsStr::new("-d"), classes.as_ref()])
        .args(java_files.iter().chain(&files(&generated)?)))?;
    run(Command::new(java.join("java.exe"))
        .args([OsStr::new("-cp"), tools.join("lib/d8.jar").as_ref()])
        .args(["com.android.tools.r8.D8", "--release", "--min-api", MIN_SDK])
        .args([OsStr::new("--lib"), platform.as_ref()])
        .args([OsStr::new("--output"), work.as_ref()])
        .args(files(&classes)?))?;
    // An APK is a zip file, like a JAR. `M`: without a JAR's own manifest.
    run(Command::new(java.join("jar.exe"))
        .arg("ufM")
        .args([unaligned.as_ref(), OsStr::new("-C"), work.as_ref()])
        .arg(in_apk)
        .args([OsStr::new("-C"), work.as_ref(), OsStr::new("classes.dex")]))?;

    let aligned = work.join("castnoah.apk");
    run(Command::new(tools.join("zipalign.exe"))
        .args(["-P", "16", "4"])
        .args([&unaligned, &aligned]))?;
    let key = signing_key(root, java)?;
    let password = format!("pass:{KEY_PASSWORD}");
    let apksigner = || {
        let mut command = Command::new(java.join("java.exe"));
        command
            // Without this, Java prints warnings about how the tool is built.
            .arg("--enable-native-access=ALL-UNNAMED")
            .arg("-jar")
            .arg(tools.join("lib/apksigner.jar"));
        command
    };
    run(apksigner()
        .args([OsStr::new("sign"), OsStr::new("--ks"), key.as_ref()])
        .args(["--ks-pass", &password])
        // Only for installing through `adb`, which does not use it.
        .args(["--v4-signing-enabled", "false"])
        .arg(&aligned))?;
    run(apksigner().arg("verify").arg(&aligned))?;

    let dist = root.join("dist");
    fs::create_dir_all(&dist)?;
    let output = dist.join("castnoah.apk");
    fs::copy(&aligned, &output)?;
    fs::write(dist.join("castnoah.version"), &version)?;
    println!("{} ({version})", output.display());
    Ok(())
}

/// All files below `folder`, always in the same order.
fn files(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries =
        fs::read_dir(folder).with_context(|| format!("cannot read {}", folder.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Differs for every app that differs, because a device gets the app only if it has another
/// version. `parts` is what the app is made of besides the library.
fn version(library: &[u8], parts: &[Vec<u8>]) -> String {
    let all = Sha256::new().chain_update(library);
    let hash: String = parts
        .iter()
        .fold(all, |all, part| all.chain_update(part))
        .finalize()
        .iter()
        .take(6)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}+{hash}", env!("CARGO_PKG_VERSION"))
}

/// Compiles the app and returns the shared library.
fn build_library(root: &Path, sdk: &Path) -> anyhow::Result<Vec<u8>> {
    let linker = sdk.join("ndk").join(NDK).join(format!(
        r"toolchains\llvm\prebuilt\windows-x86_64\bin\{RUST_TARGET}{MIN_SDK}-clang.cmd"
    ));
    ensure!(linker.is_file(), "not found: {}", linker.display());
    let target_dir = root.join("target");
    run(Command::new(env!("CARGO"))
        .args(["build", "--release", "--package", "castnoah-android"])
        .args(["--target", RUST_TARGET])
        .args([OsStr::new("--target-dir"), target_dir.as_ref()])
        .current_dir(root)
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags(root, &[])?)
        .env("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", &linker))?;
    let library = target_dir.join(RUST_TARGET).join("release/libcastnoah.so");
    fs::read(&library).with_context(|| format!("cannot read {}", library.display()))
}

/// The signing key, made on first use. A device accepts an update only with the same key.
fn signing_key(root: &Path, java: &Path) -> anyhow::Result<PathBuf> {
    let path = root.join(".keys/debug.keystore");
    if !path.exists() {
        fs::create_dir_all(root.join(".keys"))?;
        run(Command::new(java.join("keytool.exe"))
            .args(["-genkeypair", "-alias", "castnoah", "-dname", "CN=CastNoah"])
            .args(["-keyalg", "RSA", "-keysize", "2048", "-validity", "10000"])
            .args(["-storepass", KEY_PASSWORD, "-keypass", KEY_PASSWORD])
            .args([OsStr::new("-keystore"), path.as_ref()]))?;
    }
    Ok(path)
}

fn run(command: &mut Command) -> anyhow::Result<()> {
    let program = command.get_program().to_owned();
    let program = Path::new(&program).display();
    let status = command
        .status()
        .with_context(|| format!("cannot run {program}"))?;
    ensure!(status.success(), "{program} failed: {status}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_changes_with_every_part_of_the_app() {
        let parts = |manifest: &str| [manifest.into(), b"java".to_vec()];
        let first = version(b"library", &parts("manifest"));
        assert_eq!(first, version(b"library", &parts("manifest")));
        assert_ne!(first, version(b"library 2", &parts("manifest")));
        assert_ne!(first, version(b"library", &parts("manifest 2")));
        assert_ne!(first, version(b"library", &parts("manifest")[..1]));
        let (number, hash) = first.split_once('+').unwrap();
        assert_eq!(number, env!("CARGO_PKG_VERSION"));
        assert_eq!(hash.len(), 12);
    }
}
