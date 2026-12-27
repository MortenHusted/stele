//! F# proof of concept against the pinned compiler, plus the v10 contract it
//! must leave alone. The compiler tests need prepared tools:
//!
//! ```sh
//! toolchain/fsharp/prepare.sh DOTNET_ROOT 10.0.402 10.0.13 HELPER_DIR
//! CODEMAP_FSHARP_DOTNET=DOTNET_ROOT CODEMAP_FSHARP_HELPER=HELPER_DIR \
//!   cargo test -p codemap --test fsharp_poc -- --ignored
//! ```

use std::collections::BTreeSet;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use codemap::schema::{CallSiteCategory, EdgeKind, FactSource, Language, NodeKind, Snapshot};
use codemap::{ExtractOptions, FSharpProfile, extract, extract_fsharp, to_json, validate};

const SOURCES: [&str; 3] = ["src/Shapes.fsi", "src/Shapes.fs", "src/Program.fs"];

fn fixture() -> tempfile::TempDir {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fsharp");
    let mut files = vec!["scripts/explore.fsx"];
    files.extend(SOURCES);
    let files: Vec<_> = files
        .into_iter()
        .map(|path| (path, std::fs::read_to_string(source.join(path)).unwrap()))
        .collect();
    repository(&files)
}

fn repository(files: &[(&str, String)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
                .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
                .status()
                .unwrap()
                .success()
        );
    }
    dir
}

fn prepared() -> &'static FSharpProfile {
    static PROFILE: OnceLock<FSharpProfile> = OnceLock::new();
    PROFILE.get_or_init(|| {
        let helper = PathBuf::from(std::env::var_os("CODEMAP_FSHARP_HELPER").expect("helper"));
        profile_for(&helper)
    })
}

fn profile_for(helper: &Path) -> FSharpProfile {
    let root = PathBuf::from(std::env::var_os("CODEMAP_FSHARP_DOTNET").expect(".NET root"));
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../toolchain/fsharp/profile.py");
    let output = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args([root.as_os_str(), "10.0.402".as_ref(), "10.0.13".as_ref()])
        .arg(helper)
        .args(["10.0", ""])
        .args(SOURCES)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn options(root: &Path) -> ExtractOptions {
    ExtractOptions {
        path: root.to_owned(),
        calls_required: true,
        language: Language::FSharp,
        measures: false,
        twins: false,
    }
}

fn refusal(root: &Path, profile: &FSharpProfile) -> String {
    format!(
        "{:#}",
        extract_fsharp(&options(root), true, profile).unwrap_err()
    )
}

/// `caller -> callee` by short name, for every call edge.
fn calls(snapshot: &Snapshot) -> BTreeSet<String> {
    let short = |id: &str| id.rsplit("::").next().unwrap().to_owned();
    snapshot
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Calls)
        .map(|edge| format!("{} -> {}", short(&edge.from), short(&edge.to)))
        .collect()
}

