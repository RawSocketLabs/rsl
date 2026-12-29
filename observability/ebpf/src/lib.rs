//! Build, test and run Linux tracing applications.
//!
//! Start with the [hands-on guide](https://github.com/RawSocketLabs/rsl/tree/main/observability/ebpf/guide).
//! Replay an event without BPF privileges, build a separate Cargo application
//! and try kernel and application probes in an isolated Linux guest. See the
//! [glossary](https://github.com/RawSocketLabs/rsl/blob/main/observability/ebpf/guide/terms.md)
//! for the vocabulary and the
//! [coverage table](https://github.com/RawSocketLabs/rsl/blob/main/observability/ebpf/guide/coverage.md)
//! for unsupported object and program types.
//!
//! # Start with a record
//!
//! A producer writes a payload and the kernel adds a header. The portable
//! [`ring`] module can check the occupied space with no feature flags.
//!
//! ```
//! use rsl_ebpf::ring;
//! let duration = ring::inspect(4096, 0, 16, |_| 8)?.expect("committed");
//! assert_eq!(duration.payload_len(), 8);
//! assert_eq!(duration.stride(), 16);
//! assert!(ring::inspect(4096, 0, 16, |_| ring::BUSY | 8)?.is_none());
//! # Ok::<(), ring::Fault>(())
//! ```
//!
//! # Choose a side
//!
//! - **Kernel** — use [`producer`] with no features on a BPF target. The
//!   kernel sees only `core`. Declare maps and entries with its attributes.
//! - **Both** — derive [`Plain`] for an event struct in a source file that the
//!   kernel program and the host both include.
//! - **Portable host** — `globals`, [`maps`], [`counters`], [`ring`] and
//!   [`switch`] use `core` and `alloc`. Add `btf` for checked kernel layouts.
//! - **Build or inspect** — `build` compiles a Rust producer from a Cargo
//!   build script. `elf` includes `btf` and links the object offline.
//!   `bindings` adds generation of typed Rust accessors to `elf`.
//!   Use `Image::bind_for` for CO-RE records with explicit target BTF.
//! - **Linux** — `linux` adds mappings, readiness and the test ring.
//!   `loader` combines `linux` and `elf` with native map, program and link handles.
//!
//! From the workspace root, run `cargo doc -p rsl-ebpf --all-features --no-deps`
//! to see everything. Kernel helpers such as `Ring::send` appear there too,
//! although they compile only for the BPF target.

#![cfg_attr(
    not(any(feature = "linux", feature = "elf", feature = "build")),
    no_std
)]
// For the instructions in `word.rs` and `producer`. BPF needs a nightly
// compiler anyway, to build `core`.
#![cfg_attr(target_arch = "bpf", feature(asm_experimental_arch))]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

#[cfg(not(target_arch = "bpf"))]
extern crate alloc;

/// The borrowed RSL BTF codec used by [`layout`].
#[cfg(feature = "btf")]
pub use btf;
#[cfg(feature = "btf")]
pub mod layout;

pub mod arena;
#[cfg(feature = "bindings")]
pub mod bindings;
pub mod branch;
#[cfg(feature = "build")]
pub mod build;
pub use arena::ArenaPtr;
pub mod counters;
pub mod fields;
pub use fields::{RcuCallback, ResilientLock, SpinLock, TaskWork, Timer, Work};
pub mod objects;
pub use objects::{
    Cgroup, Kept, List, ListNode, Owned, PerCpu, RefCount, Task, Tree, TreeNode, Untracked,
    UserPage,
};
#[cfg(not(target_arch = "bpf"))]
pub mod globals;
#[cfg(feature = "linux")]
pub mod mapping;
pub mod maps;
mod plain;
pub use plain::{Plain, WrongSize};
// The derive shares the trait's name, as in the standard library.
pub use rsl_ebpf_macros::Plain;
pub mod producer;
pub mod ring;
pub mod stack;
mod stream;
#[cfg(feature = "elf")]
mod structure;
pub use stream::Stream;
pub mod switch;
mod text;
pub use text::Text;
mod word;
pub use word::{Integer, Word};
#[cfg(feature = "linux")]
pub mod testing;

#[cfg(feature = "elf")]
pub mod image;
#[cfg(feature = "loader")]
pub mod inspect;
#[cfg(feature = "loader")]
pub mod loader;
#[cfg(feature = "elf")]
pub mod probe;
#[cfg(feature = "loader")]
pub mod program;
#[cfg(feature = "loader")]
mod sys;
#[cfg(feature = "elf")]
pub mod uapi;

// The Markdown chapters are the source of the snippets shown on GitHub.
// Run each chapter with its host APIs, without adding a documentation API.
#[cfg(doctest)]
mod guide {
    #[cfg(feature = "linux")]
    #[doc = include_str!("../guide/README.md")]
    mod replay {}

    #[cfg(feature = "linux")]
    #[doc = include_str!("../guide/maps.md")]
    mod maps {}

    #[cfg(feature = "elf")]
    #[doc = include_str!("../guide/objects.md")]
    mod objects {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/hooks.md")]
    mod hooks {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/userspace.md")]
    mod userspace {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/profiling.md")]
    mod profiling {}

    #[cfg(feature = "bindings")]
    #[doc = include_str!("../guide/bindings.md")]
    mod bindings {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/packets.md")]
    mod packets {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/kernel.md")]
    mod kernel {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/loaded.md")]
    mod loaded {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/containers.md")]
    mod containers {}

    #[cfg(feature = "loader")]
    #[doc = include_str!("../guide/signing.md")]
    mod signing {}
}
