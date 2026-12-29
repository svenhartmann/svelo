//! CPU time of the calling thread, so growth-ratio tests do not depend on machine load.
//! Shared by all growth-ratio tests via the dev-only `svelo-test-support` crate.
//! Only the calling thread counts: do not measure code that starts worker threads.
#![allow(dead_code)]

use std::time::Duration;

#[cfg(unix)]
fn now() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[cfg(windows)]
fn now() -> Duration {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentThread, GetThreadTimes},
    };
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the pseudo handle of the current thread and four valid out pointers.
    let ok = unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut kernel, &mut user) };
    assert_ne!(ok, 0, "GetThreadTimes failed");
    let ticks = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
    Duration::from_nanos((ticks(kernel) + ticks(user)) * 100) // 100 ns units
}

/// CPU time the calling thread spends in `f`.
pub fn cpu(f: impl FnOnce()) -> Duration {
    let start = now();
    f();
    now() - start
}

/// Minimum CPU duration (20 ms) for the small input in growth-ratio tests,
/// keeping the denominator above timer noise.
pub const MIN_SMALL_SECS: f64 = 0.02;

/// Seconds of CPU time of the fastest of `runs` runs of `f`.
pub fn fastest(runs: usize, mut f: impl FnMut()) -> f64 {
    (0..runs)
        .map(|_| cpu(&mut f).as_secs_f64())
        .fold(f64::MAX, f64::min)
}

/// CPU seconds of `(small, large)` as the fastest of `runs` batches, repeating
/// both closures equally (`reps = 1, ...`) until the fastest `small` batch
/// spends at least [`MIN_SMALL_SECS`] of thread CPU time.
///
/// Repeating both inputs the same number of times leaves `large / small`
/// invariant while preventing fast CPUs or fast filesystems from tripping the
/// 20 ms clock floor.
pub fn fastest_pair(runs: usize, mut small: impl FnMut(), mut large: impl FnMut()) -> (f64, f64) {
    const MAX_REPS: usize = 4096;
    let mut reps = 1usize;
    loop {
        // Interleave small and large within each run so instrumentation/CPU drift affects both
        // equally, and only return once the returned `small` meets the floor (or hits `MAX_REPS`).
        let (mut s, mut l) = (f64::MAX, f64::MAX);
        for _ in 0..runs {
            s = s.min(
                cpu(|| {
                    for _ in 0..reps {
                        small();
                    }
                })
                .as_secs_f64(),
            );
            l = l.min(
                cpu(|| {
                    for _ in 0..reps {
                        large();
                    }
                })
                .as_secs_f64(),
            );
        }
        if s >= MIN_SMALL_SECS || reps >= MAX_REPS {
            return (s, l);
        }
        let scale = if s > 0.0 {
            ((MIN_SMALL_SECS * 1.25 / s).ceil() as usize).clamp(2, MAX_REPS)
        } else {
            2
        };
        reps = reps.saturating_mul(scale).min(MAX_REPS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spin(n: u64) -> u64 {
        (0..n).fold(0, |a, i| std::hint::black_box(a ^ i.wrapping_mul(31)))
    }

    #[test]
    fn busy_work_counts_in_proportion_and_sleeping_does_not() {
        let (small, large) = fastest_pair(
            3,
            || {
                spin(20_000_000);
            },
            || {
                spin(40_000_000);
            },
        );
        assert!(small >= MIN_SMALL_SECS, "small {small}s");
        let ratio = large / small;
        assert!((1.5..2.7).contains(&ratio), "ratio {ratio}");
        let slept = cpu(|| std::thread::sleep(Duration::from_millis(200)));
        assert!(slept < Duration::from_millis(20), "{slept:?}");
    }

    #[test]
    fn fastest_pair_lifts_fast_small_runs_above_the_clock_floor() {
        let (small, large) = fastest_pair(
            3,
            || {
                spin(500_000);
            },
            || {
                spin(1_000_000);
            },
        );
        assert!(small >= MIN_SMALL_SECS, "small {small}s");
        let ratio = large / small;
        assert!((1.4..3.0).contains(&ratio), "ratio {ratio}");
    }

    #[test]
    fn fastest_pair_keeps_small_above_floor_after_warmup() {
        let mut calls = 0usize;
        let (small, large) = fastest_pair(
            3,
            || {
                calls += 1;
                if calls <= 2 {
                    spin(20_000_000);
                } else {
                    spin(500_000);
                }
            },
            || {
                spin(1_000_000);
            },
        );
        assert!(small >= MIN_SMALL_SECS, "small {small}s");
        let ratio = large / small;
        assert!((1.4..3.0).contains(&ratio), "ratio {ratio}");
    }
}
