# Public Ruby corpus gate

`mastodon.json` pins mastodon/mastodon v4.7.3 at
`8ff11c2bb7b9f0714e947b10fa3629c6542c7121`. Mastodon is AGPL-3.0-or-later;
`LICENSE.mastodon` preserves its upstream license. The oracle contains public
symbol, span and hash metadata, without copied method bodies. Fetch the source
separately and retain its notices. File hashes occupy their own JSON lines:
a same-line `signature_authentication.rb` hash triggered a verified Gitleaks
false positive; this layout scans clean without suppressions.

Discourse remains a possible additional
corpus; this gate accepts only the Mastodon pin.

`mastodon-oracle.json` was labelled from public source and syntax-only anchors,
then independently reviewed before the first Ruby-LSP application query. Its
18 complete production callers cover controllers, models, concerns, services,
helpers and library code. All 30 required source-span edges must match exactly,
with no extra selected edges. Nine explicit forbidden targets include seven
same-spelling decoys outside the verified receiver ancestry or method kind.
Seven noncanonical sites must remain excluded. Every labelled site must appear
exactly once as an observation, whose category agrees with edge admission.
This is selected-caller coverage, without application-wide precision or recall.

R2 admits implicit-self instance calls within the receiver's instance ancestry,
constant-receiver singleton calls within its singleton ancestry, and verified
direct construction as described below. A host
method called from an included concern (`Account#deleted?`) and a method reached
through an untyped response (`Request::ClientLimit#body_with_limit`) are known
runtime targets that R2 cannot verify. Their explicit exclusions describe
coverage limits. Rails-generated predicates and instance-variable receivers
also remain outside the selected canonical calls. The constant-receiver
`SelfDestructHelper.self_destruct?` must reach the singleton method, excluding
the same-spelling instance method and a false self-edge.

Prepare Ruby 4.0.10 and Bundler 4.0.18. Use the absolute installation
path for that Ruby version, including for subprocesses; a moving `latest`
alias can select an incompatible interpreter for native gems. Put the real
Cargo installation directory before version-manager shims too: a Cargo shim
can reset the Ruby environment when launching tests. The examples use Rust
1.99.0, matching the prepared acceptance operator. Create a separate operator directory
outside the application and copy Stele's `toolchain/ruby/Gemfile` and
`Gemfile.lock` there. Install exactly that locked gem set; never use the
application's Gemfile or install its dependencies:

```sh
export PATH="/local/ruby-4.0.10/bin:/local/rust-1.99.0/bin:$PATH"
ruby --version
cargo --version
gem install bundler:4.0.18
bundle _4.0.18_ --version
mkdir -p /local/ruby-operator
cp toolchain/ruby/Gemfile toolchain/ruby/Gemfile.lock /local/ruby-operator/
BUNDLE_GEMFILE=/local/ruby-operator/Gemfile bundle _4.0.18_ config set --local path ./gems
BUNDLE_GEMFILE=/local/ruby-operator/Gemfile BUNDLE_FROZEN=true bundle _4.0.18_ install
```

The lock pins ruby-lsp 0.26.11, RBS 4.2.0 and their dependencies and checksums.
The runtime switches to the lockfile's Bundler version; that version must be
installed even when the default Bundler is newer. Preparation is not semantic
evidence. With a clean checkout at the public pin,
run from Stele:

```sh
PATH="/local/ruby-4.0.10/bin:/local/rust-1.99.0/bin:$PATH" bin/public-corpus-benchmark --language ruby --repo /local/mastodon --bundle /local/ruby-operator --out /local/new-ruby-results
```

`--bundle` takes the operator directory; the runner passes its `Gemfile` to
`CODEMAP_RUBY_TOOL_BUNDLE`. It builds Stele, requires an exact named passing
witness for the eight-edge R2 fixture (the original seven plus the reviewed
`Sub.new.receiver_method` edge), and executes both CLI refusal
tests (absent bundle and drifted lockfile), plus the qualified-superclass R2
regression, the constructor-chain positive/refusal oracle and the pinned
absolute-body provider witness. It then creates two independent
source clones, forbids syntax calls, validates semantic snapshots, requires
more than 1,000 Ruby files and nonempty canonical calls, checks source pins and
selected labels, and requires byte-identical output with one and three
Ruby-LSP definition workers. The gate checks the bundle digest and tool
versions in each snapshot's identity. It does not boot Rails or execute the
application.

Snapshots, counts, digests and logs stay in the new output directory outside
Git. `result.json` is written only after every gate passes. Hosted CI tests the
shared scorer and command refusals; this native corpus gate requires its
separately prepared operator.

