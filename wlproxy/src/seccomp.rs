//! A system-call allowlist, installed with Landlock once the sockets are open. The proxy parses what a qube sends;
//! if that goes wrong, the kernel it can reach is this list and no more. Calls outside it fail with EPERM; a call from
//! another architecture (x32, i386) ends the process. The filter covers every thread (TSYNC).

#[cfg(target_arch = "x86_64")]
pub fn install() -> Result<(), String> {
    use libc::*;
    // Classic BPF and seccomp constants, as in <linux/filter.h> and <linux/seccomp.h>.
    const LD_W_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
    const JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
    const JGE_K: u16 = 0x35; // BPF_JMP | BPF_JGE | BPF_K
    const RET_K: u16 = 0x06; // BPF_RET | BPF_K
    const KILL_PROCESS: u32 = 0x8000_0000;
    const ERRNO: u32 = 0x0005_0000;
    const ALLOW: u32 = 0x7fff_0000;
    const DEFAULT: u32 = ERRNO | EPERM as u32;
    const ARCH_X86_64: u32 = 0xc000_003e;
    const X32_BIT: u32 = 0x4000_0000;
    // What std, the Wayland relay, the clipboard and hardened_malloc use after setup, found with SECCOMP_RET_LOG in
    // the host test. No ioctl: the clipboard sets O_NONBLOCK with fcntl instead.
    const ALLOWED: &[c_long] = &[
        SYS_read, SYS_readv, SYS_write, SYS_writev, SYS_recvmsg, SYS_sendmsg, SYS_recvfrom, SYS_sendto, SYS_poll,
        SYS_ppoll, SYS_close, SYS_accept, SYS_accept4, SYS_socket, SYS_connect, SYS_shutdown, SYS_getsockopt,
        SYS_setsockopt, SYS_getsockname, SYS_getpeername, SYS_fcntl, SYS_dup, SYS_pipe2, SYS_eventfd2,
        SYS_memfd_create, SYS_ftruncate, SYS_lseek, SYS_fstat, SYS_newfstatat, SYS_statx, SYS_mmap, SYS_munmap,
        SYS_mprotect, SYS_madvise, SYS_mremap, SYS_brk, SYS_futex, SYS_clone, SYS_clone3, SYS_set_robust_list,
        SYS_rseq, SYS_rt_sigprocmask, SYS_rt_sigaction, SYS_rt_sigreturn, SYS_sigaltstack, SYS_sched_yield,
        SYS_sched_getaffinity, SYS_getrandom, SYS_clock_gettime, SYS_clock_nanosleep, SYS_nanosleep, SYS_gettid,
        SYS_getpid, SYS_tgkill, SYS_prctl, SYS_exit, SYS_exit_group,
    ];
    let op = |code, k, jt, jf| sock_filter { code, jt, jf, k };
    let mut prog = vec![
        op(LD_W_ABS, 4, 0, 0), // seccomp_data.arch
        op(JEQ_K, ARCH_X86_64, 1, 0),
        op(RET_K, KILL_PROCESS, 0, 0),
        op(LD_W_ABS, 0, 0, 0), // seccomp_data.nr
        op(JGE_K, X32_BIT, 0, 1),
        op(RET_K, KILL_PROCESS, 0, 0),
    ];
    for &nr in ALLOWED {
        prog.push(op(JEQ_K, nr as u32, 0, 1));
        prog.push(op(RET_K, ALLOW, 0, 0));
    }
    prog.push(op(RET_K, DEFAULT, 0, 0));
    let fprog = sock_fprog { len: prog.len() as u16, filter: prog.as_mut_ptr() };
    // SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC. no_new_privs is already set.
    let rc = unsafe { syscall(SYS_seccomp, 1 as c_long, 1 as c_long, &fprog as *const sock_fprog) };
    if rc != 0 {
        return Err(format!("seccomp: {}", std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(not(target_arch = "x86_64"))]
pub fn install() -> Result<(), String> {
    Err("seccomp: no allowlist for this architecture".into())
}
