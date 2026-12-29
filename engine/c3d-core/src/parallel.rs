//! Work on several processors at once.

use std::sync::atomic::{AtomicUsize, Ordering};

/// How many threads may work at once, 0 until it is known.
static LIMIT: AtomicUsize = AtomicUsize::new(0);
/// Threads that are helping at the moment.
static HELPERS: AtomicUsize = AtomicUsize::new(0);

/// Set how many threads may work at once.
///
/// The default is the number of processors. `WebAssembly` cannot find that out, and may have
/// no threads at all, so there the default is one.
pub fn set_threads(threads: usize) {
    LIMIT.store(threads.max(1), Ordering::Relaxed);
}

fn limit() -> usize {
    match LIMIT.load(Ordering::Relaxed) {
        0 if cfg!(target_family = "wasm") => 1,
        0 => {
            set_threads(std::thread::available_parallelism().map_or(1, usize::from));
            LIMIT.load(Ordering::Relaxed)
        }
        limit => limit,
    }
}

/// Permission for one more thread, until it is dropped.
struct Helper;

impl Helper {
    fn allowed() -> Option<Self> {
        let more = |helpers| (helpers + 1 < limit()).then_some(helpers + 1);
        let taken = HELPERS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, more);
        taken.ok().map(|_| Self)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        HELPERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Map in order, on as many threads as are free. The work may use this function again.
///
/// # Panics
///
/// If `run` panics.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if limit() == 1 || items.len() < 2 {
        return items.iter().map(run).collect();
    }
    // Small enough that all threads finish at about the same time.
    let size = items.len().div_ceil(limit() * 16);
    let chunks = items.len().div_ceil(size);
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= chunks {
                return done;
            }
            let chunk = &items[index * size..items.len().min((index + 1) * size)];
            done.push((index, chunk.iter().map(&run).collect::<Vec<_>>()));
        }
    };
    let mut done = std::thread::scope(|scope| {
        let helpers: Vec<_> = (1..chunks)
            .map_while(|_| Helper::allowed())
            .map(|helper| {
                scope.spawn(|| {
                    let _helper = helper;
                    work()
                })
            })
            .collect();
        let mut done = work();
        for helper in helpers {
            done.extend(helper.join().expect("a helping thread panicked"));
        }
        done
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().flat_map(|(_, results)| results).collect()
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
        assert_eq!(HELPERS.load(Ordering::Relaxed), 0);
    }
}