The first application run against the reviewed oracle refused two inherited
calls. Ruby-LSP supplied the correct targets, but extractor 0.5.2 discarded the
superclass reference's namespace when establishing ancestry. The same resolver
also mapped qualified superclass and mixin references to unrelated same-name
classes or modules, including false self-edges. Extractor 0.5.3 preserves lexical
scope and written qualification, admits superclass targets only as classes and
mixin targets only as modules, and omits unresolved or ambiguous references. A class reopened across files
has multiple per-file nodes and remains ambiguous as a heritage target; that
omission is a coverage limit. Compact class/module names stay one lexical
scope element and do not introduce the written namespace as outer nesting.
Its separate synthetic controls retain positive qualified, lexical and absolute
lookups alongside namespace decoys, kind mismatches and ambiguity. Ruby
snapshots accepted before this repair may contain wrong heritage and canonical
call edges; regenerate them. The frozen application labels are unchanged.

Receiver-qualified mixin calls such as `Other.include Feature` remain
observations: they establish no edge from the enclosing class. The real
`Other` receiver may include that module at run time; omitting its edge is
a coverage limit. Implicit and explicit-self mixins retain the enclosing
lexical receiver. `extend self` creates no heritage self-edge.

The pinned Ruby-LSP can index a root-only repository file twice, under `/`
and `//` URI spellings. Admission coalesces owned answers only when both
paths canonicalize to the same file and their full selection ranges agree.
Different ranges, different owned files and mixed owned/external answers
stay noncanonical `Candidate` observations.

Extractor 0.5.4 gives absolute class/module declarations their global identity
while preserving the enclosing lexical nesting. Methods and nested definitions
use that semantic owner; superclass and mixin references still use Ruby's
lexical lookup. Regenerate older Ruby snapshots containing absolute declarations.

Ruby-LSP 0.26.11 has a separate coverage limit: implicit-self calls inside an
absolute-path class or module nested in another namespace are `Unmapped`.
Its `lib/ruby_lsp/node_context.rb:33–34,60–63` joins raw nesting entries into
`Outer::::Top`; `lib/ruby_lsp/type_inferrer.rb:137` uses that invalid self type.
The source oracle retains all seven intended call pairs. A deterministic test
passes their definition answers through production admission, while the native
witness explicitly pins this provider's one answered call and six empty answers
at exact sites. A provider update must revisit that witness. No missing answer
is replaced with a guessed edge. This provider omission does not affect the
selected public application's call labels; its nested absolute body has no
implicit call sites.

Extractor 0.5.6 admits a direct `Widget.new(...).perform` only when Ruby-LSP
supplies a unique in-repository instance-method target within the class's
verified instance ancestry, and the inner `new` separately resolves to the
default `Class#new` declaration. That provider is pinned to public RBS 4.2.0
`core/class.rbs`, SHA-256
`36c7659b5c6a936881a49ca4d1aade1c47198bf93ac33ded7118fb45e6e80ef6`,
at its exact declaration range. Custom/inherited/extended constructors,
unresolved or external heritage providers, all class extensions, module receivers and
ambiguous reopened classes remain observations. Source parse errors or a
constructor/mixin receiver whose class cannot be established disable new
constructor admission; existing call regimes are unaffected. `initialize` may
return another value, but the default `Class#new` still returns its allocated
instance. Local variables, arbitrary factories, and further chained return
types are not inferred; runtime metaprogramming is outside this static profile.
The separately prepared native provider test also rejects missing/multiple
answers and wrong provider files, ranges or bytes. The frozen Mastodon
application oracle is unchanged.

Class extensions remain excluded even when their immediate module is known:
that module can contribute `new` through its own include/prepend ancestry.
This profile does not infer that full constructor lookup chain.
Constructor uncertainty also propagates through included/prepended modules;
explicit `included`, `prepended`, `extended` or `inherited` hooks stay unverified.
That includes source declarations nested in a concern-style inclusion block.
Reflective definitions of constructor or callback methods and evaluated code
also make their receivers uncertain. A dynamic method name or receiver cannot
establish that the constructor stayed unchanged. Literal non-constructor method
names do not add that uncertainty. Native controls retain reflective factories,
evaluated factories and constructor aliases as noncanonical cases.
The profile also refuses instance singleton replacements, including those
installed during initialization, and literal reflective operations forwarded
through `send`, `public_send` or `__send__`. A known method name mutated on an
untyped instance receiver prevents constructor edges to that method; it does
not prevent edges to unaffected method names.

```sh
cargo test --locked -p codemap --lib ruby_lsp::tests::constructor_provider_requires_the_pinned_class_new_declaration -- --ignored --exact
```

Source-side heritage references bind to the containing declaration in their own
file and span, so a separate reopening does not discard its superclass or mixins.
Targets still require an unambiguous language-aware identity; this does not merge
reopenings into a single runtime class.

