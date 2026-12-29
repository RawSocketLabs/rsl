//! Every helper function of Linux, without checks.
//!
//! Use these where the crate has no safe function yet. The list follows
//! `linux/bpf.h` of Linux 7.3 and has the names of that header without their
//! `bpf_` prefix. [bpf-helpers(7)] describes each one.
//!
//! The kernel decides which helpers a program can call, by its type and by
//! its license. The verifier refuses the program otherwise, and it checks
//! every pointer that it can follow. An older kernel lacks the last ones.
//! On s390x, where the same address means one thing in the kernel and another
//! in an application, Linux has no `probe_read` and no `probe_read_str`. The
//! forms that end in `_kernel` and `_user` are on every processor.
//!
//! ```ignore
//! // SAFETY: This helper takes a scalar and reads only the current task.
//! let id = unsafe { raw::get_current_ancestor_cgroup_id(1) };
//! ```
//!
//! [bpf-helpers(7)]: https://man7.org/linux/man-pages/man7/bpf-helpers.7.html

#[cfg(any(target_arch = "bpf", doc))]
use core::ffi::{c_char, c_void};
#[cfg(any(target_arch = "bpf", doc))]
use core::mem::transmute;

macro_rules! helpers {
    ($($number:literal => $name:ident($($argument:ident: $ty:ty),*) $(-> $result:ty)?;)*) => {
        /// Number and name of every helper in this module, in order. A raw
        /// identifier keeps its `r#`.
        pub const ALL: &[(u32, &str)] = &[$(($number, stringify!($name))),*];

        $(
            #[doc = concat!("Linux helper number ", $number, ".")]
            ///
            /// # Safety
            ///
            /// The arguments must meet the kernel's contract for this helper.
            #[cfg(any(target_arch = "bpf", doc))]
            #[inline(always)]
            pub unsafe fn $name($($argument: $ty),*) $(-> $result)? {
                // SAFETY: On the BPF target the address of a helper is its
                // number, and the signature is the one of linux/bpf.h.
                unsafe {
                    transmute::<usize, unsafe extern "C" fn($($ty),*) $(-> $result)?>($number)(
                        $($argument),*
                    )
                }
            }
        )*
    };
}

