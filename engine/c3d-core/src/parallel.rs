//! Work on several processors at once.

use std::sync::OnceLock;

use rayon::prelude::*;

/// How many threads work at once.
static THREADS: OnceLock<usize> = OnceLock::new();

/// Set how many threads work at once, before the first use of [`parallel_map`].
///
/// The default is the number of processors. `WebAssembly` cannot find that out, and may have
/// no threads at all, so there the default is one: the calling thread.
pub fn set_threads(threads: usize) {
    // Later calls change nothing, as the threads are there already.
    let _ = THREADS.set(threads.max(1));
}

/// Map in order, on all threads. The work may use this function again.
///
/// The threads are started once and stay, because starting them for each piece of work is
/// slow, and in `WebAssembly` threads that end can block each other.
///
/// # Panics
///
/// If `run` panics, or if threads cannot be started.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    let threads = *THREADS.get_or_init(|| {
        if cfg!(target_family = "wasm") {
            1
        } else {
            std::thread::available_parallelism().map_or(1, usize::from)
        }
    });
    if threads == 1 || items.len() < 2 {
        return items.iter().map(run).collect();
    }
    let pool = POOL.get_or_init(|| {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
        pool.build().expect("threads can be started")
    });
    pool.install(|| items.par_iter().map(&run).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_order_also_when_nested() {
        set_threads(4);
        for count in [0, 1, 2, 63, 64, 65, 1000] {
            let items: Vec<usize> = (0..count).collect();
            let sums = parallel_map(&items, |&i| {
                let inner: Vec<usize> = (0..i % 90).collect();
                parallel_map(&inner, |n| n + i).iter().sum::<usize>()
            });
            let expected: Vec<usize> = items
                .iter()
                .map(|&i| (0..i % 90).map(|n| n + i).sum())
                .collect();
            assert_eq!(sums, expected);
        }
    }
}
