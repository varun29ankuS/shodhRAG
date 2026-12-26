//! The threads the voice computes on. `xn` shares one pool in the process, made once: it is
//! made here, before the first computation, on threads of our own that run below normal, so
//! speaking takes what the user's work and a built-in model leave.

use std::sync::{mpsc, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Threads for the voice: half the logical processors, 1 to 4. More than four gain little for
/// a model this small and would take them from the answer being written.
pub fn voice_threads() -> usize {
    threads_for(std::thread::available_parallelism().map_or(2, |n| n.get()))
}

fn threads_for(logical_processors: usize) -> usize {
    (logical_processors / 2).clamp(1, 4)
}

/// Makes the pool with `threads` participants, the calling one included. Only the first call
/// decides; returns the pool's size.
pub(super) fn start_pool(threads: usize) -> usize {
    static SIZE: OnceLock<usize> = OnceLock::new();
    *SIZE.get_or_init(|| {
        // The threads first, each waiting for its work: `xn` waits for ever for a worker that
        // never started, so only those that did are counted.
        let mut seats = Vec::new();
        for n in 1..threads.max(1) {
            let (seat, work) = mpsc::channel::<Job>();
            let started = std::thread::Builder::new()
                .name(format!("shodh-voice-{n}"))
                .spawn(move || {
                    run_below_normal();
                    if let Ok(job) = work.recv() {
                        job();
                    }
                });
            match started {
                Ok(_) => seats.push(seat),
                Err(e) => {
                    tracing::warn!(error = %e, "a voice thread did not start; speaking uses fewer");
                    break;
                }
            }
        }
        let config = xn::threadpool::PoolConfig {
            workers: seats.len(),
            spin_budget: None,
        };
        let seats = Mutex::new(seats);
        xn::threadpool::start_pool_with(config, move |job| {
            let seat = seats.lock().unwrap_or_else(|e| e.into_inner()).pop();
            if let Some(seat) = seat {
                // The thread waits on the other end for its whole life.
                let _ = seat.send(job);
            }
        })
    })
}

/// The calling thread runs below normal from here on. macOS is left alone: its lower class
/// moves a thread to the efficiency cores, which are too slow to keep up with speech.
pub(super) fn run_below_normal() {
    #[cfg(windows)]
    std::mem::forget(crate::processing::ocr::priority::BelowNormal::new());
    #[cfg(target_os = "linux")]
    {
        const BEHIND: libc::c_int = 5;
        // SAFETY: on Linux "process 0" is the calling thread; it only sets its nice value.
        // It fails, and changes nothing, where the thread is already further behind.
        let _ = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, BEHIND) };
    }
}

/// Runs `f` once on every thread of the pool.
pub(super) fn on_every_thread(f: impl Fn() + Sync) {
    xn::threadpool::dispatch(|_, _| f());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_voice_takes_half_the_processors_and_at_most_four() {
        for (processors, threads) in [(1, 1), (2, 1), (4, 2), (6, 3), (8, 4), (32, 4)] {
            assert_eq!(threads_for(processors), threads, "{processors}");
        }
    }

    #[test]
    fn the_pool_starts_once_and_every_thread_of_it_works() {
        let size = start_pool(3);
        assert_eq!(start_pool(1), size, "the first call decides");
        let ran = AtomicUsize::new(0);
        on_every_thread(|| {
            ran.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(ran.load(Ordering::SeqCst), size);
    }
}
