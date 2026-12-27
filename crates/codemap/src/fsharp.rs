//! F# snapshots from one prepared project profile (proof of concept).
//!
//! The profile pins the ordered sources and references, the defines, the
//! language version, the .NET runtime and the helper by content. The helper
//! (`toolchain/fsharp/Collect.fs`) type-checks the project in memory with
//! FSharp.Compiler.Service and names definitions and use sites. Nothing here
//! evaluates `MSBuild`, restores a package or reads a project file. Every name
//! the helper reports is checked against the source text before it is a fact.
//!
//! The helper runs under the macOS sandbox, which denies everything `guard`
//! does not list, or under the Linux guard, which allows what `linux_access`
//! lists. A host without one of them refuses before the helper starts.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::extract::{ExtractOptions, build_report, read_snapshot_files, read_worktree_files};
use crate::git;
use crate::schema::{
    CallSite, CallSiteCategory, Edge, EdgeKind, FSHARP_POLICY, FSharpInputs, FactSource,
    FileRecord, Language, Node, NodeKind, Provenance, Snapshot, SnapshotIdentity, Span,
    ToolVersions, TypeKind, edge_id, node_id, node_id_disambiguated, sha256_hex, sort_edges,
    sort_nodes, symbol_key,
};

const TIMEOUT: Duration = Duration::from_secs(120);
const RESPONSE_LIMIT: u64 = 64 * 1024 * 1024;
const SANDBOX: &str = "/usr/bin/sandbox-exec";
/// The runtime lists `/` to resolve its own path and reads the OS version.
const SYSTEM_READS: [&str; 2] = ["/", "/System/Library/CoreServices/SystemVersion.plist"];
/// The program loader that every arm64 Linux program names.
#[cfg(target_os = "linux")]
const LOADER: &str = "/lib/ld-linux-aarch64.so.1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FSharpProfile {
    pub schema: String,
    pub target_framework: String,
    pub language_version: String,
    pub runtime_version: String,
    /// Every conditional symbol, the ones an SDK would add included.
    pub defines: Vec<String>,
    /// Repository-relative `.fsi` and `.fs` files in compilation order.
    pub sources: Vec<String>,
    /// Reference assemblies in command-line order.
    pub references: Vec<Reference>,
    /// The .NET root, with every file the pinned runtime can load.
    pub runtime: PinnedFiles,
    /// The compiled helper beside the compiler it was built with.
    pub helper: PinnedFiles,
    /// The loader and the system libraries of a Linux host, by real path.
    /// Empty on macOS, which maps its own from a cache that no file shows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub system: BTreeMap<PathBuf, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// Logical file name, the one that enters the snapshot identity.
    pub path: String,
    pub physical: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedFiles {
    pub directory: PathBuf,
    pub files: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema: String,
    runtime: String,
    compiler: String,
    definitions: Vec<Definition>,
    sites: Vec<Site>,
    counts: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    kind: String,
    scope: Vec<String>,
    name: String,
    at: Location,
    body: Location,
    signature: Option<Location>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    kind: SiteKind,
    at: Location,
    target: Option<Location>,
    owner: Option<Location>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum SiteKind {
    /// A module function with at least as many arguments as it declares.
    Direct,
    /// A module function with some of its arguments.
    Partial,
    /// A module function used as a value.
    Value,
    /// A module function inside a code quotation, which does not run it.
    Quoted,
    /// Applied in the source, but absent from the type-checked program or
    /// quoted there, such as an argument of `assert` without `DEBUG`.
    Unconfirmed,
    /// A parameter, a local or any other expression that is applied.
    Indirect,
    Member,
    /// A function of FSharp.Core.
    Core,
    /// A function of another referenced assembly.
    External,
}

impl SiteKind {
    /// The observation that counts a site of this kind when it is no call edge.
    const fn withheld_as(self) -> Option<&'static str> {
        match self {
            Self::Direct => Some("fsharp_direct_calls_outside_functions"),
            Self::Partial => Some("fsharp_partial_applications"),
            Self::Value => Some("fsharp_function_value_uses"),
            Self::Quoted => Some("fsharp_quoted_uses"),
            Self::Unconfirmed => Some("fsharp_unconfirmed_calls"),
            Self::Indirect => Some("fsharp_indirect_calls"),
            Self::Member => Some("fsharp_member_calls"),
            Self::Core | Self::External => None,
        }
    }
}

/// Compiler position: 1-based lines, 0-based UTF-16 columns.
#[derive(Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Location {
    path: String,
    start_line: usize,
    start_column: usize,
    end_line: usize,
    end_column: usize,
}