helpers! {
    1 => map_lookup_elem(map: *mut c_void, key: *const c_void) -> *mut c_void;
    2 => map_update_elem(map: *mut c_void, key: *const c_void, value: *const c_void, flags: u64) -> i64;
    3 => map_delete_elem(map: *mut c_void, key: *const c_void) -> i64;
    4 => probe_read(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    5 => ktime_get_ns() -> u64;
    6 => trace_printk(fmt: *const c_char, fmt_size: u32, arg1: u64, arg2: u64, arg3: u64) -> i64;
    7 => get_prandom_u32() -> u32;
    8 => get_smp_processor_id() -> u32;
    9 => skb_store_bytes(skb: *mut c_void, offset: u32, from: *const c_void, len: u32, flags: u64) -> i64;
    10 => l3_csum_replace(skb: *mut c_void, offset: u32, from: u64, to: u64, size: u64) -> i64;
    11 => l4_csum_replace(skb: *mut c_void, offset: u32, from: u64, to: u64, flags: u64) -> i64;
    12 => tail_call(ctx: *mut c_void, prog_array_map: *mut c_void, index: u32) -> i64;
    13 => clone_redirect(skb: *mut c_void, ifindex: u32, flags: u64) -> i64;
    14 => get_current_pid_tgid() -> u64;
    15 => get_current_uid_gid() -> u64;
    16 => get_current_comm(buf: *mut c_void, size_of_buf: u32) -> i64;
    17 => get_cgroup_classid(skb: *mut c_void) -> u32;
    18 => skb_vlan_push(skb: *mut c_void, vlan_proto: u16, vlan_tci: u16) -> i64;
    19 => skb_vlan_pop(skb: *mut c_void) -> i64;
    20 => skb_get_tunnel_key(skb: *mut c_void, key: *mut c_void, size: u32, flags: u64) -> i64;
    21 => skb_set_tunnel_key(skb: *mut c_void, key: *mut c_void, size: u32, flags: u64) -> i64;
    22 => perf_event_read(map: *mut c_void, flags: u64) -> u64;
    23 => redirect(ifindex: u32, flags: u64) -> i64;
    24 => get_route_realm(skb: *mut c_void) -> u32;
    25 => perf_event_output(ctx: *mut c_void, map: *mut c_void, flags: u64, data: *mut c_void, size: u64) -> i64;
    26 => skb_load_bytes(skb: *const c_void, offset: u32, to: *mut c_void, len: u32) -> i64;
    27 => get_stackid(ctx: *mut c_void, map: *mut c_void, flags: u64) -> i64;
    28 => csum_diff(from: *mut u32, from_size: u32, to: *mut u32, to_size: u32, seed: u32) -> i64;
    29 => skb_get_tunnel_opt(skb: *mut c_void, opt: *mut c_void, size: u32) -> i64;
    30 => skb_set_tunnel_opt(skb: *mut c_void, opt: *mut c_void, size: u32) -> i64;
    31 => skb_change_proto(skb: *mut c_void, proto: u16, flags: u64) -> i64;
    32 => skb_change_type(skb: *mut c_void, kind: u32) -> i64;
    33 => skb_under_cgroup(skb: *mut c_void, map: *mut c_void, index: u32) -> i64;
    34 => get_hash_recalc(skb: *mut c_void) -> u32;
    35 => get_current_task() -> u64;
    36 => probe_write_user(dst: *mut c_void, src: *const c_void, len: u32) -> i64;
    37 => current_task_under_cgroup(map: *mut c_void, index: u32) -> i64;
    38 => skb_change_tail(skb: *mut c_void, len: u32, flags: u64) -> i64;
    39 => skb_pull_data(skb: *mut c_void, len: u32) -> i64;
    40 => csum_update(skb: *mut c_void, csum: u32) -> i64;
    41 => set_hash_invalid(skb: *mut c_void);
    42 => get_numa_node_id() -> i64;
    43 => skb_change_head(skb: *mut c_void, len: u32, flags: u64) -> i64;
    44 => xdp_adjust_head(xdp_md: *mut c_void, delta: i32) -> i64;
    45 => probe_read_str(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    46 => get_socket_cookie(skb: *mut c_void) -> u64;
    47 => get_socket_uid(skb: *mut c_void) -> u32;
    48 => set_hash(skb: *mut c_void, hash: u32) -> i64;
    49 => setsockopt(bpf_socket: *mut c_void, level: i32, optname: i32, optval: *mut c_void, optlen: i32) -> i64;
    50 => skb_adjust_room(skb: *mut c_void, len_diff: i32, mode: u32, flags: u64) -> i64;
    51 => redirect_map(map: *mut c_void, key: u64, flags: u64) -> i64;
    52 => sk_redirect_map(skb: *mut c_void, map: *mut c_void, key: u32, flags: u64) -> i64;
    53 => sock_map_update(skops: *mut c_void, map: *mut c_void, key: *mut c_void, flags: u64) -> i64;
    54 => xdp_adjust_meta(xdp_md: *mut c_void, delta: i32) -> i64;
    55 => perf_event_read_value(map: *mut c_void, flags: u64, buf: *mut c_void, buf_size: u32) -> i64;
    56 => perf_prog_read_value(ctx: *mut c_void, buf: *mut c_void, buf_size: u32) -> i64;
    57 => getsockopt(bpf_socket: *mut c_void, level: i32, optname: i32, optval: *mut c_void, optlen: i32) -> i64;
    58 => override_return(regs: *mut c_void, rc: u64) -> i64;
    59 => sock_ops_cb_flags_set(bpf_sock: *mut c_void, argval: i32) -> i64;
    60 => msg_redirect_map(msg: *mut c_void, map: *mut c_void, key: u32, flags: u64) -> i64;
    61 => msg_apply_bytes(msg: *mut c_void, bytes: u32) -> i64;
    62 => msg_cork_bytes(msg: *mut c_void, bytes: u32) -> i64;
    63 => msg_pull_data(msg: *mut c_void, start: u32, end: u32, flags: u64) -> i64;
    64 => bind(ctx: *mut c_void, addr: *mut c_void, addr_len: i32) -> i64;
    65 => xdp_adjust_tail(xdp_md: *mut c_void, delta: i32) -> i64;
    66 => skb_get_xfrm_state(skb: *mut c_void, index: u32, xfrm_state: *mut c_void, size: u32, flags: u64) -> i64;
    67 => get_stack(ctx: *mut c_void, buf: *mut c_void, size: u32, flags: u64) -> i64;
    68 => skb_load_bytes_relative(skb: *const c_void, offset: u32, to: *mut c_void, len: u32, start_header: u32) -> i64;
    69 => fib_lookup(ctx: *mut c_void, params: *mut c_void, plen: i32, flags: u32) -> i64;
    70 => sock_hash_update(skops: *mut c_void, map: *mut c_void, key: *mut c_void, flags: u64) -> i64;
    71 => msg_redirect_hash(msg: *mut c_void, map: *mut c_void, key: *mut c_void, flags: u64) -> i64;
    72 => sk_redirect_hash(skb: *mut c_void, map: *mut c_void, key: *mut c_void, flags: u64) -> i64;
    73 => lwt_push_encap(skb: *mut c_void, kind: u32, hdr: *mut c_void, len: u32) -> i64;
    74 => lwt_seg6_store_bytes(skb: *mut c_void, offset: u32, from: *const c_void, len: u32) -> i64;
    75 => lwt_seg6_adjust_srh(skb: *mut c_void, offset: u32, delta: i32) -> i64;
    76 => lwt_seg6_action(skb: *mut c_void, action: u32, param: *mut c_void, param_len: u32) -> i64;
    77 => rc_repeat(ctx: *mut c_void) -> i64;
    78 => rc_keydown(ctx: *mut c_void, protocol: u32, scancode: u64, toggle: u32) -> i64;
    79 => skb_cgroup_id(skb: *mut c_void) -> u64;
    80 => get_current_cgroup_id() -> u64;
    81 => get_local_storage(map: *mut c_void, flags: u64) -> *mut c_void;
    82 => sk_select_reuseport(reuse: *mut c_void, map: *mut c_void, key: *mut c_void, flags: u64) -> i64;
    83 => skb_ancestor_cgroup_id(skb: *mut c_void, ancestor_level: i32) -> u64;
    84 => sk_lookup_tcp(ctx: *mut c_void, tuple: *mut c_void, tuple_size: u32, netns: u64, flags: u64) -> *mut c_void;
    85 => sk_lookup_udp(ctx: *mut c_void, tuple: *mut c_void, tuple_size: u32, netns: u64, flags: u64) -> *mut c_void;
    86 => sk_release(sock: *mut c_void) -> i64;
    87 => map_push_elem(map: *mut c_void, value: *const c_void, flags: u64) -> i64;
    88 => map_pop_elem(map: *mut c_void, value: *mut c_void) -> i64;
    89 => map_peek_elem(map: *mut c_void, value: *mut c_void) -> i64;
    90 => msg_push_data(msg: *mut c_void, start: u32, len: u32, flags: u64) -> i64;
    91 => msg_pop_data(msg: *mut c_void, start: u32, len: u32, flags: u64) -> i64;
    92 => rc_pointer_rel(ctx: *mut c_void, rel_x: i32, rel_y: i32) -> i64;
    93 => spin_lock(lock: *mut c_void) -> i64;
    94 => spin_unlock(lock: *mut c_void) -> i64;
    95 => sk_fullsock(sk: *mut c_void) -> *mut c_void;
    96 => tcp_sock(sk: *mut c_void) -> *mut c_void;
    97 => skb_ecn_set_ce(skb: *mut c_void) -> i64;
    98 => get_listener_sock(sk: *mut c_void) -> *mut c_void;
    99 => skc_lookup_tcp(ctx: *mut c_void, tuple: *mut c_void, tuple_size: u32, netns: u64, flags: u64) -> *mut c_void;
    100 => tcp_check_syncookie(sk: *mut c_void, iph: *mut c_void, iph_len: u32, th: *mut c_void, th_len: u32) -> i64;
    101 => sysctl_get_name(ctx: *mut c_void, buf: *mut c_char, buf_len: u64, flags: u64) -> i64;
    102 => sysctl_get_current_value(ctx: *mut c_void, buf: *mut c_char, buf_len: u64) -> i64;
    103 => sysctl_get_new_value(ctx: *mut c_void, buf: *mut c_char, buf_len: u64) -> i64;
    104 => sysctl_set_new_value(ctx: *mut c_void, buf: *const c_char, buf_len: u64) -> i64;
    105 => strtol(buf: *const c_char, buf_len: u64, flags: u64, res: *mut i64) -> i64;
    106 => strtoul(buf: *const c_char, buf_len: u64, flags: u64, res: *mut u64) -> i64;
    107 => sk_storage_get(map: *mut c_void, sk: *mut c_void, value: *mut c_void, flags: u64) -> *mut c_void;
    108 => sk_storage_delete(map: *mut c_void, sk: *mut c_void) -> i64;
    109 => send_signal(sig: u32) -> i64;
    110 => tcp_gen_syncookie(sk: *mut c_void, iph: *mut c_void, iph_len: u32, th: *mut c_void, th_len: u32) -> i64;
    111 => skb_output(ctx: *mut c_void, map: *mut c_void, flags: u64, data: *mut c_void, size: u64) -> i64;
    112 => probe_read_user(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    113 => probe_read_kernel(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    114 => probe_read_user_str(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    115 => probe_read_kernel_str(dst: *mut c_void, size: u32, unsafe_ptr: *const c_void) -> i64;
    116 => tcp_send_ack(tp: *mut c_void, rcv_nxt: u32) -> i64;
    117 => send_signal_thread(sig: u32) -> i64;
    118 => jiffies64() -> u64;
    119 => read_branch_records(ctx: *mut c_void, buf: *mut c_void, size: u32, flags: u64) -> i64;
    120 => get_ns_current_pid_tgid(dev: u64, ino: u64, nsdata: *mut c_void, size: u32) -> i64;
    121 => xdp_output(ctx: *mut c_void, map: *mut c_void, flags: u64, data: *mut c_void, size: u64) -> i64;
    122 => get_netns_cookie(ctx: *mut c_void) -> u64;
    123 => get_current_ancestor_cgroup_id(ancestor_level: i32) -> u64;
    124 => sk_assign(skb: *mut c_void, sk: *mut c_void, flags: u64) -> i64;
    125 => ktime_get_boot_ns() -> u64;
    126 => seq_printf(m: *mut c_void, fmt: *const c_char, fmt_size: u32, data: *const c_void, data_len: u32) -> i64;
    127 => seq_write(m: *mut c_void, data: *const c_void, len: u32) -> i64;
    128 => sk_cgroup_id(sk: *mut c_void) -> u64;
    129 => sk_ancestor_cgroup_id(sk: *mut c_void, ancestor_level: i32) -> u64;
    130 => ringbuf_output(ringbuf: *mut c_void, data: *mut c_void, size: u64, flags: u64) -> i64;
    131 => ringbuf_reserve(ringbuf: *mut c_void, size: u64, flags: u64) -> *mut c_void;
    132 => ringbuf_submit(data: *mut c_void, flags: u64);
    133 => ringbuf_discard(data: *mut c_void, flags: u64);
    134 => ringbuf_query(ringbuf: *mut c_void, flags: u64) -> u64;
    135 => csum_level(skb: *mut c_void, level: u64) -> i64;
    136 => skc_to_tcp6_sock(sk: *mut c_void) -> *mut c_void;
    137 => skc_to_tcp_sock(sk: *mut c_void) -> *mut c_void;
    138 => skc_to_tcp_timewait_sock(sk: *mut c_void) -> *mut c_void;
    139 => skc_to_tcp_request_sock(sk: *mut c_void) -> *mut c_void;
    140 => skc_to_udp6_sock(sk: *mut c_void) -> *mut c_void;
    141 => get_task_stack(task: *mut c_void, buf: *mut c_void, size: u32, flags: u64) -> i64;
    142 => load_hdr_opt(skops: *mut c_void, searchby_res: *mut c_void, len: u32, flags: u64) -> i64;
    143 => store_hdr_opt(skops: *mut c_void, from: *const c_void, len: u32, flags: u64) -> i64;
    144 => reserve_hdr_opt(skops: *mut c_void, len: u32, flags: u64) -> i64;
    145 => inode_storage_get(map: *mut c_void, inode: *mut c_void, value: *mut c_void, flags: u64) -> *mut c_void;
    146 => inode_storage_delete(map: *mut c_void, inode: *mut c_void) -> i32;
    147 => d_path(path: *const c_void, buf: *mut c_char, sz: u32) -> i64;
    148 => copy_from_user(dst: *mut c_void, size: u32, user_ptr: *const c_void) -> i64;
    149 => snprintf_btf(str: *mut c_char, str_size: u32, ptr: *mut c_void, btf_ptr_size: u32, flags: u64) -> i64;
    150 => seq_printf_btf(m: *mut c_void, ptr: *mut c_void, ptr_size: u32, flags: u64) -> i64;
    151 => skb_cgroup_classid(skb: *mut c_void) -> u64;
    152 => redirect_neigh(ifindex: u32, params: *mut c_void, plen: i32, flags: u64) -> i64;
    153 => per_cpu_ptr(percpu_ptr: *const c_void, cpu: u32) -> *mut c_void;
    154 => this_cpu_ptr(percpu_ptr: *const c_void) -> *mut c_void;
    155 => redirect_peer(ifindex: u32, flags: u64) -> i64;
    156 => task_storage_get(map: *mut c_void, task: *mut c_void, value: *mut c_void, flags: u64) -> *mut c_void;
    157 => task_storage_delete(map: *mut c_void, task: *mut c_void) -> i64;
    158 => get_current_task_btf() -> *mut c_void;
    159 => bprm_opts_set(bprm: *mut c_void, flags: u64) -> i64;
    160 => ktime_get_coarse_ns() -> u64;
    161 => ima_inode_hash(inode: *mut c_void, dst: *mut c_void, size: u32) -> i64;
    162 => sock_from_file(file: *mut c_void) -> *mut c_void;
    163 => check_mtu(ctx: *mut c_void, ifindex: u32, mtu_len: *mut u32, len_diff: i32, flags: u64) -> i64;
    164 => for_each_map_elem(map: *mut c_void, callback_fn: *mut c_void, callback_ctx: *mut c_void, flags: u64) -> i64;
    165 => snprintf(str: *mut c_char, str_size: u32, fmt: *const c_char, data: *mut u64, data_len: u32) -> i64;
    166 => sys_bpf(cmd: u32, attr: *mut c_void, attr_size: u32) -> i64;
    167 => btf_find_by_name_kind(name: *mut c_char, name_sz: i32, kind: u32, flags: i32) -> i64;
    168 => sys_close(fd: u32) -> i64;
    169 => timer_init(timer: *mut c_void, map: *mut c_void, flags: u64) -> i64;
    170 => timer_set_callback(timer: *mut c_void, callback_fn: *mut c_void) -> i64;
    171 => timer_start(timer: *mut c_void, nsecs: u64, flags: u64) -> i64;
    172 => timer_cancel(timer: *mut c_void) -> i64;
    173 => get_func_ip(ctx: *mut c_void) -> u64;
    174 => get_attach_cookie(ctx: *mut c_void) -> u64;
    175 => task_pt_regs(task: *mut c_void) -> i64;
    176 => get_branch_snapshot(entries: *mut c_void, size: u32, flags: u64) -> i64;
    177 => trace_vprintk(fmt: *const c_char, fmt_size: u32, data: *const c_void, data_len: u32) -> i64;
    178 => skc_to_unix_sock(sk: *mut c_void) -> *mut c_void;
    179 => kallsyms_lookup_name(name: *const c_char, name_sz: i32, flags: i32, res: *mut u64) -> i64;
    180 => find_vma(task: *mut c_void, addr: u64, callback_fn: *mut c_void, callback_ctx: *mut c_void, flags: u64) -> i64;
    181 => r#loop(nr_loops: u32, callback_fn: *mut c_void, callback_ctx: *mut c_void, flags: u64) -> i64;
    182 => strncmp(s1: *const c_char, s1_sz: u32, s2: *const c_char) -> i64;
    183 => get_func_arg(ctx: *mut c_void, n: u32, value: *mut u64) -> i64;
    184 => get_func_ret(ctx: *mut c_void, value: *mut u64) -> i64;
    185 => get_func_arg_cnt(ctx: *mut c_void) -> i64;
    186 => get_retval() -> i32;
    187 => set_retval(retval: i32) -> i32;
    188 => xdp_get_buff_len(xdp_md: *mut c_void) -> u64;
    189 => xdp_load_bytes(xdp_md: *mut c_void, offset: u32, buf: *mut c_void, len: u32) -> i64;
    190 => xdp_store_bytes(xdp_md: *mut c_void, offset: u32, buf: *mut c_void, len: u32) -> i64;
    191 => copy_from_user_task(dst: *mut c_void, size: u32, user_ptr: *const c_void, tsk: *mut c_void, flags: u64) -> i64;
    192 => skb_set_tstamp(skb: *mut c_void, tstamp: u64, tstamp_type: u32) -> i64;
    193 => ima_file_hash(file: *mut c_void, dst: *mut c_void, size: u32) -> i64;
    194 => kptr_xchg(dst: *mut c_void, ptr: *mut c_void) -> *mut c_void;
    195 => map_lookup_percpu_elem(map: *mut c_void, key: *const c_void, cpu: u32) -> *mut c_void;
    196 => skc_to_mptcp_sock(sk: *mut c_void) -> *mut c_void;
    197 => dynptr_from_mem(data: *mut c_void, size: u64, flags: u64, ptr: *mut c_void) -> i64;
    198 => ringbuf_reserve_dynptr(ringbuf: *mut c_void, size: u32, flags: u64, ptr: *mut c_void) -> i64;
    199 => ringbuf_submit_dynptr(ptr: *mut c_void, flags: u64);
    200 => ringbuf_discard_dynptr(ptr: *mut c_void, flags: u64);
    201 => dynptr_read(dst: *mut c_void, len: u64, src: *const c_void, offset: u64, flags: u64) -> i64;
    202 => dynptr_write(dst: *const c_void, offset: u64, src: *mut c_void, len: u64, flags: u64) -> i64;
    203 => dynptr_data(ptr: *const c_void, offset: u64, len: u64) -> *mut c_void;
    204 => tcp_raw_gen_syncookie_ipv4(iph: *mut c_void, th: *mut c_void, th_len: u32) -> i64;
    205 => tcp_raw_gen_syncookie_ipv6(iph: *mut c_void, th: *mut c_void, th_len: u32) -> i64;
    206 => tcp_raw_check_syncookie_ipv4(iph: *mut c_void, th: *mut c_void) -> i64;
    207 => tcp_raw_check_syncookie_ipv6(iph: *mut c_void, th: *mut c_void) -> i64;
    208 => ktime_get_tai_ns() -> u64;
    209 => user_ringbuf_drain(map: *mut c_void, callback_fn: *mut c_void, ctx: *mut c_void, flags: u64) -> i64;
    210 => cgrp_storage_get(map: *mut c_void, cgroup: *mut c_void, value: *mut c_void, flags: u64) -> *mut c_void;
    211 => cgrp_storage_delete(map: *mut c_void, cgroup: *mut c_void) -> i64;
}

#[cfg(test)]
mod tests {
    use super::ALL;

    #[test]
    fn the_numbers_have_no_gap() {
        for (index, &(number, name)) in ALL.iter().enumerate() {
            assert_eq!(number as usize, index + 1, "{name}");
        }
        // Independent anchor checks against include/uapi/linux/bpf.h.
        for &(number, expected) in &[
            (1u32, "map_lookup_elem"),
            (2, "map_update_elem"),
            (3, "map_delete_elem"),
            (5, "ktime_get_ns"),
            (14, "get_current_pid_tgid"),
            (23, "redirect"),
            (35, "get_current_task"),
            (51, "redirect_map"),
            (131, "ringbuf_reserve"),
            (132, "ringbuf_submit"),
            (169, "timer_init"),
            (170, "timer_set_callback"),
            (194, "kptr_xchg"),
            (209, "user_ringbuf_drain"),
            (210, "cgrp_storage_get"),
            (211, "cgrp_storage_delete"),
        ] {
            assert_eq!(ALL[number as usize - 1], (number, expected));
        }
    }
}
