//! Work on several processors at once.

use std::cell::Cell;
use std::sync::{Mutex, OnceLock, PoisonError};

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

/// What is being done, by number, 0 being nothing.
static NAMES: Mutex<Vec<Option<String>>> = Mutex::new(Vec::new());

thread_local! {
    static DOING: Cell<usize> = const { Cell::new(0) };
}

/// Do something with a name, which [`doing`] tells meanwhile, also on threads that help.
pub fn named<R>(name: &str, run: impl FnOnce() -> R) -> R {
    struct Done(usize);
    impl Drop for Done {
        fn drop(&mut self) {
            let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
            names[self.0 - 1] = None;
        }
    }
    let number = {
        let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        let free = names.iter().position(Option::is_none);
        let at = free.unwrap_or_else(|| {
            names.push(None);
            names.len() - 1
        });
        names[at] = Some(name.into());
        at + 1
    };
    let _done = Done(number);
    numbered(number, run)
}

/// The name of what this thread is working on, for messages about a breakdown.
pub fn doing() -> Option<String> {
    let number = DOING.get().checked_sub(1)?;
    // A thread that breaks down must not wait for itself.
    NAMES.try_lock().ok()?.get(number)?.clone()
}

fn numbered<R>(number: usize, run: impl FnOnce() -> R) -> R {
    struct Before(usize);
    impl Drop for Before {
        fn drop(&mut self) {
            DOING.set(self.0);
        }
    }
    let _before = Before(DOING.replace(number));
    run()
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
    let number = DOING.get();
    let run = |item| numbered(number, || run(item));
    pool.install(|| items.par_iter().map(run).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_know_what_they_do() {
        set_threads(4);
        let names: Vec<String> = (0..40).map(|i| format!("part {i}")).collect();
        let told = parallel_map(&names, |name| {
            let items = [0; 200];
            named(name, || parallel_map(&items, |_| doing().is_some()));
            let told = named(name, || parallel_map(&items, |_| DOING.get()));
            assert_eq!(doing(), None);
            told.iter().all(|number| *number == told[0] && *number > 0)
        });
        assert!(told.into_iter().all(|right| right));
        assert_eq!(named("a", || named("b", doing)), Some("b".into()));
    }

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