/// Extract one prepared F# project, from `HEAD` or from the working tree.
///
/// # Errors
///
/// Fails when a pin differs, the project does not compile under the profile,
/// or the compiler's evidence disagrees with the source text.
pub fn extract_fsharp(
    options: &ExtractOptions,
    dirty: bool,
    profile: &FSharpProfile,
) -> Result<Snapshot> {
    ensure!(
        options.language == Language::FSharp && options.calls_required,
        "--fsharp-profile requires --language fsharp --calls required"
    );
    ensure!(
        !options.measures && !options.twins,
        "F# measures, clones and twins have no accepted policy"
    );
    require_guard(std::env::consts::OS, std::env::consts::ARCH, SANDBOX)?;
    profile.validate()?;
    let state = if dirty {
        git::gather_worktree(&options.path, Language::FSharp)?
    } else {
        git::gather(&options.path, Language::FSharp)?
    };
    let files: BTreeMap<_, _> = if dirty {
        read_worktree_files(&state)?
    } else {
        read_snapshot_files(&state)?
    }
    .into_iter()
    .collect();
    let sources = profile.read_sources(&files)?;

    profile.verify_tools()?;
    let response = profile.run_helper(&sources)?;
    profile.verify_tools()?;
    let evidence: Evidence = serde_json::from_slice(&response).context("F# helper response")?;
    ensure!(
        evidence.schema == "fsharp-collect/1" && evidence.runtime == profile.runtime_version,
        "the F# helper ran on runtime {}, the profile pins {}",
        evidence.runtime,
        profile.runtime_version
    );

    let mut identity = SnapshotIdentity::build(
        Language::FSharp,
        state.identity.clone(),
        state.commit_sha.clone(),
        state.tree_sha.clone(),
        ToolVersions::default(),
        state.dirty,
    );
    identity.fsharp = Some(FSharpInputs {
        policy: FSHARP_POLICY.to_owned(),
        target_framework: profile.target_framework.clone(),
        language_version: profile.language_version.clone(),
        defines: profile.defines.clone(),
        compiler_version: evidence.compiler.clone(),
        runtime_version: evidence.runtime.clone(),
        project_sha256: profile.project_sha256(&files)?,
        runtime_sha256: profile.runtime.fingerprint()?,
        helper_sha256: profile.helper.fingerprint()?,
        system_sha256: profile.system_sha256()?,
        evidence_sha256: sha256_hex(&response),
    });
    let snapshot = Admission::new(identity, &files, &sources).admit(evidence)?;
    crate::validate::validate(&snapshot)?;
    git::verify_unchanged(&state).context("repository changed during F# extraction")?;
    Ok(snapshot)
}

