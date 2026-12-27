# Candidate public F# corpus

F# is not an accepted language. This corpus measures the proof of concept that
`plans/fsharp-adapter.stele` would turn into an adapter.

`fstoolkit.json` pins FsToolkit.ErrorHandling 4.18.0 (MIT), its commit and
tree, the four source files used, their order, and the compiler, runtime and
reference contents. `LICENSE.fstoolkit` keeps its license.
`fstoolkit-oracle.json` holds the labels, which include the called names as
the source spells them. No source file is copied here.

## Scope

The four files are `Shims.fs`, `Result.fs`, `ResultCE.fs` and `ResultOp.fs`,
the first four of 31 in the upstream project file. They are compiled for
`net10.0` and F# 10.0. Upstream targets `netstandard2.0` and `netstandard2.1`
with a preview language version, so the result describes this profile, not the
upstream package. With no define set, `Shims.fs` holds only its namespace.

## Labels

A reader wrote the labels from the source alone, without a compiler and
without seeing Stele's output. They say who calls what and whether the call
is full. They do not say what the adapter supports; `supported_shapes`
in the descriptor does, and a shape is not removed after a score. For this
corpus the list was written after the first score and names the one shape
scored then.

The owner reviewed all 60 call labels on 2026-12-25, found none wrong and
accepted the declaration list, for the oracle with sha256
`76f074b0bc7662e509b70fd749663cc000819fbbfe4b2c6bc1959dedabe00c26`. The status
line inside that file is older than the review and stays, since changing it
would change the reviewed bytes.

They cover every place where a name is applied to arguments, and every
declaration outside a function body. Builder methods that a computation
expression calls without naming them, union cases, symbolic library operators,
attributes, types and property reads are not sites. `async { ... }` in
`Result.fs` therefore has one row, for `async`, and none for the Bind and
Return behind it.

Judgement calls in the labels:

- `(map f) res` is one full call of `map`.
- `f` in `Ok f, Ok x -> Ok(f x)` comes from a pattern and is labelled as a
  parameter.
- `not` is a named library function, so it has rows.
- Most functions are `inline`. The labels describe the call the source writes.

After the first comparison one offset was corrected: for `f` above it had been
computed for the pattern instead of the applied name. The label did not change.

| Labelled sites | Count |
|---|---|
| Module function called by a module function | 11 |
| Module function called by a member | 4 |
| Member or constructor of the corpus | 9 |
| Parameter, local, builder or type-constraint call | 27 |
| FSharp.Core function | 5 |
| .NET member | 4 |

`Result.bind` has two direct dependents, the member `ResultBuilder.Bind` and
the operator `(>>=)`. Inside `bind`, `binder x` calls a parameter and must give
no edge.

## Result

| Measure | Result |
|---|---|
| False edges | 0 of 11 |
| Calls of the one supported shape, function to function | 11 of 11 |
| All labelled dependencies within the corpus | 11 of 24 |
| Labelled sites recorded | 59 of 60 |
| Functions and modules that are nodes | 50 of 50 |
| Types, constructors, members and values that are nodes | 0 of 20 |

Two checkouts give the same bytes. The gaps are part of the result:

- `Result.zip` and `Result.ofChoice` each have one caller, a member. Asking
  `stele code impact` for their upstream calls names no caller. It prints the
  unsupported sites of the whole snapshot, not the one that matters.
- `bind` shows one of its two dependents, and `map` two of three.
- The type-constraint call of `TryCreate` in `Result.fs` is not recorded.
- The four .NET member calls are recorded as Unsupported, like members of the
  corpus.
- A node's span starts at the documentation comment, so `bind` is reported at
  line 41 and its name stands on line 52.
- The builder methods behind a computation expression are neither recorded nor
  counted. The labels leave them out, so the numbers above do not show it.
- The slice has no partial application, function value or signature file. The
  synthetic fixture in `crates/codemap/tests/fsharp_poc.rs` covers those.

Eleven edges are too few to state a precision for F# in general. An earlier
version gave false edges that this corpus did not show: in
`add (assert (add 1 2 > 0); x)` without `DEBUG`, the inner call is erased but
borrowed the compiled call of the application around it. The test
`an_erased_call_does_not_borrow_the_call_around_it` holds the correction at
exact source positions. A call through a type-annotated name, such as
`(f : int -> int) x`, stays unproven.

## Reproduce

