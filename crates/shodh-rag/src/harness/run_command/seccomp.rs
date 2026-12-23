//! Linux: the system calls one command may make, as a seccomp filter. Files
//! are Landlock's ([`super::landlock`]); this closes the network and the ways
//! around it:
//! - no new socket of any kind: no connection in or out, loopback included,
//!   and no local service over a Unix socket (Docker, an SSH agent, the
//!   desktop's bus, which could start a program outside the sandbox). A
//!   package install the user approved gets IP sockets, still no other;
//! - a connected pair (`socketpair`), which programs use to talk to their own
//!   children, stays, but only the kinds that stay with their peer: a datagram
//!   pair could be pointed at a service's socket afterwards;
//! - no io_uring, whose requests no filter sees;
//! - no kernel keyrings, which may hold the session's keys;
//! - no System V shared memory, semaphores or message queues and no POSIX
//!   message queues ([`IPC`]): they are not files, so Landlock does not close
//!   those of the user's other programs;
//! - no system call of another architecture (32-bit x86, x32), whose numbers
//!   mean other calls.

use libc::{c_long, c_uint, sock_filter};

/// The architecture the filter's numbers belong to (linux/audit.h).
#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: u32 = 0xC000_00B7;

/// The bit x32's system calls carry on x86-64; no call of arm64 reaches it.
const X32_BIT: u32 = 0x4000_0000;

/// The part of a socket's type that names its kind (the rest are flags).
const SOCKET_KIND: u32 = 0xf;

/// Where `struct seccomp_data` keeps what the filter reads: the call's
/// number, the architecture, and the low half of each argument (both
/// supported architectures are little-endian).
const NUMBER: u32 = 0;
const ARCH: u32 = 4;
const fn argument(index: u32) -> u32 {
    16 + 8 * index
}

const ALLOW: u32 = libc::SECCOMP_RET_ALLOW;
const KILL: u32 = libc::SECCOMP_RET_KILL_PROCESS;
const REFUSE: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
/// As on a kernel without the call: programs fall back to ordinary calls.
const MISSING: u32 = libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32;

/// The calls that reach other programs' System V and POSIX IPC objects. (POSIX
/// shared memory and semaphores are files of `/dev/shm`: Landlock's.)
const IPC: [c_long; 18] = [
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_shmdt,
    libc::SYS_semget,
    libc::SYS_semop,
    libc::SYS_semtimedop,
    libc::SYS_semctl,
    libc::SYS_msgget,
    libc::SYS_msgsnd,
    libc::SYS_msgrcv,
    libc::SYS_msgctl,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_mq_timedsend,
    libc::SYS_mq_timedreceive,
    libc::SYS_mq_notify,
    libc::SYS_mq_getsetattr,
];

const fn code(parts: c_uint) -> u16 {
    parts as u16
}

fn load(offset: u32) -> sock_filter {
    sock_filter {
        code: code(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS),
        jt: 0,
        jf: 0,
        k: offset,
    }
}

fn keep(mask: u32) -> sock_filter {
    sock_filter {
        code: code(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K),
        jt: 0,
        jf: 0,
        k: mask,
    }
}

/// Go on with the next instruction when the loaded value is `value`, else
/// skip `otherwise` instructions.
fn when(value: u32, otherwise: u8) -> sock_filter {
    sock_filter {
        code: code(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K),
        jt: 0,
        jf: otherwise,
        k: value,
    }
}

/// Skip the next instruction when the loaded value is `value`.
fn unless(value: u32) -> sock_filter {
    sock_filter {
        jt: 1,
        jf: 0,
        ..when(value, 0)
    }
}

/// Go on with the next instruction when the loaded value is `value` or more,
/// else skip it.
fn when_at_least(value: u32) -> sock_filter {
    sock_filter {
        code: code(libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K),
        jt: 0,
        jf: 1,
        k: value,
    }
}

fn answer(action: u32) -> sock_filter {
    sock_filter {
        code: code(libc::BPF_RET | libc::BPF_K),
        jt: 0,
        jf: 0,
        k: action,
    }
}

/// A system call's number as the filter compares it.
fn number(call: c_long) -> u32 {
    u32::try_from(call).unwrap_or(u32::MAX)
}