impl FSharpProfile {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == "fsharp-profile/1",
            "unknown F# profile schema"
        );
        ensure!(
            self.defines.windows(2).all(|pair| pair[0] < pair[1])
                && self.defines.iter().all(|define| {
                    !define.is_empty()
                        && define
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_')
                }),
            "F# defines must be sorted, unique identifiers"
        );
        ensure!(
            self.language_version.split('.').count() == 2
                && self.language_version.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                }),
            "the F# language version must be a number such as 10.0, not a moving name"
        );
        ensure!(!self.sources.is_empty(), "the F# profile lists no source");
        let mut seen = BTreeSet::new();
        for path in &self.sources {
            ensure!(seen.insert(path), "F# source listed twice: {path}");
            ensure!(
                Path::new(path)
                    .extension()
                    .is_none_or(|extension| extension != "fsx"),
                "{path} is a script: scripts resolve their own references and are not supported"
            );
        }
        ensure!(
            !self.references.is_empty(),
            "the F# profile lists no reference"
        );
        let mut seen = BTreeSet::new();
        for reference in &self.references {
            ensure!(
                is_logical(&reference.path) && seen.insert(&reference.path),
                "F# reference names must be relative and unique: {}",
                reference.path
            );
        }
        Ok(())
    }

    fn verify_tools(&self) -> Result<()> {
        ensure!(
            self.system.is_empty() != cfg!(target_os = "linux"),
            "an F# profile pins system files on Linux and only there"
        );
        for (path, digest) in &self.system {
            let bytes = std::fs::read(path)
                .with_context(|| format!("read system file {}", path.display()))?;
            ensure!(
                sha256_hex(&bytes) == *digest,
                "system file changed: {}",
                path.display()
            );
        }
        let version = &self.runtime_version;
        ensure!(
            is_logical(version) && !version.contains('/'),
            "invalid F# runtime version"
        );
        // `dotnet` starts the newest host it finds, so only one may exist.
        self.runtime.verify(
            "dotnet",
            &[
                "host/fxr".to_owned(),
                format!("host/fxr/{version}"),
                format!("shared/Microsoft.NETCore.App/{version}"),
            ],
        )?;
        self.helper.verify("collect.dll", &[String::new()])
    }

    fn read_sources<'a>(
        &'a self,
        files: &'a BTreeMap<String, Vec<u8>>,
    ) -> Result<BTreeMap<&'a str, Source<'a>>> {
        self.sources
            .iter()
            .map(|path| {
                let bytes = files.get(path).with_context(|| {
                    format!("profile source is not in the F# inventory: {path}")
                })?;
                Ok((path.as_str(), Source::read(path, bytes)?))
            })
            .collect()
    }

    fn project_sha256(&self, files: &BTreeMap<String, Vec<u8>>) -> Result<String> {
        let sources: Vec<_> = self
            .sources
            .iter()
            .map(|path| (path, sha256_hex(&files[path])))
            .collect();
        let references: Vec<_> = self
            .references
            .iter()
            .map(|reference| (&reference.path, &reference.sha256))
            .collect();
        Ok(sha256_hex(&serde_json::to_vec(&json!({
            "target_framework": self.target_framework,
            "language_version": self.language_version,
            "defines": self.defines,
            "sources": sources,
            "references": references,
        }))?))
    }

    fn system_sha256(&self) -> Result<Option<String>> {
        if self.system.is_empty() {
            return Ok(None);
        }
        let files: Vec<_> = self
            .system
            .iter()
            .map(|(path, digest)| (path.file_name().and_then(|name| name.to_str()), digest))
            .collect();
        Ok(Some(sha256_hex(&serde_json::to_vec(&files)?)))
    }

    fn run_helper(&self, sources: &BTreeMap<&str, Source<'_>>) -> Result<Vec<u8>> {
        let ordered: Vec<_> = self
            .sources
            .iter()
            .map(|path| json!({"path": path, "text": sources[path.as_str()].compiled()}))
            .collect();
        let request = serde_json::to_vec(&json!({
            "schema": "fsharp-collect/1",
            "target_framework": self.target_framework,
            "language_version": self.language_version,
            "defines": self.defines,
            "sources": ordered,
            "references": self.references,
        }))?;
        let private = tempfile::tempdir()?;
        let home = private.path().canonicalize()?;
        #[cfg(target_os = "linux")]
        if std::env::consts::OS == "linux" {
            return self.run_on_linux(home, request);
        }
        let mut command = Command::new(SANDBOX);
        command
            .arg("-p")
            .arg(self.guard(&home)?)
            .arg(self.runtime.directory.join("dotnet"))
            .arg("exec")
            .arg(self.helper.directory.join("collect.dll"))
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("DOTNET_EnableDiagnostics", "0")
            .env("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1");
        run_bounded(&mut command, request)
    }

    #[cfg(target_os = "linux")]
    fn run_on_linux(&self, home: PathBuf, request: Vec<u8>) -> Result<Vec<u8>> {
        use crate::linux_process::{LinuxLaunch, OwnedLinuxChild};
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        let access = self.linux_access()?;
        let guard = crate::linux_guard::LinuxGuard::prepare_jit(
            &access.executables,
            &access.reads,
            &access.directories,
            &home,
        )?;
        let environment = [
            ("HOME", home.as_os_str()),
            ("TMPDIR", home.as_os_str()),
            ("DOTNET_EnableDiagnostics", "0".as_ref()),
            ("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1".as_ref()),
            // Otherwise the runtime maps its code twice through a memory file,
            // which the guard denies.
            ("DOTNET_EnableWriteXorExecute", "0".as_ref()),
            // OpenSSL stops on a configuration it may not read, not on none.
            ("OPENSSL_CONF", "/nonexistent".as_ref()),
        ];
        let mut child = OwnedLinuxChild::spawn_guarded(
            LinuxLaunch {
                executable: self.runtime.directory.join("dotnet"),
                arguments: vec![
                    "exec".into(),
                    self.helper.directory.join("collect.dll").into(),
                ],
                environment: environment
                    .into_iter()
                    .map(|(name, value)| (name.into(), value.to_owned()))
                    .collect(),
                directory: home,
            },
            guard,
        )
        .context("start the F# helper under the Linux guard")?;
        let io = child.take_stdio().context(
            "the F# helper stopped at once; the profile may lack a system library it loads",
        )?;
        exchange(io.stdin, io.stdout, io.stderr, request, |deadline| {
            let finished = child.wait_for_exit(deadline);
            // Kills what still runs and reaps; an exited child keeps its status.
            let status = child.terminate()?;
            match finished {
                Ok(()) => Ok(Some(status)),
                Err(_) if Instant::now() >= deadline => Ok(None),
                Err(error) => Err(error),
            }
        })
    }

    /// Everything the Linux guard lets the helper open, besides its private
    /// directory, `/dev/urandom` and its own memory map.
    #[cfg(target_os = "linux")]
    fn linux_access(&self) -> Result<LinuxAccess> {
        let loader = Path::new(LOADER)
            .canonicalize()
            .context("find the Linux program loader")?;
        ensure!(
            self.system.contains_key(&loader),
            "the F# profile does not pin the program loader {}",
            loader.display()
        );
        let runtime = &self.runtime.directory;
        let helper = &self.helper.directory;
        let program = runtime.join("dotnet");
        let reads: BTreeSet<_> = self
            .references
            .iter()
            .map(|reference| reference.physical.clone())
            .chain(self.runtime.files.keys().map(|path| runtime.join(path)))
            .chain(self.helper.files.keys().map(|path| helper.join(path)))
            .chain(self.system.keys().cloned())
            .filter(|path| *path != program && *path != loader)
            .collect();
        Ok(LinuxAccess {
            executables: vec![program, loader],
            reads: reads.into_iter().collect(),
            directories: vec![
                runtime.join("host/fxr"),
                runtime.join("shared/Microsoft.NETCore.App"),
                helper.clone(),
            ],
        })
    }

    /// The sandbox policy of the helper. It denies by default, so the network,
    /// other programs, new processes and system services need no rule. The
    /// arguments of other processes do: macOS gives them out unless a policy
    /// denies `process-info*` by name. The runtime does not start without the four hardware values, the
    /// metadata of the directories above its files, and a listing of three
    /// directories in which it looks for files.
    fn guard(&self, home: &Path) -> Result<String> {
        let runtime = &self.runtime.directory;
        let helper = &self.helper.directory;
        let mut reads: BTreeSet<PathBuf> = self
            .references
            .iter()
            .map(|reference| reference.physical.clone())
            .chain(self.runtime.files.keys().map(|path| runtime.join(path)))
            .chain(self.helper.files.keys().map(|path| helper.join(path)))
            .chain([
                runtime.join("host/fxr"),
                runtime.join("shared/Microsoft.NETCore.App"),
                helper.clone(),
            ])
            .collect();
        for path in &reads {
            // The sandbox matches real paths, so a link would be denied later.
            ensure!(
                path.canonicalize()
                    .with_context(|| format!("find pinned input {}", path.display()))?
                    == *path,
                "a pinned input is reached through a link: {}",
                path.display()
            );
        }
        let ancestors: BTreeSet<_> = reads
            .iter()
            .flat_map(|path| path.ancestors().skip(1))
            .chain(home.ancestors().skip(1))
            .map(Path::to_owned)
            .collect();
        reads.extend(SYSTEM_READS.map(PathBuf::from));
        let program = quoted(&runtime.join("dotnet"))?;
        let home = quoted(home)?;
        Ok(format!(
            "(version 1)(deny default)\
             (deny process-info*)(allow process-info* (target self))\
             (allow sysctl-read (sysctl-name \"hw.memsize\" \"hw.ncpu\" \"hw.pagesize\" \"hw.pagesize_compat\"))\
             (allow process-exec (literal {program}))\
             (allow file-read-metadata{})\
             (allow file-read*{})\
             (allow file-read* file-write* (subpath {home}))",
            literals(&ancestors)?,
            literals(&reads)?,
        ))
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq, Eq)]
struct LinuxAccess {
    executables: Vec<PathBuf>,
    reads: Vec<PathBuf>,
    directories: Vec<PathBuf>,
}