Methods declared inside arbitrary call blocks retain lexical declarations and
metrics, but their runtime owners are unverified. They cannot be canonical call
targets. Implicit or explicit `self` calls in those method bodies, and in
explicit eval/exec rebinding blocks, remain observations. Ordinary yielding
blocks retain the existing R2 enclosing-self regime; this does not prove that
an arbitrary block consumer preserves self. An explicit class or module body
establishes a fresh context. Mixin calls inside arbitrary call blocks have
unverified receivers and do not produce canonical heritage edges.
The gate includes a synthetic redirected-definition and rebound-self oracle.
This does not infer ActiveSupport::Concern class methods.

Receiver-less calls made outside any method body carry their literal
arguments on their call sites. They create no edge and change no call-site
category, so the synthetic oracle, the frozen application labels and the
thresholds are unchanged, and the gate passes at the pin as before. Ruby
snapshots extracted before this lack the arguments; regenerate them before
deriving associations from them.

The parser is Prism 2.1.0 as Herb carries it, the release plus upstream
commit 4691667, recorded as `prism 2.1.0+4691667` in a snapshot's tool
identity; snapshots made with another Prism name that one and are not
comparable byte for byte. Regenerate them. The synthetic oracle, the frozen
application labels and the thresholds are unchanged. Both `ruby-prism-sys`
and Herb compile a Prism under the same symbols and the linker keeps one for
both callers. The two differ in one fix, for `foo(bar baz do end)`, valid
since Ruby 3.4, which the plain release rejects. Tests on the library and on
the built binary hold that the copy in use is the fixed one the identity
names, so a build that links the other fails its suite.

ERB templates are read with Herb 0.11.3, linked in process and recorded as
`erb_parser` in the tool identity, and parsed as method bodies, so `yield`
in a layout or a partial is not a parse error.

ERB templates are part of the Ruby inventory. They add file nodes and call
sites that the resolver does not read (`Unsupported` in a semantic snapshot)
and no canonical call, so the selected-caller oracle is unaffected. The file
count and the recognized call sites of a snapshot grow by the templates and
their tags; regenerate older Ruby snapshots before comparing counts.

A configured Ruby tool bundle that fails probing reports the attempted Gemfile
and the subprocess failure, including stderr or timeout. Check that the
Ruby executable used by Stele matches the one that installed the native gems;
setting the bundle path alone cannot repair an incompatible Ruby runtime.

The built-in architecture checker selects physical files containing shipped
callable definitions. A Rails host file containing only a class declaration,
includes, associations and scopes is not a logical selector for methods in its
concerns. Select the files that define those methods, or write an explicit
hierarchy specification; a declaration-only host is refused rather than
reported clean from an empty call set. Call-coverage admission still applies.

## Fizzy: templates and policy relations

`fizzy.json` pins basecamp/fizzy at
`2de1de32b0e8ebb4f33600189365375aaf080464` (tag `fizzy@2de1de3`). Mastodon's
views are mostly HAML; Fizzy's are ERB, so it is the corpus for templates and
for the policies that read class bodies and templates. Fizzy is under the
O'Saasy licence, preserved as `LICENSE.fizzy`. The oracle holds paths, line
numbers, call names, node identifiers and file hashes, and no source text.
Fetch the source separately and retain its notices.

`fizzy-templates-oracle.json` was written by reading the public source at the
pin, before comparing with any extraction. It fixes:

- **Call sites of twelve templates, exactly.** Layouts with `yield`, a text
  layout with no call at all, partials using block parameters and
  `block_given?`, a Turbo Stream template, text mailer templates, a JSON
  template, a form with a multi-line tag and `defined?`, and a template of
  the engine under `saas/`. A missing site and an invented one both fail, and
  in a semantic snapshot each site must be `Unsupported`.
- **Required relations.** What selected `render` calls name, including a
  partial reached from the engine's views root; which action a template is
  named for; and associations by name, by `class_name:`, in the owner's
  namespace, through another association, handed on by a concern, handed on
  by a concern that includes another in its `included do`, and polymorphic
  ones through `as:`.
- **Forbidden relations and declarations that must relate nothing.** A
  `turbo_stream.before(partial:)` is not a render; a partial found only
  through the mailer's appended view path stays unrelated; interpolated
  partial names and a render of a partial the application does not have
  relate nothing; concerns the engine includes with an explicit receiver
  hand on nothing.
- **A census.** The number of templates, zero templates with parse errors,
  and each policy's relation count and unresolved counts by reason. These are
  frozen observations: a change in them is a change to review, not a claim
  that every relation is right.

Run it with the same operator as the Mastodon gate:

```sh
bin/public-corpus-benchmark --language ruby --corpus fizzy --repo /local/fizzy --bundle /local/ruby-operator --out /local/new-fizzy-results
```

The gate builds Stele, runs the synthetic call oracle and the template
resolver test, extracts two independent checkouts with one and three
definition workers, requires byte-identical snapshots, asks `stele topology`
for the policy relations, and verifies both checkouts against the oracle.
`--corpus` selects a further declared corpus of a language; without it the
gate uses the language's default one, here Mastodon. This is selected-template
and selected-relation coverage, without application-wide precision or recall.
