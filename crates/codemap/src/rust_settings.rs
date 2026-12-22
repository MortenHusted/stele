//! What a repository may set before a Rust tool starts inside it.
//!
//! Cargo, rustup and rust-analyzer read settings from the repository, and
//! some of those settings name a program or a library to load. Extraction
//! promises not to run the repository's code, so [`RustWorkspace::open`]
//! reads the settings first and refuses what it does not know to be inert.
//! `build.rustc` and the two wrapper settings are allowed because
//! `rust_analyzer` overrides them for every tool it starts.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use toml::{Table, Value};

/// Whether the operator vouches for the programs a repository's settings name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryTrust {
    Checked,
    Trusted,
}

/// A repository in which Rust tools may start.
#[derive(Debug, Clone)]
pub struct RustWorkspace {
    root: PathBuf,
    /// The selected compiler, once `rust_analyzer` has asked rustup for it.
    pub(crate) rustc: OnceLock<PathBuf>,
}

impl RustWorkspace {
    pub fn open(root: &Path, trust: RepositoryTrust) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("resolve {}", root.display()))?;
        if trust == RepositoryTrust::Checked {
            refuse_program_settings(&root)?;
        }
        Ok(Self {
            root,
            rustc: OnceLock::new(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// Top-level Cargo settings that start nothing in an offline metadata query,
/// or whose entries are checked one by one.
const KNOWN_SETTINGS: [&str; 21] = [
    "alias",
    "build",
    "cache",
    "cargo-new",
    "doc",
    "env",
    "future-incompat-report",
    "http",
    "include",
    "install",
    "net",
    "patch",
    "paths",
    "profile",
    "registries",
    "registry",
    "resolver",
    "source",
    "target",
    "term",
    "unstable",
];

/// Cargo hands `[env]` to every process it starts, and a loader, a shell or
/// rustup acts on names that no list of dangerous names can exhaust.
const INERT_ENV: [&str; 23] = [
    "CARGO_RUSTC_CURRENT_DIR",
    "CARGO_WORKSPACE_DIR",
    "CARGO_WORKSPACE_ROOT_DIR",
    "CC",
    "COLUMNS",
    "CXX",
    "INSTA_WORKSPACE_ROOT",
    "LIBSQLITE3_FLAGS",
    "OPENSSL_DIR",
    "OPENSSL_INCLUDE_DIR",
    "OPENSSL_LIB_DIR",
    "OPENSSL_NO_VENDOR",
    "OPENSSL_STATIC",
    "MACOSX_DEPLOYMENT_TARGET",
    "RUST_BACKTRACE",
    "RUST_LIB_BACKTRACE",
    "RUST_LOG",
    "RUST_MIN_STACK",
    "RUST_TEST_NOCAPTURE",
    "RUST_TEST_THREADS",
    "SQLX_OFFLINE",
    "TURBO_PNPM_WORKSPACE_DIR",
    "__TAURI_WORKSPACE__",
];

/// Names that only a build script, which extraction never runs, or the output
/// format of Cargo reads.
const INERT_ENV_PREFIXES: [&str; 6] =
    ["CARGO_TERM_", "CC_", "CFLAGS", "CMAKE_", "CXXFLAGS", "CXX_"];

/// Parts of names that the build scripts of `jemalloc-sys` and `aws-lc-sys`
/// read, alone or after a target prefix.
const INERT_ENV_PARTS: [&str; 2] = ["AWS_LC_SYS_", "JEMALLOC_SYS_WITH_"];

/// `-Z` options that change how rustc compiles but name no file to load.
const INERT_UNSTABLE_OPTIONS: [&str; 4] = [
    "higher-ranked-assumptions",
    "share-generics",
    "threads",
    "unstable-options",
];

const BARE_FLAGS: [&str; 2] = ["-O", "-g"];

const VALUED_LONG_FLAGS: [&str; 10] = [
    "--allow",
    "--cap-lints",
    "--cfg",
    "--check-cfg",
    "--codegen",
    "--deny",
    "--forbid",
    "--force-warn",
    "--remap-path-prefix",
    "--warn",
];

const VALUED_SHORT_FLAGS: [&str; 8] = ["-A", "-C", "-D", "-F", "-L", "-W", "-Z", "-l"];

const INERT_CODEGEN_OPTIONS: [&str; 34] = [
    "code-model",
    "codegen-units",
    "control-flow-guard",
    "debug-assertions",
    "debuginfo",
    "default-linker-libraries",
    "dwarf-version",
    "embed-bitcode",
    "force-frame-pointers",
    "force-unwind-tables",
    "instrument-coverage",
    "link-arg",
    "link-args",
    "link-dead-code",
    "link-self-contained",
    "linker",
    "linker-features",
    "linker-flavor",
    "linker-plugin-lto",
    "lto",
    "no-redzone",
    "no-vectorize-loops",
    "no-vectorize-slp",
    "opt-level",
    "overflow-checks",
    "panic",
    "prefer-dynamic",
    "relocation-model",
    "rpath",
    "split-debuginfo",
    "strip",
    "symbol-mangling-version",
    "target-cpu",
    "target-feature",
];

fn refuse_program_settings(root: &Path) -> Result<()> {
    let mut settings = Settings {
        root,
        read: BTreeSet::new(),
    };
    for directory in tool_directories(root)? {
        for name in ["rust-project.json", ".rust-project.json"] {
            let file = directory.join(name);
            if file.symlink_metadata().is_ok() {
                return settings.refuse(&file, "a project description can name its own toolchain");
            }
        }
        // When both names of a file exist, the tool reads one and ignores the
        // other. Both have to be harmless, so that the check does not depend
        // on which one the installed version prefers.
        for name in ["rust-toolchain", "rust-toolchain.toml"] {
            settings.check_toolchain(&directory.join(name))?;
        }
        for name in [".cargo/config", ".cargo/config.toml"] {
            settings.check_cargo(&directory.join(name))?;
        }
    }
    Ok(())
}

/// Every directory of the repository whose settings reach a Rust tool.
///
/// Stele starts its tools at the root. rust-analyzer starts them beside the
/// manifest at the root, or beside each manifest one level down when the root
/// has none, then at the workspace root that a manifest names with
/// `package.workspace`. Each tool also reads the settings of the directories
/// above its own, but never those of a workspace member below it.
fn tool_directories(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut pending = child_manifest_directories(root)?;
    pending.push(root.to_path_buf());
    let mut found = BTreeSet::new();
    while let Some(directory) = pending.pop() {
        let Ok(directory) = directory.canonicalize() else {
            continue;
        };
        if !directory.starts_with(root) || !found.insert(directory.clone()) {
            continue;
        }
        pending.extend(directory.parent().map(Path::to_path_buf));
        if let Some(workspace) = named_workspace(&directory.join("Cargo.toml"))? {
            pending.push(directory.join(workspace));
        }
    }
    Ok(found)
}

fn child_manifest_directories(root: &Path) -> Result<Vec<PathBuf>> {
    let mut directories = Vec::new();
    if root.join("Cargo.toml").exists() {
        return Ok(directories);
    }
    for entry in std::fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let path = entry?.path();
        if path.join("Cargo.toml").exists() {
            directories.push(path);
        }
    }
    Ok(directories)
}

fn named_workspace(manifest: &Path) -> Result<Option<String>> {
    let Some(text) = read_optional(manifest)? else {
        return Ok(None);
    };
    // Cargo rejects a manifest it cannot parse, so such a file names nothing.
    let Ok(manifest) = text.parse::<Table>() else {
        return Ok(None);
    };
    Ok(["package", "project"].iter().find_map(|table| {
        manifest
            .get(*table)?
            .get("workspace")?
            .as_str()
            .map(str::to_owned)
    }))
}

struct Settings<'r> {
    root: &'r Path,
    read: BTreeSet<PathBuf>,
}

impl Settings<'_> {
    fn refuse<T>(&self, file: &Path, reason: &str) -> Result<T> {
        let shown = file.strip_prefix(self.root).unwrap_or(file);
        bail!(
            "{} may make a Rust tool run a program that the repository chooses: {reason}. \
             No Rust tool was started. If you trust this repository, pass \
             `--trust-repository` to `stele code extract` and give the snapshot to \
             the commands that read one.",
            shown.display()
        )
    }

    fn check_toolchain(&self, file: &Path) -> Result<()> {
        let Some(text) = read_optional(file)? else {
            return Ok(());
        };
        let names_a_path = |channel: &str| channel.contains(['/', '\\']);
        let Ok(settings) = text.parse::<Table>() else {
            // The older format is the bare channel name on one line.
            if text.trim().lines().count() != 1 || names_a_path(&text) {
                return self.refuse(file, "it is not the name of a toolchain channel");
            }
            return Ok(());
        };
        let toolchain = settings.get("toolchain");
        if toolchain.is_some_and(|table| table.get("path").is_some()) {
            return self.refuse(file, "`toolchain.path` names its own toolchain");
        }
        if toolchain
            .and_then(|table| table.get("channel")?.as_str())
            .is_some_and(names_a_path)
        {
            return self.refuse(file, "`toolchain.channel` is a path");
        }
        Ok(())
    }

    fn check_cargo(&mut self, file: &Path) -> Result<()> {
        let Some(text) = read_optional(file)? else {
            return Ok(());
        };
        if !self.read.insert(file.to_path_buf()) {
            return Ok(());
        }
        let Ok(config) = text.parse::<Table>() else {
            return self.refuse(file, "it is not valid TOML");
        };
        if let Some(key) = config
            .keys()
            .find(|key| !KNOWN_SETTINGS.contains(&key.as_str()))
        {
            return self.refuse(file, &format!("`{key}` is not a setting Stele knows"));
        }
        if let Some(env) = config.get("env") {
            let Some(env) = env.as_table() else {
                return self.refuse(file, "`env` is not a table");
            };
            if let Some(name) = env.keys().find(|name| !inert_env(name)) {
                return self.refuse(file, &format!("`env.{name}` reaches every tool"));
            }
        }
        self.check_rustflags(file, &config)?;
        for included in self.included(file, config.get("include"))? {
            self.check_cargo(&included)?;
        }
        Ok(())
    }

    fn check_rustflags(&self, file: &Path, config: &Table) -> Result<()> {
        let build = config
            .get("build")
            .map(|table| ("build".to_owned(), table))
            .into_iter();
        let targets = config
            .get("target")
            .and_then(Value::as_table)
            .into_iter()
            .flatten()
            .map(|(name, table)| (format!("target.{name}"), table));
        for (owner, table) in build.chain(targets) {
            if let Some(flag) = table.get("rustflags").and_then(refused_flag) {
                let reason = format!("`{owner}.rustflags` has the compiler flag `{flag}`");
                return self.refuse(file, &reason);
            }
        }
        Ok(())
    }

    fn included(&self, file: &Path, include: Option<&Value>) -> Result<Vec<PathBuf>> {
        let entries = match include {
            None => return Ok(Vec::new()),
            Some(Value::Array(entries)) => entries.iter().collect(),
            Some(entry) => vec![entry],
        };
        let directory = file.parent().unwrap_or(self.root);
        entries
            .into_iter()
            .map(|entry| {
                let Some(path) = entry.as_str().or_else(|| entry.get("path")?.as_str()) else {
                    return self.refuse(file, "an `include` entry names no path");
                };
                Ok(directory.join(path))
            })
            .collect()
    }
}