/// The hosts whose guard has passed the probe. The Linux guard then checks the
/// kernel and the caller's identity itself, before the helper starts.
fn require_guard(system: &str, architecture: &str, sandbox: &str) -> Result<()> {
    match (system, architecture) {
        ("macos", "aarch64") => ensure!(
            Path::new(sandbox).is_file(),
            "F# extraction needs the macOS sandbox ({sandbox})"
        ),
        ("linux", "aarch64") => {}
        _ => bail!(
            "F# extraction runs only on macOS and Linux on arm64: \
             no guard has been tested on {system} {architecture}"
        ),
    }
    Ok(())
}

/// The sandbox reads JSON strings, except for escaped control characters.
fn quoted(path: &Path) -> Result<String> {
    let text = path.to_str().context("sandbox path is not UTF-8")?;
    ensure!(
        !text.contains(char::is_control),
        "sandbox path has a control character: {text:?}"
    );
    Ok(serde_json::to_string(text)?)
}

fn literals(paths: &BTreeSet<PathBuf>) -> Result<String> {
    paths
        .iter()
        .map(|path| Ok(format!(" (literal {})", quoted(path)?)))
        .collect()
}

impl PinnedFiles {
    /// Every pinned file has its content, `entry` is one of them, and each
    /// `closed` directory holds pinned files only, so a process started from
    /// `entry` cannot load a file nobody pinned.
    fn verify(&self, entry: &str, closed: &[String]) -> Result<()> {
        ensure!(self.files.contains_key(entry), "{entry} is not pinned");
        for (path, digest) in &self.files {
            ensure!(is_logical(path), "invalid pinned path: {path}");
            let bytes = std::fs::read(self.directory.join(path))
                .with_context(|| format!("read pinned file {path}"))?;
            ensure!(sha256_hex(&bytes) == *digest, "pinned file changed: {path}");
        }
        for directory in closed {
            for item in std::fs::read_dir(self.directory.join(directory))? {
                let name = item?.file_name();
                let name = name.to_str().context("pinned file name")?;
                let path = if directory.is_empty() {
                    name.to_owned()
                } else {
                    format!("{directory}/{name}")
                };
                ensure!(
                    self.files.contains_key(&path) || closed.contains(&path),
                    "unpinned file beside pinned ones: {path}"
                );
            }
        }
        Ok(())
    }