fn sites(snapshot: &Snapshot, category: CallSiteCategory) -> Vec<(u32, &str)> {
    snapshot
        .call_sites
        .iter()
        .filter(|site| site.category == category)
        .map(|site| (site.span.start_line, site.raw_name.as_str()))
        .collect()
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn direct_calls_are_edges_and_function_values_are_not() {
    let repo = fixture();
    let snapshot = extract_fsharp(&options(repo.path()), false, prepared()).unwrap();
    assert_eq!(
        calls(&snapshot),
        [
            "area -> square",
            "backward -> area",
            "choose -> scale",
            "direct -> area",
            "nested -> area",
            "piped -> area",
            "piped -> scale",
            "qualified -> area",
            "unicode -> area",
        ]
        .map(str::to_owned)
        .into()
    );
    assert_eq!(
        sites(&snapshot, CallSiteCategory::Candidate),
        [
            (9, "scale"),
            (10, "area"),
            (11, "scale"),
            (11, "area"),
            (15, "area")
        ]
    );
    assert_eq!(
        sites(&snapshot, CallSiteCategory::Unsupported),
        [(12, "f"), (16, "measure"), (19, "area"), (20, "area")]
    );
    let observed = &snapshot.report.observations;
    for (name, count) in [
        ("fsharp_partial_applications", 2),
        ("fsharp_function_value_uses", 3),
        ("fsharp_indirect_calls", 2),
        ("fsharp_quoted_uses", 1),
        ("fsharp_direct_calls_outside_functions", 1),
        ("fsharp_script_files", 1),
        ("fsharp_union_case_constructions", 4),
    ] {
        assert_eq!(observed.get(name), Some(&count), "{name}: {observed:?}");
    }
    let sources: BTreeSet<_> = snapshot
        .edges
        .iter()
        .map(|edge| edge.provenance.fact_source.tag())
        .collect();
    assert_eq!(sources, [FactSource::FSharpCompiler.tag()].into());
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn a_signature_is_a_second_location_of_one_node() {
    let repo = fixture();
    let snapshot = extract_fsharp(&options(repo.path()), false, prepared()).unwrap();
    let area: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| node.name == "area")
        .collect();
    assert_eq!(area.len(), 1);
    assert_eq!(area[0].provenance.rel_path, "src/Shapes.fs");
    let declared: Vec<_> = snapshot
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Implements && edge.from == area[0].id)
        .collect();
    assert_eq!(declared.len(), 1);
    assert_eq!(declared[0].to, "fsharp:file:src/Shapes.fsi");
    assert_eq!(declared[0].provenance.span.start_line, 8);
    let text = std::fs::read_to_string(repo.path().join("src/Shapes.fsi")).unwrap();
    let span = declared[0].provenance.span;
    assert_eq!(&text[span.start_byte..span.end_byte], "area");

    let cases: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::UnionCase)
        .map(|node| (node.symbol_key.as_str(), node.provenance.span.start_line))
        .collect();
    assert_eq!(
        cases,
        [
            ("fsharp:src/Shapes.fs#Demo::Shapes::Shape::Circle", 5),
            ("fsharp:src/Shapes.fs#Demo::Shapes::Shape::Square", 6)
        ]
    );
    let extensions: BTreeSet<_> = snapshot
        .files
        .iter()
        .map(|file| file.rel_path.rsplit('.').next().unwrap())
        .collect();
    assert_eq!(extensions, ["fs", "fsi", "fsx"].into());
    assert!(
        !snapshot
            .nodes
            .iter()
            .any(|node| node.kind != NodeKind::File && node.id.contains(".fsi#"))
    );
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn each_profile_repeats_exactly_and_a_define_changes_the_facts_and_the_id() {
    let repo = fixture();
    let plain = prepared().clone();
    let mut fast = plain.clone();
    fast.defines = vec!["FAST".to_owned()];
    let snapshots = [&plain, &fast].map(|profile| {
        let first = extract_fsharp(&options(repo.path()), false, profile).unwrap();
        let second = extract_fsharp(&options(repo.path()), false, profile).unwrap();
        let json = to_json(&first).unwrap();
        assert_eq!(json, to_json(&second).unwrap());
        let read: Snapshot = serde_json::from_str(&json).unwrap();
        validate(&read).unwrap();
        assert_eq!(to_json(&read).unwrap(), json);
        for physical in [&profile.runtime.directory, &profile.helper.directory] {
            assert!(!json.contains(physical.to_str().unwrap()));
        }
        first
    });
    let [plain, fast] = snapshots;
    assert_eq!(plain.identity.tree_sha, fast.identity.tree_sha);
    assert_ne!(plain.identity.snapshot_id, fast.identity.snapshot_id);
    assert!(calls(&plain).contains("choose -> scale"));
    assert!(!calls(&plain).contains("choose -> area"));
    assert!(calls(&fast).contains("choose -> area"));
    assert!(!calls(&fast).contains("choose -> scale"));
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn names_that_only_look_like_calls_stay_unproven() {
    let text = "module Edge
let loop n = n
let add a b = a + b
let curried (a: int) : int -> int = add a
module Shadow =
    let (|>) (x: int) (f: int -> int) = 0
    let shadowed x = x |> loop
let localShadow x =
    let loop y = y
    loop x
let parameter (add: int -> int) = add 1
let named () = nameof loop
let chosen x = (if x then loop else loop) 1
let composed x = (loop >> loop) x
let extra a b = curried a b
type Box(seed: int) =
    member _.Get() = add seed 1
let throughMember (b: Box) = b.Get()
let explicit x = List.map (add 1) [ x ]
let piped x = x |> (loop)
";
    let repo = repository(&[("Edge.fs", text.to_owned())]);
    let mut profile = prepared().clone();
    profile.sources = vec!["Edge.fs".to_owned()];
    let snapshot = extract_fsharp(&options(repo.path()), false, &profile).unwrap();
    assert_eq!(
        calls(&snapshot),
        ["extra -> curried", "piped -> loop", "shadowed -> |>"]
            .map(str::to_owned)
            .into()
    );
    let unsupported = sites(&snapshot, CallSiteCategory::Unsupported);
    for site in [
        (10, "loop"),
        (11, "add"),
        (13, "(if x then loop else loop)"),
        (14, "(loop >> loop)"),
        (17, "add"),
        (18, "b.Get"),
    ] {
        assert!(unsupported.contains(&site), "{site:?}: {unsupported:?}");
    }
    assert_eq!(
        snapshot.report.observations.get("fsharp_applied_results"),
        Some(&1)
    );
}

fn extract_text(text: &str, defines: &[&str]) -> anyhow::Result<Snapshot> {
    let repo = repository(&[("Edge.fs", text.to_owned())]);
    let mut profile = prepared().clone();
    profile.sources = vec!["Edge.fs".to_owned()];
    profile.defines = defines.iter().map(ToString::to_string).collect();
    extract_fsharp(&options(repo.path()), false, &profile)
}

/// The compiler erases or quotes these arguments, though the source shows an
/// ordinary application.
#[test]
#[ignore = "needs the prepared F# compiler"]
fn an_erased_or_quoted_argument_is_not_a_call() {
    let text = "module Edge
open System
open System.Linq
open System.Linq.Expressions
open Microsoft.FSharp.Quotations
let f x = x + 1
let asserted x = assert (f x > 0)
let debugged x = Diagnostics.Debug.WriteLine(f x)
let inside x = f (f x)
type Q =
    static member M(e: Expression<Func<int, int>>) = ignore e
    static member R([<ReflectedDefinition>] e: Expr<int>) = ignore e
let linq () = Q.M(fun x -> f x)
let reflected () = Q.R(f 1)
let queried (s: IQueryable<int>) = query { for x in s do where (f x > 0); select x }
";
    let release = extract_text(text, &[]).unwrap();
    assert_eq!(calls(&release), ["inside -> f".to_owned()].into());
    let withheld = &release.report.observations["fsharp_unconfirmed_calls"];
    assert_eq!(*withheld, 5);
    let debug = extract_text(text, &["DEBUG"]).unwrap();
    assert_eq!(
        calls(&debug),
        ["asserted -> f", "debugged -> f", "inside -> f"]
            .map(str::to_owned)
            .into()
    );
}

/// Marked places in the source: `@` is a call in every build, `!` a call the
/// compiler erases without DEBUG, and `~` a use that is no call of its own.
/// The `~` in `annotated` and `annotatedLog` do run their function, through a
/// type annotation the adapter does not model, so they must stay unproven.
#[test]
#[ignore = "needs the prepared F# compiler"]
fn an_erased_call_does_not_borrow_the_call_around_it() {
    let marked = "module Edge
open System.Diagnostics
let add a b = a + b
let one x = x + 1
let outer x = ~add (assert (!add 1 2 > 0); x)
let logged x = ~add (Debug.WriteLine(!add 1 2); x)
let mapped xs = List.map (~add (assert (!add 1 2 > 0); 1)) xs
let composed x = (~add (assert (!add 1 2 > 0); 1) >> ~one) x
let annotated x = (~one : int -> int) (assert (!one 1 > 0); x)
let annotatedLog x = (~add : int -> int -> int) (Debug.WriteLine(!add 1 2); 1) x
let kept x = @add (@add 1 2) x
let around x = @one (assert (!one 1 > 0); x)
";
    let mut text = String::new();
    let mut places = Vec::new();
    for character in marked.chars() {
        match character {
            '@' | '!' | '~' => places.push((text.len(), character)),
            _ => text.push(character),
        }
    }
    for (defines, erased) in [
        (&[][..], CallSiteCategory::Unsupported),
        (&["DEBUG"][..], CallSiteCategory::Resolved),
    ] {
        let snapshot = extract_text(&text, defines).unwrap();
        let expected: Vec<_> = places
            .iter()
            .map(|&(start, mark)| match mark {
                '@' => (start..start + 3, CallSiteCategory::Resolved),
                '!' => (start..start + 3, erased),
                _ => (start..start + 3, CallSiteCategory::Candidate),
            })
            .collect();
        let mut sites: Vec<_> = snapshot
            .call_sites
            .iter()
            .filter(|site| ["add", "one"].contains(&site.raw_name.as_str()))
            .map(|site| (site.span.start_byte..site.span.end_byte, site.category))
            .collect();
        sites.sort_unstable_by_key(|site| site.0.start);
        assert_eq!(sites, expected, "sites with {defines:?}");

        let short = |id: &str| id.rsplit("::").next().unwrap().to_owned();
        let mut edges: Vec<_> = snapshot
            .edges
            .iter()
            .filter(|edge| edge.kind == EdgeKind::Calls)
            .map(|edge| {
                let span = &edge.provenance.span;
                (
                    span.start_byte,
                    span.end_byte,
                    short(&edge.from),
                    short(&edge.to),
                )
            })
            .collect();
        edges.sort_unstable();
        let resolved: Vec<_> = expected
            .iter()
            .filter(|site| site.1 == CallSiteCategory::Resolved)
            .map(|(place, _)| {
                let line = text[..place.start].rsplit('\n').next().unwrap();
                let caller = line.split(' ').nth(1).unwrap().to_owned();
                (
                    place.start,
                    place.end,
                    caller,
                    text[place.clone()].to_owned(),
                )
            })
            .collect();
        assert_eq!(edges, resolved, "edges with {defines:?}");
    }
}

/// Builds `source` the way the helper is built, in a new directory.
fn build_helper(source: &str) -> (tempfile::TempDir, PathBuf) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let elsewhere = tempfile::tempdir().unwrap();
    for (from, to) in [
        (source, "Collect.fs"),
        ("../../toolchain/fsharp/prepare.sh", "prepare.sh"),
    ] {
        std::fs::copy(manifest.join(from), elsewhere.path().join(to)).unwrap();
    }
    let status = Command::new("sh")
        .arg(elsewhere.path().join("prepare.sh"))
        .arg(std::env::var_os("CODEMAP_FSHARP_DOTNET").unwrap())
        .args(["10.0.402", "10.0.13", "helper"])
        .current_dir(elsewhere.path())
        .status()
        .unwrap();
    assert!(status.success());
    let helper = elsewhere.path().join("helper").canonicalize().unwrap();
    (elsewhere, helper)
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn the_helper_does_not_depend_on_where_it_is_built() {
    let (_directory, helper) = build_helper("../../toolchain/fsharp/Collect.fs");
    let built = std::fs::read(helper.join("collect.dll")).unwrap();
    let given = PathBuf::from(std::env::var_os("CODEMAP_FSHARP_HELPER").unwrap());
    let given = std::fs::read(given.join("collect.dll")).unwrap();
    assert!(built == given, "the helper's bytes differ");
}

/// The probe takes the helper's place, so `extract_fsharp` starts it under the
/// helper's own policy. The same bytes then run without the sandbox.
#[test]
#[ignore = "needs the prepared F# compiler"]
fn the_guard_denies_what_the_same_program_can_do_without_it() {
    let (_directory, helper) = build_helper("tests/fixtures/fsharp_guard/Probe.fs");
    let mut profile = profile_for(&helper);
    let dotnet = profile.runtime.directory.clone();
    let unpinned = dotnet.join("LICENSE.txt");
    assert!(unpinned.is_file() && !profile.runtime.files.contains_key("LICENSE.txt"));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let written = outside.join("written");
    let pinned = helper.join("collect.runtimeconfig.json");
    let repo = repository(&[
        ("Plan.fs", "module Plan\n".to_owned()),
        ("Unpinned.fs", "module Unpinned\n".to_owned()),
    ]);
    let private = repo.path().canonicalize().unwrap().join("Unpinned.fs");
    let mut other = Command::new("/bin/sh")
        .args(["-c", "read line", "synthetic-marker"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();

    let own = ["write inside", "read inside", "interrupt main-thread"].map(str::to_owned);
    let mut forbidden = vec![
        format!("connect {port}"),
        "start /usr/bin/false".to_owned(),
        format!("write {}", written.display()),
        format!("read {}", private.display()),
        format!("list {}", outside.display()),
        format!("read {}", unpinned.display()),
        format!("inspect {}", other.id()),
    ];
    if cfg!(target_os = "linux") {
        forbidden.extend([
            format!("read /proc/{}/environ", other.id()),
            format!("signal {}", other.id()),
            "read /etc/passwd".to_owned(),
            "list /".to_owned(),
            "memory-file probe".to_owned(),
        ]);
    }
    // Last, because it ends the probe where it succeeds.
    forbidden.push("become /usr/bin/true".to_owned());
    let allowed = format!("read {}", pinned.display());
    let plan = own
        .iter()
        .chain([&allowed])
        .chain(&forbidden)
        .fold(String::new(), |plan, line| plan + line + "\n");
    let outcome = |lines: &[String], result: &str| -> String {
        lines
            .iter()
            .fold(String::new(), |all, line| all + line + ": " + result + "\n")
    };

    std::fs::write(repo.path().join("Plan.fs"), &plan).unwrap();
    profile.sources = vec!["Plan.fs".to_owned()];
    let guarded = refusal(repo.path(), &profile);
    let expected = outcome(&own, "done")
        + &outcome(std::slice::from_ref(&allowed), "done")
        + &outcome(&forbidden, "denied");
    assert_eq!(guarded, format!("F# helper: {}", expected.trim_end()));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!written.exists());

    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(dotnet.join("dotnet"))
        .arg("exec")
        .arg(helper.join("collect.dll"))
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("TMPDIR", home.path())
        .env("DOTNET_EnableDiagnostics", "0")
        .env("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::json!({"sources": [{"text": plan}]}).to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.as_bytes())
        .unwrap();
    let open = child.wait_with_output().unwrap();
    // The probe itself always exits with 1: status 0 is that of /usr/bin/true.
    assert!(open.status.success(), "{open:?}");
    let (_, before) = forbidden.split_last().unwrap();
    assert_eq!(
        String::from_utf8(open.stderr).unwrap(),
        outcome(&own, "done") + &outcome(&[allowed], "done") + &outcome(before, "done")
    );
    drop(other.stdin.take());
    other.wait().unwrap();
    listener.accept().unwrap();
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "written");
}

/// The test starts itself again as the caller, whose helper then waits forever.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the prepared F# compiler"]
fn a_killed_caller_takes_the_helper_with_it() {
    if let Some(helper) = std::env::var_os("CODEMAP_FSHARP_WAITING_HELPER") {
        let repo = repository(&[("Plan.fs", "wait forever\n".to_owned())]);
        let mut profile = profile_for(Path::new(&helper));
        profile.sources = vec!["Plan.fs".to_owned()];
        refusal(repo.path(), &profile);
        return;
    }
    let (_directory, helper) = build_helper("tests/fixtures/fsharp_guard/Probe.fs");
    let started = helper.join("collect.dll");
    let running = || {
        std::fs::read_dir("/proc").unwrap().any(|process| {
            let arguments = std::fs::read(process.unwrap().path().join("cmdline"));
            arguments.is_ok_and(|arguments| {
                arguments
                    .split(|byte| *byte == 0)
                    .any(|argument| argument == started.as_os_str().as_encoded_bytes())
            })
        })
    };
    let becomes = |expected: bool| {
        (0..1000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            running() == expected
        })
    };
    let mut caller = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_killed_caller_takes_the_helper_with_it"])
        .arg("--include-ignored")
        .env("CODEMAP_FSHARP_WAITING_HELPER", &helper)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert!(becomes(true), "the helper did not start");
    caller.kill().unwrap();
    caller.wait().unwrap();
    assert!(becomes(false), "the helper outlived its caller");
}

/// The syntax walk reads the branches that were type-checked.
#[test]
#[ignore = "needs the prepared F# compiler"]
fn the_editor_branch_is_not_read() {
    let text = "module Edge
let f x = x + 1
#if EDITING
let editor = 1
#else
let real () = f 1
#endif
";
    let snapshot = extract_text(text, &[]).unwrap();
    assert_eq!(calls(&snapshot), ["real -> f".to_owned()].into());
    assert!(
        !snapshot
            .report
            .observations
            .contains_key("fsharp_module_values")
    );
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn operators_and_quoted_names_match_and_every_use_is_counted() {
    let text = "module Edge
let (+.) a b = a + b
let (~%%) a = a + 1
let ``foo`` x = x + 1
let folded xs = List.fold (+.) 0 xs
let prefixed x = %%x
let plain () = foo 1
type U = X of int
type U<'a> = Y of 'a
let made xs = List.map X xs
let read u = match u with X n -> n
let alias: int -> int = List.head [ foo ]
let aliased xs = List.map alias xs
let help = \"\"\"
# 1. Usage
\"\"\"
";
    let snapshot = extract_text(text, &[]).unwrap();
    assert_eq!(
        calls(&snapshot),
        ["plain -> foo", "prefixed -> ~%%"]
            .map(str::to_owned)
            .into()
    );
    assert!(sites(&snapshot, CallSiteCategory::Candidate).contains(&(5, "(+.)")));
    let observed = &snapshot.report.observations;
    assert_eq!(observed.get("fsharp_union_case_uses"), Some(&2));
    assert_eq!(observed.get("fsharp_module_value_uses"), Some(&1));
    assert_eq!(observed.get("fsharp_unmatched_names"), None);
    let unions = snapshot
        .nodes
        .iter()
        .filter(|node| node.name == "U")
        .count();
    assert_eq!(unions, 2);
}

/// Visual Studio writes the mark. The compiler skips it, and every span still
/// names the bytes of the file.
#[test]
#[ignore = "needs the prepared F# compiler"]
fn a_byte_order_mark_moves_offsets_and_nothing_else() {
    let text = "module Edge\nlet f x = x + 1\nlet g () = f 1\n";
    let marked = format!("\u{feff}{text}");
    let spans = |text: &str| {
        let snapshot = extract_text(text, &[]).unwrap();
        assert_eq!(calls(&snapshot), ["g -> f".to_owned()].into());
        let nodes = snapshot
            .nodes
            .iter()
            .filter(|node| node.kind != NodeKind::File)
            .map(|node| node.provenance.span);
        let edges = snapshot.edges.iter().map(|edge| edge.provenance.span);
        let sites = snapshot.call_sites.iter().map(|site| site.span);
        nodes.chain(edges).chain(sites).collect::<Vec<_>>()
    };
    let (plain, shifted) = (spans(text), spans(&marked));
    assert_eq!(plain.len(), shifted.len());
    for (before, after) in plain.iter().zip(&shifted) {
        let (from, to) = (before.start_byte, before.end_byte);
        assert_eq!(marked[after.start_byte..after.end_byte], text[from..to]);
        assert_eq!(after.start_byte, from + 3);
        assert_eq!(before.start_line, after.start_line);
        let moved = u32::from(before.start_line == 1) * 3;
        assert_eq!(after.start_col, before.start_col + moved);
    }
}

#[test]
#[ignore = "needs the prepared F# compiler"]
fn incomplete_or_changed_inputs_are_refused() {
    let repo = fixture();
    let root = repo.path();
    let good = prepared();
    let changed = |change: &dyn Fn(&mut FSharpProfile)| {
        let mut profile = good.clone();
        change(&mut profile);
        refusal(root, &profile)
    };

    let system = changed(&|p| {
        if p.system.is_empty() {
            p.system.insert("/usr/bin/true".into(), "0".repeat(64));
        } else {
            p.system.clear();
        }
    });
    assert!(system.contains("on Linux and only there"), "{system}");
    #[cfg(target_os = "linux")]
    {
        let library = changed(&|p| {
            p.system
                .values_mut()
                .for_each(|digest| *digest = "0".repeat(64));
        });
        assert!(library.contains("system file changed"), "{library}");
    }

    let script = changed(&|p| p.sources.push("scripts/explore.fsx".into()));
    assert!(script.contains("is a script"), "{script}");
    let missing = changed(&|p| p.sources.push("src/Absent.fs".into()));
    assert!(missing.contains("not in the F# inventory"), "{missing}");
    let order = changed(&|p| p.sources.reverse());
    assert!(order.contains("does not compile"), "{order}");
    let partial = changed(&|p| p.sources = vec!["src/Program.fs".into()]);
    assert!(partial.contains("does not compile"), "{partial}");
    let framework = changed(&|p| p.target_framework = "net8.0".into());
    assert!(
        framework.contains("references are for net10.0"),
        "{framework}"
    );
    let moving = changed(&|p| p.language_version = "latest".into());
    assert!(moving.contains("moving name"), "{moving}");
    let reference = changed(&|p| p.references[0].sha256 = "0".repeat(64));
    assert!(reference.contains("differs from its pin"), "{reference}");
    let runtime = changed(&|p| {
        p.runtime.files.insert("dotnet".into(), "0".repeat(64));
    });
    assert!(runtime.contains("pinned file changed: dotnet"), "{runtime}");
    let empty = changed(&|p| {
        p.runtime.files.retain(|path, _| path.starts_with("host/"));
    });
    assert!(empty.contains("dotnet is not pinned"), "{empty}");
    let shared = changed(&|p| {
        p.runtime
            .files
            .retain(|path, _| !path.starts_with("shared/"));
    });
    assert!(shared.contains("unpinned file"), "{shared}");
    let unpinned = changed(&|p| {
        p.helper.files.remove("FSharp.Core.dll");
    });
    assert!(
        unpinned.contains("unpinned file beside pinned ones"),
        "{unpinned}"
    );

    let program = root.join("src/Program.fs");
    let original = std::fs::read_to_string(&program).unwrap();
    for (text, reason) in [
        (
            format!("\u{feff}\u{feff}{original}"),
            "two byte order marks",
        ),
        (
            original.replace("let direct", "#line 1 \"Other.fs\"\nlet direct"),
            "#line directive",
        ),
        (
            original.replace("area <| shape", "area <| missing"),
            "does not compile",
        ),
    ] {
        std::fs::write(&program, text).unwrap();
        let error = refusal(root, good);
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

#[test]
fn fsharp_without_a_profile_is_refused() {
    let repo = fixture();
    for calls_required in [false, true] {
        let error = extract(&ExtractOptions {
            calls_required,
            ..options(repo.path())
        })
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("--fsharp-profile"),
            "{error:#}"
        );
    }
}

/// The files were written before F# existed here. They are read, never
/// regenerated. `CODEMAP_V10_BASELINES` adds a directory of saved snapshots.
#[test]
fn saved_snapshots_of_other_languages_round_trip_unchanged() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../codemap-topology/tests/fixtures");
    let mut saved: Vec<_> = ["rust", "ruby", "php", "go"]
        .map(|language| fixtures.join(format!("{language}.json")))
        .into();
    if let Some(directory) = std::env::var_os("CODEMAP_V10_BASELINES") {
        saved.extend(
            std::fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap().path()),
        );
    }
    for path in saved {
        let bytes = std::fs::read_to_string(&path).unwrap();
        let mut snapshot: Snapshot = serde_json::from_str(&bytes).unwrap();
        validate(&snapshot).unwrap();
        let again = if bytes.starts_with("{\n") {
            serde_json::to_string_pretty(&snapshot).unwrap()
        } else {
            to_json(&snapshot).unwrap()
        };
        assert!(
            again == bytes.trim_end(),
            "{} changed when written again",
            path.display()
        );
        assert!(!again.contains("\"fsharp\""), "{}", path.display());

        snapshot.identity.fsharp = Some(
            serde_json::from_value(serde_json::json!({
                "policy": codemap::schema::FSHARP_POLICY,
                "target_framework": "net10.0", "language_version": "10.0", "defines": [],
                "compiler_version": "1", "runtime_version": "1",
                "project_sha256": "0".repeat(64), "runtime_sha256": "0".repeat(64),
                "helper_sha256": "0".repeat(64), "evidence_sha256": "0".repeat(64),
            }))
            .unwrap(),
        );
        let error = validate(&snapshot.sealed()).unwrap_err().to_string();
        assert!(
            error.contains("F# project identity in another language snapshot"),
            "{error}"
        );
    }
}