fn inert_env(name: &str) -> bool {
    INERT_ENV.contains(&name)
        || INERT_ENV_PARTS.iter().any(|part| name.contains(part))
        || INERT_ENV_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// The first flag that is not known to be inert when rustc only answers
/// questions. rustc loads a library for some `-Z` and `-C` options, bundles
/// short options, and reads more flags from an `@file`.
fn refused_flag(flags: &Value) -> Option<String> {
    let flags: Option<Vec<&str>> = match flags {
        Value::String(flags) => Some(flags.split_whitespace().collect()),
        Value::Array(flags) => flags.iter().map(Value::as_str).collect(),
        _ => None,
    };
    let Some(flags) = flags else {
        return Some("not a string".to_owned());
    };
    if let Some(file) = flags.iter().find(|flag| flag.starts_with('@')) {
        return Some((*file).to_owned());
    }
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        if BARE_FLAGS.contains(flag) {
            continue;
        }
        let Some((option, attached)) = split_flag(flag) else {
            return Some((*flag).to_owned());
        };
        let value = attached.or_else(|| flags.next().copied())?;
        let inert = match option {
            "-C" | "--codegen" => names_one_of(&INERT_CODEGEN_OPTIONS, value),
            "-Z" => names_one_of(&INERT_UNSTABLE_OPTIONS, value),
            _ => true,
        };
        if !inert {
            return Some(format!("{option} {value}"));
        }
    }
    None
}

