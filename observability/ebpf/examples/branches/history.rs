/// The branches before one event, as the program sends them.
#[derive(Clone, Copy, rsl_ebpf::Plain)]
#[repr(C)]
pub(crate) struct History {
    /// Number of branches, or a negative Linux error.
    pub(crate) count: i64,

    /// The newest is first. Only the first `count` belong to this event.
    pub(crate) branches: [rsl_ebpf::branch::Branch; 32],
}