    fn fingerprint(&self) -> Result<String> {
        Ok(sha256_hex(&serde_json::to_vec(&self.files)?))
    }
}

fn is_logical(path: &str) -> bool {
    !path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn run_bounded(command: &mut Command, request: Vec<u8>) -> Result<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("start the F# helper")?;
    let stdin = child.stdin.take().context("helper stdin")?;
    let stdout = child.stdout.take().context("helper stdout")?;
    let stderr = child.stderr.take().context("helper stderr")?;
    exchange(stdin, stdout, stderr, request, |deadline| {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                child.kill()?;
                child.wait()?;
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })
}

/// Sends the request and reads the answer. `finish` waits for the helper and
/// ends it at the deadline, for which it gives no status.
fn exchange(
    mut stdin: impl Write + Send + 'static,
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
    request: Vec<u8>,
    finish: impl FnOnce(Instant) -> Result<Option<ExitStatus>>,
) -> Result<Vec<u8>> {
    let read = |stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stream
                .take(RESPONSE_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes)
        })
    };
    let writer = std::thread::spawn(move || stdin.write_all(&request));
    let stdout = read(Box::new(stdout));
    let stderr = read(Box::new(stderr));
    let status = finish(Instant::now() + TIMEOUT)?
        .with_context(|| format!("the F# helper did not finish in {} s", TIMEOUT.as_secs()))?;
    let written = writer.join().expect("helper writer");
    let output = stdout.join().expect("helper reader")?;
    let errors = stderr.join().expect("helper reader")?;
    let errors = String::from_utf8_lossy(&errors);
    ensure!(
        status.code().is_some(),
        "the F# helper was stopped by {status}: {}",
        errors.trim()
    );
    ensure!(status.success(), "F# helper: {}", errors.trim());
    written.context("send the F# request")?;
    ensure!(
        output.len() as u64 <= RESPONSE_LIMIT,
        "F# helper response is too large"
    );
    Ok(output)
}

/// One source file whose compiler positions map to exact bytes.
struct Source<'a> {
    text: &'a str,
    /// Bytes of the byte order mark, which the compiler does not count.
    mark: usize,
    line_starts: Vec<usize>,
}

impl<'a> Source<'a> {
    fn read(path: &str, bytes: &'a [u8]) -> Result<Self> {
        let text =
            std::str::from_utf8(bytes).with_context(|| format!("{path} is not UTF-8 text"))?;
        let mark = text.len() - text.trim_start_matches('\u{feff}').len();
        ensure!(
            mark <= '\u{feff}'.len_utf8(),
            "{path} starts with two byte order marks"
        );
        ensure!(
            !text.replace("\r\n", "\n").contains('\r'),
            "{path} has a bare carriage return, which shifts compiler positions"
        );
        for line in text[mark..].lines() {
            let directive = line.trim_start().strip_prefix('#').map(str::trim_start);
            ensure!(
                !directive.is_some_and(|rest| {
                    let number = rest.strip_prefix("line").unwrap_or(rest);
                    number
                        .split_whitespace()
                        .next()
                        .is_some_and(|word| word.bytes().all(|byte| byte.is_ascii_digit()))
                }),
                "{path} has a #line directive, which changes compiler positions"
            );
        }
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        Ok(Self {
            text,
            mark,
            line_starts,
        })
    }

    /// What the compiler reads: the file without its byte order mark.
    fn compiled(&self) -> &'a str {
        &self.text[self.mark..]
    }

    /// The byte offset and byte column in the file of a compiler position.
    fn offset(&self, line: usize, column: usize) -> Option<(usize, usize)> {
        let start = *self.line_starts.get(line.checked_sub(1)?)?;
        let mark = if start == 0 { self.mark } else { 0 };
        let line = self.text[start + mark..].split('\n').next()?;
        let mut units = 0;
        for (bytes, character) in line.char_indices() {
            if units >= column {
                return (units == column).then_some((start + mark + bytes, mark + bytes));
            }
            units += character.len_utf16();
        }
        (units == column).then_some((start + mark + line.len(), mark + line.len()))
    }
}

/// A name without the marks that change between declaration and use:
/// ``spaced name``, `(+.)` and the `~` of a prefix operator.
fn plain_name(text: &str) -> &str {
    text.trim_matches(['`', '(', ')', ' '])
        .trim_start_matches('~')
}

