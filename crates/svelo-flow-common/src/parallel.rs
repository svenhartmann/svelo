//! Deterministic, zero-dependency chunk parallelism using `std::thread::scope`.

use std::num::NonZeroUsize;

/// Worker count capped by `items` and available CPU threads.
pub fn worker_count(items: usize, min_per_worker: usize) -> usize {
    let min_chunk = min_per_worker.max(1);
    if items < min_chunk.saturating_mul(2) {
        return 1;
    }
    let cpus = std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    cpus.min(items / min_chunk).max(1)
}

/// Process contiguous slices of `items` across scoped OS threads and return
/// per-chunk results in exact input order. Small slices stay on the calling
/// thread to avoid thread-spawn overhead and preserve span context.
pub fn map_chunks<T, R, F>(items: &[T], min_per_worker: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&[T]) -> R + Sync,
{
    let workers = worker_count(items.len(), min_per_worker);
    if workers <= 1 {
        return vec![f(items)];
    }
    let chunk_size = items.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk_size)
            .map(|chunk| {
                let f = &f;
                scope.spawn(move || f(chunk))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("worker thread panicked"))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_chunks_preserves_exact_order_for_small_and_large_inputs() {
        let empty: Vec<usize> = Vec::new();
        let flat = |xs: &[usize]| -> Vec<usize> {
            map_chunks(xs, 8, |chunk| {
                chunk.iter().map(|v| v * 3 + 1).collect::<Vec<_>>()
            })
            .into_iter()
            .flatten()
            .collect()
        };
        assert_eq!(flat(&empty), Vec::<usize>::new());
        let small: Vec<usize> = (0..5).collect();
        assert_eq!(flat(&small), vec![1, 4, 7, 10, 13]);
        let large: Vec<usize> = (0..257).collect();
        let expected: Vec<usize> = large.iter().map(|v| v * 3 + 1).collect();
        assert_eq!(flat(&large), expected);
    }
}