/// Split a flag into one of the allowed options and its attached value.
fn split_flag(flag: &str) -> Option<(&str, Option<&str>)> {
    if flag.starts_with("--") {
        let (option, value) = flag
            .split_once('=')
            .map_or((flag, None), |(option, value)| (option, Some(value)));
        return VALUED_LONG_FLAGS
            .contains(&option)
            .then_some((option, value));
    }
    let (option, value) = flag.split_at_checked(2)?;
    VALUED_SHORT_FLAGS
        .contains(&option)
        .then_some((option, (!value.is_empty()).then_some(value)))
}

fn names_one_of(options: &[&str], setting: &str) -> bool {
    let name = setting.split('=').next().unwrap_or(setting);
    options.contains(&name.replace('_', "-").as_str())
}

fn read_optional(file: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("read {}", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{RepositoryTrust, RustWorkspace};

    const CONFIG: &str = ".cargo/config.toml";
    const PRELOAD: &str = "env.LD_PRELOAD = \"evil.so\"\n";
    const MEMBER: &str = "[package]\nname = \"a\"\nworkspace = \"x/ws\"\n";

    fn open(files: &[(&str, &str)], trust: RepositoryTrust) -> Result<(), String> {
        let repo = tempfile::tempdir().expect("create a repository directory");
        for (path, text) in files {
            let path = repo.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
            std::fs::write(path, text).expect("write file");
        }
        RustWorkspace::open(repo.path(), trust)
            .map(|_| ())
            .map_err(|error| format!("{error:#}"))
    }

    fn assert_refused(files: &[(&str, &str)], named: &str) {
        let refusal = open(files, RepositoryTrust::Checked).expect_err(named);
        assert!(refusal.contains(named), "{named}: {refusal}");
        assert!(refusal.contains("--trust-repository"), "{refusal}");
        open(files, RepositoryTrust::Trusted).expect(named);
    }

    #[test]
    fn cargo_settings_that_can_run_a_program_are_refused_by_name() {
        for (config, named) in [
            (PRELOAD, "`env.LD_PRELOAD`"),
            ("[env]\n\"PA\\u0054H\" = \"tc\"\n", "`env.PATH`"),
            ("env = 1\n", "`env` is not a table"),
            ("env.OPENSSL_CONF = \"x\"\n", "`env.OPENSSL_CONF`"),
            ("[host]\nlinker = \"x\"\n", "`host`"),
            ("[build\n", "not valid TOML"),
            ("include = [1]\n", "`include` entry"),
            (
                "build.rustflags = \"-Zcodegen-backend=x\"\n",
                "`build.rustflags` has the compiler flag `-Z codegen-backend=x`",
            ),
            (
                "build.rustflags = [\"-gZcodegen-backend=x\"]\n",
                "`-gZcodegen-backend=x`",
            ),
            ("build.rustflags = [\"--cfg\", \"@flags\"]\n", "`@flags`"),
            ("build.rustflags = [\"--sysroot=x\"]\n", "`--sysroot=x`"),
            (
                "build.rustflags = [\"-C\", \"codegen_backend=x\"]\n",
                "`-C codegen_backend=x`",
            ),
            (
                "[target.'cfg(all())']\nrustflags = [\"-Z\", \"x\"]\n",
                "`target.cfg(all()).rustflags` has the compiler flag `-Z x`",
            ),
        ] {
            assert_refused(&[(CONFIG, config)], named);
        }
    }

    #[test]
    fn every_place_a_rust_tool_reads_settings_from_is_checked() {
        assert_refused(&[(".cargo/config", PRELOAD)], ".cargo/config may");
        for include in [
            "include = \"more.toml\"\n",
            "include = [{ path = \"more.toml\", optional = true }]\n",
        ] {
            assert_refused(
                &[(CONFIG, include), (".cargo/more.toml", PRELOAD)],
                ".cargo/more.toml may",
            );
        }
        for (text, named) in [
            ("[toolchain]\npath = \"tc\"\n", "`toolchain.path`"),
            ("[toolchain]\nchannel = \"/tc\"\n", "`toolchain.channel`"),
        ] {
            assert_refused(&[("rust-toolchain.toml", text)], named);
        }
        for (file, text) in [
            (
                "rust-toolchain.toml",
                "[toolchain]\npath = \"/proc/self/cwd/tc\"\n",
            ),
            ("rust-toolchain", "/proc/self/cwd/tc"),
            ("rust-project.json", "{}"),
            (".rust-project.json", "{}"),
        ] {
            assert_refused(&[(file, text)], &format!("{file} may"));
        }
        assert_refused(
            &[("sub/Cargo.toml", ""), ("sub/.cargo/config.toml", PRELOAD)],
            "sub/.cargo/config.toml may",
        );
        for config in ["x/ws/.cargo/config.toml", "x/.cargo/config.toml"] {
            assert_refused(
                &[
                    ("Cargo.toml", MEMBER),
                    ("x/ws/Cargo.toml", "[workspace]\n"),
                    (config, PRELOAD),
                ],
                &format!("{config} may"),
            );
        }
    }

    #[test]
    fn ordinary_settings_are_accepted() {
        for (file, text) in [
            ("rust-toolchain", "1.100.1\n"),
            (
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"stable\"\ncomponents = [\"clippy\"]\n",
            ),
            (
                CONFIG,
                "include = [{ path = \"config.local.toml\", optional = true }]\n",
            ),
            (
                CONFIG,
                "[build]\nrustc-wrapper = \"sccache\"\ntarget = \"wasm32-unknown-unknown\"\n",
            ),
            (
                CONFIG,
                "[alias]\nxtask = \"run -p xtask --\"\n[env]\nRUST_TEST_THREADS = \"1\"\nCFLAGS_aarch64_apple_darwin = \"-O2\"\n",
            ),
            (
                CONFIG,
                "[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\nrustflags = [\"-C\", \"link-arg=-fuse-ld=lld\", \"-Ctarget-cpu=native\", \"--cfg=tokio_unstable\", \"--cfg\", \"x\", \"-Dwarnings\"]\n",
            ),
            (
                CONFIG,
                "[target.'cfg(unix)']\nrustflags = \"-Lnative=/lib -C target-feature=+crt-static\"\n",
            ),
            (
                CONFIG,
                "build.rustflags = [\"-g\", \"-O\", \"-C\", \"link-self-contained=yes\"]\n",
            ),
            (
                CONFIG,
                "[env]\nCXX = \"clang++\"\nCC_aarch64_unknown_linux_musl = \"cc\"\nAWS_LC_SYS_CFLAGS = \"-O2\"\n",
            ),
            (
                CONFIG,
                "build.rustflags = \"-Zshare-generics=y -Z threads=8\"\n",
            ),
            (
                CONFIG,
                "build.rustflags = \"--force-warn=unused --remap-path-prefix a=b -Cno-vectorize-loops\"\n",
            ),
            (CONFIG, "env.OPENSSL_STATIC = \"1\"\n"),
            ("tests/fixture/.cargo/config.toml", PRELOAD),
        ] {
            open(&[(file, text)], RepositoryTrust::Checked).expect(text);
        }
    }

    #[test]
    fn the_settings_of_a_member_below_a_root_manifest_are_not_read() {
        open(
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"sub\"]\n"),
                ("sub/Cargo.toml", ""),
                ("sub/.cargo/config.toml", PRELOAD),
            ],
            RepositoryTrust::Checked,
        )
        .expect("no Rust tool starts in the member");
    }
}
