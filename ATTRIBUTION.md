# Conceptual reference

The public documentation of [gnosh](https://github.com/gnosh-ai/gnosh) by Jae Kwon
is a conceptual reference, specifically its
[README](https://github.com/gnosh-ai/gnosh/blob/main/README.md),
[architecture](https://github.com/gnosh-ai/gnosh/blob/main/ARCHITECTURE.md), and
[license](https://github.com/gnosh-ai/gnosh/blob/main/LICENSE.md).

The relevant conceptual reference is a call-stack view of retained history: completed
frame details leave the model's active view while their results remain. Setun is
independently implemented in Rust,
with SQLite checkpoints and content-addressed evidence. No gnosh source code, assets,
Gno VM, or documentation text was copied into this repository. Setun does not claim
compatibility, affiliation, endorsement, or implementation of gnosh's interfaces.

gnosh describes its license as GNO Network General Public License v6
with Additional Terms (Strong Attribution), with separate notices in parts of its
tree. That is not Setun's license, and Setun's Apache-2.0 license grants no rights to gnosh.
Consult the upstream license before reusing any upstream material. No upstream
license text or source is vendored here.

The scratch-machine extension also takes conceptual inspiration from Gno/Gnosh's
named persistent VM calls and transactional evaluation, independently implemented
using explicit JSON state, Rhai inside WebAssembly, and a Wasmtime host. No
`internal/gnovm` implementation is copied; its upstream GNO Network GPL v6 and
strong-attribution notices are not permissions granted by Setun's Apache-2.0 license.
The design does not implement realms, swarms, or general Gno compatibility.

Rhai and Wasmtime remain independently licensed third-party dependencies.
Rust dependencies retain their own licenses; Cargo.lock records resolved versions.
Actual notices for the committed interpreter artifact are included in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and `third_party/licenses/`,
including Rhai/Serde/Rust library notices and the separately licensed MPL Smartstring dependency.
Wasmtime is the native host dependency; Lean is an external checker, not Gno code.
The system SQLite library is an external runtime/build prerequisite.
