# Third-party notices

Setun's Apache-2.0 license covers independently implemented Setun source, not third-party
code. The committed `crates/setun-guest/artifacts/setun_guest.wasm` contains Rhai,
Rust standard-library code and dependencies. Actual upstream license/copyright
texts are retained under [`third_party/licenses`](third_party/licenses/), with
file SHA-256 provenance in its `manifest.json`. The guest lockfile is the exact
resolved-package reference; the notice collection conservatively includes build
and target-specific lockfile dependencies, not a claim that every package is linked.

Where an upstream package offers MIT or Apache-2.0, its actual MIT text is included.
Additional required notices are retained, including Unicode terms for
`unicode-ident` and CC0 for `tiny-keccak`. Rhai 1.25.1 and its build-time
`rhai_codegen` macro share the `rhaiscript/rhai` upstream project; the published
macro crate declares the same dual license but does not contain its own license
file. The project's actual MIT text is included with Rhai. The lockfile-only
UEFI-specific `r-efi` package is not linked into the shipped wasm32 guest.

**Smartstring 1.0.1 is MPL-2.0+, not MIT.** Its complete upstream `LICENCE.md` is
included. Setun uses it unmodified. The corresponding source archive is included
at `third_party/sources/smartstring-1.0.1.crate` (Cargo lockfile SHA-256
`3fb72c633efbaa2dd666986505016c32c3044395ceaf881518399d2f4127ee29`), also
available from <https://crates.io/api/v1/crates/smartstring/1.0.1/download>.
MPL-covered files retain their own license; Setun does not relicense them.

The Rust 1.95.0 distribution's complete `COPYRIGHT-library.html` is included,
covering its standard library and bundled library dependencies/notices. Wasmtime
38.0.4 is the independently licensed native execution dependency; its actual
upstream license text is included separately. Additional native Rust dependencies
retain the licenses recorded in their crate metadata and lockfiles; this guest
notice collection is not represented as an exhaustive native-binary SBOM.

Lean is an external, trusted host-installed checker, not a bundled executable.
Use the upstream Lean distribution's notices and license when redistributing it.
Setun's small proof template and integration do not incorporate Lean implementation
source. Verification requires the configured Lean 4.34.1 binary on the host.

Gno/Gnosh is **conceptual inspiration only**. Its GNO Network GPL v6 / strong
attribution terms are separate from all dependencies above; no Gno/Gnosh VM
implementation source is copied or relicensed. See [ATTRIBUTION.md](ATTRIBUTION.md).