/// The filter of a command; with `network`, one that may open IP sockets.
/// It allows what it does not name.
pub fn filter(network: bool) -> Vec<sock_filter> {
    let mut program = vec![
        load(ARCH),
        unless(ARCHITECTURE),
        answer(KILL),
        load(NUMBER),
        when_at_least(X32_BIT),
        answer(MISSING),
    ];
    for (call, action) in [
        (libc::SYS_keyctl, REFUSE),
        (libc::SYS_add_key, REFUSE),
        (libc::SYS_request_key, REFUSE),
        (libc::SYS_io_uring_setup, MISSING),
    ]
    .into_iter()
    .chain(IPC.map(|call| (call, REFUSE)))
    {
        program.extend([when(number(call), 1), answer(action)]);
    }
    if network {
        program.extend([
            when(number(libc::SYS_socket), 6),
            load(argument(0)),
            when(libc::AF_INET as u32, 1),
            answer(ALLOW),
            when(libc::AF_INET6 as u32, 1),
            answer(ALLOW),
            answer(REFUSE),
        ]);
    } else {
        program.extend([when(number(libc::SYS_socket), 1), answer(REFUSE)]);
    }
    program.extend([
        when(number(libc::SYS_socketpair), 10),
        load(argument(0)),
        unless(libc::AF_UNIX as u32),
        answer(REFUSE),
        load(argument(1)),
        keep(SOCKET_KIND),
        when(libc::SOCK_STREAM as u32, 1),
        answer(ALLOW),
        when(libc::SOCK_SEQPACKET as u32, 1),
        answer(ALLOW),
        answer(REFUSE),
        answer(ALLOW),
    ]);
    program
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the kernel answers to a call, running `program` as it does.
    fn verdict(program: &[sock_filter], arch: u32, call: u32, arguments: [u64; 2]) -> u32 {
        let mut data = [0u8; 64];
        data[0..4].copy_from_slice(&call.to_le_bytes());
        data[4..8].copy_from_slice(&arch.to_le_bytes());
        data[16..24].copy_from_slice(&arguments[0].to_le_bytes());
        data[24..32].copy_from_slice(&arguments[1].to_le_bytes());
        let mut loaded = 0u32;
        let mut at = 0usize;
        loop {
            let step = program[at];
            at += 1;
            let jump = |taken: bool| usize::from(if taken { step.jt } else { step.jf });
            match u32::from(step.code) {
                c if c == libc::BPF_LD | libc::BPF_W | libc::BPF_ABS => {
                    let from = step.k as usize;
                    loaded = u32::from_le_bytes(data[from..from + 4].try_into().unwrap());
                }
                c if c == libc::BPF_ALU | libc::BPF_AND | libc::BPF_K => loaded &= step.k,
                c if c == libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K => {
                    at += jump(loaded == step.k);
                }
                c if c == libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K => {
                    at += jump(loaded >= step.k);
                }
                c if c == libc::BPF_RET | libc::BPF_K => return step.k,
                other => panic!("instruction {other:#x}"),
            }
        }
    }

    #[test]
    fn the_filter_closes_the_network_and_the_ways_around_it() {
        let flags = (libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK) as u64;
        let (stream, datagram) = (libc::SOCK_STREAM as u64, libc::SOCK_DGRAM as u64);
        let unix = libc::AF_UNIX as u64;
        for network in [false, true] {
            let program = filter(network);
            let ask = |call: c_long, arguments: [u64; 2]| {
                verdict(&program, ARCHITECTURE, number(call), arguments)
            };
            for family in [libc::AF_INET, libc::AF_INET6] {
                for kind in [stream, datagram] {
                    assert_eq!(
                        ask(libc::SYS_socket, [family as u64, kind | flags]),
                        if network { ALLOW } else { REFUSE }
                    );
                }
            }
            // Never another kind of socket, an approved install included.
            for family in [
                libc::AF_UNIX,
                libc::AF_NETLINK,
                libc::AF_PACKET,
                libc::AF_VSOCK,
                libc::AF_ALG,
            ] {
                assert_eq!(ask(libc::SYS_socket, [family as u64, stream]), REFUSE);
            }
            // Pairs that stay with their peer only.
            let seqpacket = libc::SOCK_SEQPACKET as u64;
            for kind in [stream, seqpacket] {
                assert_eq!(ask(libc::SYS_socketpair, [unix, kind | flags]), ALLOW);
            }
            for kind in [datagram, libc::SOCK_RAW as u64] {
                assert_eq!(ask(libc::SYS_socketpair, [unix, kind | flags]), REFUSE);
            }
            assert_eq!(
                ask(libc::SYS_socketpair, [libc::AF_TIPC as u64, stream]),
                REFUSE
            );
            assert_eq!(ask(libc::SYS_io_uring_setup, [8, 0]), MISSING);
            for call in [libc::SYS_keyctl, libc::SYS_add_key, libc::SYS_request_key] {
                assert_eq!(ask(call, [0, 0]), REFUSE);
            }
            for call in IPC {
                assert_eq!(ask(call, [0, 0]), REFUSE);
            }
            for call in [
                libc::SYS_read,
                libc::SYS_openat,
                libc::SYS_execve,
                libc::SYS_clone,
                libc::SYS_pipe2,
            ] {
                assert_eq!(ask(call, [0, 0]), ALLOW);
            }
            // Another architecture's numbers mean other calls.
            assert_eq!(verdict(&program, 0x4000_0003, 0, [0, 0]), KILL);
            assert_eq!(
                verdict(&program, ARCHITECTURE, X32_BIT + 41, [unix, stream]),
                MISSING
            );
        }
    }
}