struct Admission<'a> {
    identity: SnapshotIdentity,
    files: &'a BTreeMap<String, Vec<u8>>,
    sources: &'a BTreeMap<&'a str, Source<'a>>,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl<'a> Admission<'a> {
    const fn new(
        identity: SnapshotIdentity,
        files: &'a BTreeMap<String, Vec<u8>>,
        sources: &'a BTreeMap<&'a str, Source<'a>>,
    ) -> Self {
        Self {
            identity,
            files,
            sources,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn admit(mut self, evidence: Evidence) -> Result<Snapshot> {
        let mut counts = evidence.counts;
        let mut count = |name: &str| *counts.entry(name.to_owned()).or_default() += 1;
        for (path, bytes) in self.files {
            self.file_node(path, bytes);
            if Path::new(path).extension().is_some_and(|e| e == "fsx") {
                count("fsharp_script_files");
            } else if !self.sources.contains_key(path.as_str()) {
                count("fsharp_unprofiled_files");
            }
        }
        let (names, callables) = self.definitions(&evidence.definitions)?;

        let mut call_sites = Vec::new();
        for site in &evidence.sites {
            let (span, text) = self.source_text(&site.at)?;
            let names_target = match &site.target {
                Some(target) => plain_name(text).ends_with(plain_name(self.source_text(target)?.1)),
                None => true,
            };
            let category = match site.kind {
                _ if !names_target => {
                    count("fsharp_unmatched_names");
                    CallSiteCategory::Unsupported
                }
                SiteKind::Direct => {
                    let target = site.target.as_ref().and_then(|target| names.get(target));
                    let owner = site.owner.as_ref().and_then(|owner| callables.get(owner));
                    if let (Some(&target), Some(&owner)) = (target, owner) {
                        self.edge(EdgeKind::Calls, owner, target, &site.at.path, span);
                        CallSiteCategory::Resolved
                    } else {
                        CallSiteCategory::Unsupported
                    }
                }
                SiteKind::Partial | SiteKind::Value => CallSiteCategory::Candidate,
                SiteKind::Quoted
                | SiteKind::Unconfirmed
                | SiteKind::Indirect
                | SiteKind::Member => CallSiteCategory::Unsupported,
                SiteKind::Core => CallSiteCategory::StandardLibrary,
                SiteKind::External => CallSiteCategory::ExternalCrate,
            };
            if names_target
                && category != CallSiteCategory::Resolved
                && let Some(name) = site.kind.withheld_as()
            {
                count(name);
            }
            call_sites.push(CallSite {
                rel_path: site.at.path.clone(),
                span,
                raw_name: text.to_owned(),
                category,
                arguments: Vec::new(),
            });
        }
        let key = |site: &CallSite| {
            (
                site.rel_path.clone(),
                site.span.start_byte,
                site.span.end_byte,
            )
        };
        call_sites.sort_by_key(key);
        ensure!(
            call_sites
                .windows(2)
                .all(|pair| key(&pair[0]) != key(&pair[1])),
            "the compiler reported one F# site twice"
        );

        sort_nodes(&mut self.nodes);
        sort_edges(&mut self.edges);
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(path, bytes)| FileRecord {
                rel_path: path.clone(),
                sha256: sha256_hex(bytes),
                byte_len: bytes.len(),
            })
            .collect();
        let report = build_report(&files, &self.nodes, &self.edges, &call_sites, 0, 0, counts);
        Ok(Snapshot {
            php: None,
            identity: self.identity,
            files,
            nodes: self.nodes,
            edges: self.edges,
            call_sites,
            measures: Vec::new(),
            file_measures: Vec::new(),
            clone_groups: Vec::new(),
            twin_pairs: Vec::new(),
            report,
        }
        .sealed())
    }

    /// Adds a node per definition. Returns the node at each declared name, and
    /// the function that owns each body.
    #[allow(clippy::type_complexity)]
    fn definitions<'e>(
        &mut self,
        definitions: &'e [Definition],
    ) -> Result<(BTreeMap<&'e Location, usize>, BTreeMap<&'e Location, usize>)> {
        let mut names = BTreeMap::new();
        let mut callables = BTreeMap::new();
        let mut containers = BTreeMap::new();
        for definition in definitions {
            let kind = match definition.kind.as_str() {
                "module" => NodeKind::Module,
                "union" => NodeKind::Type(TypeKind::Union),
                "union_case" => NodeKind::UnionCase,
                "function" => NodeKind::Function,
                other => bail!("unknown F# definition kind {other}"),
            };
            let path = definition.at.path.as_str();
            let (_, written) = self.source_text(&definition.at)?;
            let name = written.trim_matches(['`', '(', ')', ' ']);
            ensure!(
                name == definition.name || definition.name.starts_with("op_"),
                "the compiler names {} where the source says {written}",
                definition.name
            );
            let (span, _) = self.source_text(&definition.body)?;
            let index = self.nodes.len();
            let mut id = node_id(Language::FSharp, kind, path, &definition.scope, name);
            if self.nodes.iter().any(|node| node.id == id) {
                id = node_id_disambiguated(
                    Language::FSharp,
                    kind,
                    path,
                    &definition.scope,
                    name,
                    span.start_byte,
                );
            }
            self.nodes.push(Node {
                python: None,
                id,
                kind,
                name: name.to_owned(),
                symbol_key: symbol_key(Language::FSharp, path, &definition.scope, name),
                provenance: self.provenance(path, span),
            });
            let container = containers
                .get(&(path, definition.scope.clone()))
                .copied()
                .unwrap_or_else(|| self.file_index(path));
            self.edge(EdgeKind::Contains, container, index, path, span);
            // The signature declares the same symbol. It is a second location
            // of this node, not a second node.
            if let Some(signature) = &definition.signature {
                let (span, declared) = self.source_text(signature)?;
                ensure!(declared == written, "signature and implementation differ");
                let file = self.file_index(&signature.path);
                self.edge(EdgeKind::Implements, index, file, &signature.path, span);
            }
            if matches!(kind, NodeKind::Module | NodeKind::Type(_)) {
                let mut scope = definition.scope.clone();
                scope.push(name.to_owned());
                containers.insert((path, scope), index);
            }
            if kind == NodeKind::Function {
                callables.insert(&definition.body, index);
            }
            ensure!(
                names.insert(&definition.at, index).is_none(),
                "the compiler reported one F# definition twice"
            );
        }
        Ok((names, callables))
    }

    fn file_node(&mut self, path: &str, bytes: &[u8]) {
        let lines = bytes.split(|byte| *byte == b'\n').count() - 1;
        let column = bytes
            .iter()
            .rev()
            .take_while(|byte| **byte != b'\n')
            .count();
        let span = Span::from_ts(0, bytes.len(), (0, 0), (lines, column));
        self.nodes.push(Node {
            python: None,
            id: node_id(Language::FSharp, NodeKind::File, path, &[], ""),
            kind: NodeKind::File,
            name: path.to_owned(),
            symbol_key: format!("{}file:{path}", Language::FSharp.id_prefix()),
            provenance: self.provenance(path, span),
        });
    }

    /// File nodes come first, in inventory order.
    fn file_index(&self, path: &str) -> usize {
        self.files
            .keys()
            .position(|file| file == path)
            .expect("source_text checked the path")
    }

    fn source_text(&self, at: &Location) -> Result<(Span, &'a str)> {
        let source = self.sources.get(at.path.as_str()).with_context(|| {
            format!("the compiler named a file outside the profile: {}", at.path)
        })?;
        let range = source
            .offset(at.start_line, at.start_column)
            .zip(source.offset(at.end_line, at.end_column))
            .filter(|(start, end)| start.0 < end.0);
        let Some(((start, start_col), (end, end_col))) = range else {
            bail!("invalid compiler range in {}:{}", at.path, at.start_line);
        };
        let span = Span::from_ts(
            start,
            end,
            (at.start_line - 1, start_col),
            (at.end_line - 1, end_col),
        );
        Ok((span, &source.text[start..end]))
    }

    fn edge(&mut self, kind: EdgeKind, from: usize, to: usize, path: &str, span: Span) {
        let (from, to) = (self.nodes[from].id.clone(), self.nodes[to].id.clone());
        self.edges.push(Edge {
            id: edge_id(kind, &from, &to, span.start_byte),
            kind,
            from,
            to,
            provenance: self.provenance(path, span),
        });
    }

    fn provenance(&self, path: &str, span: Span) -> Provenance {
        Provenance {
            repository: self.identity.repository.id.clone(),
            commit_sha: self.identity.commit_sha.clone(),
            rel_path: path.to_owned(),
            span,
            file_hash: sha256_hex(&self.files[path]),
            extractor_version: self.identity.extractor_version.clone(),
            fact_source: FactSource::FSharpCompiler,
            confidence: u8::MAX,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_without_a_tested_guard_is_refused() {
        let present = std::env::current_exe().unwrap();
        let present = present.to_str().unwrap();
        require_guard("macos", "aarch64", present).unwrap();
        require_guard("linux", "aarch64", "").unwrap();
        let absent = "/nonexistent/sandbox-exec";
        for (system, architecture, sandbox, reason) in [
            ("macos", "aarch64", absent, "needs the macOS sandbox"),
            ("macos", "x86_64", present, "no guard has been tested"),
            ("linux", "x86_64", present, "no guard has been tested"),
            ("windows", "x86_64", present, "no guard has been tested"),
            ("windows", "aarch64", present, "no guard has been tested"),
        ] {
            let error = require_guard(system, architecture, sandbox).unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
    }

    /// Every path taken from the profile, so that a wider list fails here. What
    /// each path allows is the guard's part, which the probe tests.
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    #[test]
    fn the_linux_guard_opens_only_the_listed_paths() {
        let loader = Path::new(LOADER).canonicalize().unwrap();
        let pinned = |directory: &str, files: &[&str]| PinnedFiles {
            directory: directory.into(),
            files: files
                .iter()
                .map(|file| ((*file).to_owned(), String::new()))
                .collect(),
        };
        let mut profile = FSharpProfile {
            schema: String::new(),
            target_framework: String::new(),
            language_version: String::new(),
            runtime_version: String::new(),
            defines: Vec::new(),
            sources: Vec::new(),
            references: vec![Reference {
                path: "Core.dll".into(),
                physical: "/ref/Core.dll".into(),
                sha256: String::new(),
            }],
            runtime: pinned("/net", &["dotnet", "host/fxr/1/a"]),
            helper: pinned("/helper", &["collect.dll"]),
            system: [loader.clone(), "/usr/lib/libc.so.6".into()]
                .map(|path| (path, String::new()))
                .into(),
        };
        let paths = |paths: &[&str]| -> Vec<PathBuf> { paths.iter().map(PathBuf::from).collect() };
        assert_eq!(
            profile.linux_access().unwrap(),
            LinuxAccess {
                executables: vec!["/net/dotnet".into(), loader.clone()],
                reads: paths(&[
                    "/helper/collect.dll",
                    "/net/host/fxr/1/a",
                    "/ref/Core.dll",
                    "/usr/lib/libc.so.6",
                ]),
                directories: paths(&[
                    "/net/host/fxr",
                    "/net/shared/Microsoft.NETCore.App",
                    "/helper",
                ]),
            }
        );
        profile.system.remove(&loader);
        let error = profile.linux_access().unwrap_err().to_string();
        assert!(error.contains("does not pin the program loader"), "{error}");
    }

    /// Every permission of the helper, so that a wider policy fails here.
    #[test]
    fn the_guard_allows_only_the_listed_paths() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let pinned = |directory: &str, files: &[&str]| {
            let directory = root.join(directory);
            for file in files {
                let path = directory.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "").unwrap();
            }
            PinnedFiles {
                directory,
                files: files
                    .iter()
                    .map(|file| ((*file).to_owned(), String::new()))
                    .collect(),
            }
        };
        std::fs::write(root.join("Core.dll"), "").unwrap();
        let mut profile = FSharpProfile {
            schema: String::new(),
            target_framework: String::new(),
            language_version: String::new(),
            runtime_version: String::new(),
            defines: Vec::new(),
            sources: Vec::new(),
            references: vec![Reference {
                path: "Core.dll".into(),
                physical: root.join("Core.dll"),
                sha256: String::new(),
            }],
            runtime: pinned(
                "net",
                &["dotnet", "host/fxr/1/a", "shared/Microsoft.NETCore.App/1/b"],
            ),
            helper: pinned("helper", &["collect.dll"]),
            system: BTreeMap::new(),
        };
        let home = Path::new("/home \"x\"/state");
        let below = |paths: &[&str]| -> BTreeSet<PathBuf> {
            paths.iter().map(|path| root.join(path)).collect()
        };
        let mut metadata = below(&[
            "net",
            "net/host",
            "net/host/fxr",
            "net/host/fxr/1",
            "net/shared",
            "net/shared/Microsoft.NETCore.App",
            "net/shared/Microsoft.NETCore.App/1",
            "helper",
        ]);
        metadata.extend(root.ancestors().map(Path::to_owned));
        metadata.insert("/home \"x\"".into());
        let mut reads = below(&[
            "Core.dll",
            "helper",
            "helper/collect.dll",
            "net/dotnet",
            "net/host/fxr",
            "net/host/fxr/1/a",
            "net/shared/Microsoft.NETCore.App",
            "net/shared/Microsoft.NETCore.App/1/b",
        ]);
        reads.insert("/".into());
        reads.insert("/System/Library/CoreServices/SystemVersion.plist".into());
        let listed = |paths: &BTreeSet<PathBuf>| -> String {
            paths.iter().fold(String::new(), |list, path| {
                let path = path.to_str().unwrap().replace('"', "\\\"");
                list + " (literal \"" + &path + "\")"
            })
        };
        assert_eq!(
            profile.guard(home).unwrap(),
            [
                "(version 1)(deny default)".to_owned(),
                "(deny process-info*)(allow process-info* (target self))".to_owned(),
                r#"(allow sysctl-read (sysctl-name "hw.memsize" "hw.ncpu" "hw.pagesize" "hw.pagesize_compat"))"#
                    .to_owned(),
                format!(
                    "(allow process-exec (literal \"{}/net/dotnet\"))",
                    root.display()
                ),
                format!("(allow file-read-metadata{})", listed(&metadata)),
                format!("(allow file-read*{})", listed(&reads)),
                r#"(allow file-read* file-write* (subpath "/home \"x\"/state"))"#.to_owned(),
            ]
            .concat()
        );

        let error = profile.guard(Path::new("/home/a\u{7}b")).unwrap_err();
        assert!(error.to_string().contains("control character"), "{error}");

        #[cfg(unix)]
        {
            let link = root.join("link.dll");
            std::os::unix::fs::symlink(root.join("Core.dll"), &link).unwrap();
            profile.references[0].physical = link;
            let error = profile.guard(home).unwrap_err().to_string();
            assert!(error.contains("through a link"), "{error}");
        }
    }
}
