//! Runs one job per file on several threads, for folders where each file costs a round trip.
use std::sync::atomic::{AtomicUsize, Ordering};

/// Threads that wait for files. More than processors: on a network folder the time is waiting.
const READERS: usize = 16;
/// Fewer items are done before the threads have started.
const MIN_ITEMS: usize = 4;

/// Calls `work` for each item on up to 16 threads. The results have the order of `items`.
pub fn map_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    if items.len() < MIN_ITEMS {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let work_until_done = || {
        let mut done = Vec::new();
        loop {
            let position = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(position) else {
                return done;
            };
            done.push((position, work(item)));
        }
    };
    let mut results = Vec::with_capacity(items.len());
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..READERS.min(items.len()))
            .map(|_| scope.spawn(work_until_done))
            .collect();
        for thread in threads {
            match thread.join() {
                Ok(done) => results.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    results.sort_unstable_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, result)| result).collect()
}
