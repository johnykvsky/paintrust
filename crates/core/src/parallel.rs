//! Splits work on many rows of pixels between the processor's cores.

use std::sync::{Mutex, PoisonError};
use std::thread;

/// Smaller jobs are done before other cores would even have started.
const WORTH_IT: usize = 1 << 17;

/// Calls `f(first_row, rows)` for every band of `band` rows of `out`.
pub fn bands<T: Send>(
    out: &mut [T],
    width: usize,
    band: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    let band = band.max(1);
    let size = width.max(1) * band;
    let count = out.len().div_ceil(size);
    let small = out.len() < WORTH_IT;
    let work = Mutex::new(out.chunks_mut(size).enumerate());
    let run = || {
        loop {
            // The lock is only held while taking the next band.
            let next = work.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((i, rows)) = next else { break };
            f(i * band, rows);
        }
    };
    let threads = if small { 1 } else { cores().min(count) };
    thread::scope(|s| {
        for _ in 1..threads {
            s.spawn(run);
        }
        run();
    });
}

pub fn cores() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get().min(16))
}