This uses an installed .NET SDK 10.0.402 on macOS arm64, or on Linux arm64 as
an ordinary user. Fetch the pinned commit, set `origin` to the descriptor's
`repository`, and keep the checkout clean. Run no upstream build, restore, script
or tool. From the Stele checkout:

```sh
toolchain/fsharp/prepare.sh DOTNET_ROOT 10.0.402 10.0.13 NEW_HELPER_DIR
CODEMAP_FSHARP_CORPUS=FSTOOLKIT_CHECKOUT \
CODEMAP_FSHARP_DOTNET=DOTNET_ROOT CODEMAP_FSHARP_HELPER=NEW_HELPER_DIR \
  cargo test --release -p codemap --test fsharp_corpus -- --include-ignored --nocapture
```

`prepare.sh` gives the same helper bytes from any directory it accepts; it
refuses a path with a comma, a semicolon or an equals sign. The snapshot ID
covers those bytes. The descriptor pins both the helper and its source, so the
test refuses a helper built from anything else.

On macOS the compiler helper runs under the system sandbox. The policy denies everything
it does not list: the helper can read the pinned files, list `/` and the three
directories where the runtime looks for its files, read the file that holds the
macOS version, and write only in its own temporary directory. It cannot use the
network, start another program or read another process's arguments. It can read
the metadata of the directories above those files and four hardware values, and
can tell whether a path exists. macOS also answers a few calls that no rule we
tried covers: the machine's identifier, the mounted volumes, whether a process
number exists, and creating empty System V IPC objects. Files the caller of
Stele leaves open for its children stay open to the helper. The test
`the_guard_denies_what_the_same_program_can_do_without_it` runs one probe under
that policy and without it. `prepare.sh` builds the helper outside the sandbox,
from Stele's own source and the installed SDK.

### Linux

On Linux arm64 the helper runs under Stele's Linux guard, Landlock and a seccomp
allowlist, in a mode of its own. C++ and JS/TS keep their mode, whose exact
syscall program a test pins on arm64 and x86-64. The F# mode adds what the .NET runtime needs:

- memory that is written and then executed, because the runtime compiles code
  while it runs;
- `membarrier`, `set_tid_address`, and `sched_setaffinity` on itself;
- reading `/dev/urandom` and its own `/proc/self/maps`.

The helper can start only the pinned `dotnet` and the pinned program loader, read
only the pinned files, list the three directories it lists on macOS and
everything below them, and write only in its own temporary directory. It cannot
open a socket, start a process, signal another process, or read another
process's arguments or environment. Files the caller leaves open are closed. The
kernel kills it when Stele ends.

It can still see whether a path exists, a file's metadata, where a link points,
which process numbers exist and who owns them, how full a file system is, and
the kernel version and memory totals. It can run code it wrote itself, as any
program that compiles at run time can; that code stays under the same rules. The .NET protection against memory that is writable and
executable at once is off, since it needs a memory file, which the guard denies.
Stele sets no limit on the helper's memory or processor use on either system,
only the time limit of 120 seconds.

`profile.py` also pins the loader and nine system libraries, and the snapshot
identity covers them, so two Linux hosts with different C libraries give
different snapshot IDs for the same facts.

What was tested on Linux, and what was not:

- Tested on one system: Debian 12, glibc 2.36, kernel 6.8, arm64, in a container
  as an ordinary user. The container has a seccomp filter of its own, so the
  probe also runs without Stele's guard, where every attempt succeeds.
- For the corpus the compiler's answer has the same digest as on macOS, and so do
  the nodes, edges, call sites and report together. The descriptor pins both. The snapshot ID differs, because `FSharp.Core.dll`, the compiler and the
  runtime are other files on each platform.
- An early version of the guard lacked `set_tid_address`, and the runtime aborted
  in 11 of 60 runs under load. The probe now interrupts the main thread, which
  fails without that call. After the fix 80 of 80 runs passed.
- x86-64 Linux refuses until the probe has passed on such a machine. So do a
  caller running as root and a kernel without Landlock version 3 (Linux 6.2);
  those two refusals and the repeated runs were checked by hand, not by a test.
- The x86-64 syscall program of the first mode was computed from the source and
  the published syscall numbers, not taken from a machine.
- `profile.py` knows the library directory of Debian and Ubuntu only, and it needs
  OpenSSL 3. Distributions that use musl are not supported.

Windows and Intel Macs refuse.
