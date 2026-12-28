//! Transfers side by side: a few workers taking jobs from one list, all on
//! one [`Drive`](super::Drive), whose HTTP client, token source and path map
//! are safe to share between threads.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

/// Run `job` on every item, at most `workers` at a time, and give the answers
/// in the items' order. Once an answer `halts`, no job starts after it: the
/// jobs already running finish, and those never started answer `None`.
pub(crate) fn run<T: Send, R: Send>(
    items: Vec<T>,
    workers: usize,
    job: impl Fn(T) -> R + Sync,
    halts: impl Fn(&R) -> bool + Sync,
) -> Vec<Option<R>> {
    let n = items.len();
    let workers = workers.clamp(1, n.max(1));
    if workers == 1 {
        let mut halted = false;
        return items
            .into_iter()
            .map(|item| {
                if halted {
                    return None;
                }
                let r = job(item);
                halted = halts(&r);
                Some(r)
            })
            .collect();
    }
    let queue = Mutex::new(items.into_iter().enumerate());
    let answers: Mutex<Vec<Option<R>>> = Mutex::new((0..n).map(|_| None).collect());
    let halted = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                if halted.load(Ordering::SeqCst) {
                    return;
                }
                let next = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                let Some((i, item)) = next else {
                    return;
                };
                let r = job(item);
                if halts(&r) {
                    halted.store(true, Ordering::SeqCst);
                }
                answers.lock().unwrap_or_else(|p| p.into_inner())[i] = Some(r);
            });
        }
    });
    answers.into_inner().unwrap_or_else(|p| p.into_inner())
}

/// What the workers of [`in_order`] and the thread that takes their answers
/// share.
struct Line<I, R> {
    items: I,
    /// The next item's number.
    next: usize,
    /// The weight of the items started and not yet taken.
    held: u64,
    /// Answers waiting for an earlier one, with their weights.
    done: BTreeMap<usize, (u64, R)>,
    /// How many items are done or running, once no more will start: the last
    /// has, or a job failed.
    len: Option<usize>,
    /// Nothing more starts: an answer was an error, or a thread panicked.
    stop: bool,
}

struct Shared<I, R> {
    line: Mutex<Line<I, R>>,
    moved: Condvar,
}

impl<I, R> Shared<I, R> {
    fn line(&self) -> MutexGuard<'_, Line<I, R>> {
        self.line.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Stops the line when dropped, so that no thread waits for one that ended
/// early, by an error or a panic.
struct StopOnDrop<'a, I, R> {
    shared: &'a Shared<I, R>,
    armed: bool,
}

impl<I, R> Drop for StopOnDrop<'_, I, R> {
    fn drop(&mut self) {
        if self.armed {
            self.shared.line().stop = true;
            self.shared.moved.notify_all();
        }
    }
}

/// Run `job` on every item, at most `workers` at a time, and give each answer
/// to `take`, on this thread, in the items' order and as soon as those before
/// it are taken. The items started and not yet taken weigh at most `hold`
/// together (one item may weigh more, alone), so answers that wait for a slow
/// earlier one, or for `take`, do not pile up.
///
/// The first error in the items' order, a job's or `take`'s, ends it: nothing
/// after it is taken. Once a job fails no further one starts, and those
/// running finish.
pub(crate) fn in_order<T: Send, R: Send, E: Send>(
    items: impl Iterator<Item = T> + Send,
    workers: usize,
    hold: u64,
    weight: impl Fn(&T) -> u64 + Sync,
    job: impl Fn(T) -> Result<R, E> + Sync,
    mut take: impl FnMut(R) -> Result<(), E>,
) -> Result<(), E> {
    let shared = Shared {
        line: Mutex::new(Line {
            items: items.peekable(),
            next: 0,
            held: 0,
            done: BTreeMap::new(),
            len: None,
            stop: false,
        }),
        moved: Condvar::new(),
    };
    let work = || {
        let mut guard = StopOnDrop {
            shared: &shared,
            armed: true,
        };
        loop {
            let mut line = shared.line();
            let (n, w, item) = loop {
                if line.stop || line.len.is_some() {
                    guard.armed = false;
                    return;
                }
                let Some(w) = line.items.peek().map(&weight) else {
                    line.len = Some(line.next);
                    guard.armed = false;
                    drop(line);
                    shared.moved.notify_all();
                    return;
                };
                if line.held == 0 || line.held.saturating_add(w) <= hold {
                    let item = line.items.next().expect("peeked");
                    let n = line.next;
                    line.next += 1;
                    line.held += w;
                    break (n, w, item);
                }
                line = shared.moved.wait(line).unwrap_or_else(|p| p.into_inner());
            };
            drop(line);
            let answer = job(item);
            let mut line = shared.line();
            if answer.is_err() {
                // Every item before this one has started, so the answers up
                // to it are still to come.
                line.len = Some(line.next);
            }
            line.done.insert(n, (w, answer));
            drop(line);
            shared.moved.notify_all();
        }
    };
    std::thread::scope(|s| {
        let _stop = StopOnDrop {
            shared: &shared,
            armed: true,
        };
        for _ in 0..workers.max(1) {
            s.spawn(work);
        }
        for n in 0.. {
            let mut line = shared.line();
            let (w, answer) = loop {
                if let Some(found) = line.done.remove(&n) {
                    break found;
                }
                // `stop` here is a worker's panic, which the scope passes on.
                if line.len == Some(n) || line.stop {
                    return Ok(());
                }
                line = shared.moved.wait(line).unwrap_or_else(|p| p.into_inner());
            };
            drop(line);
            take(answer?)?;
            shared.line().held -= w;
            shared.moved.notify_all();
        }
        unreachable!("the loop ends with the last item")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn answers_keep_the_items_order_and_never_exceed_the_workers() {
        let running = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let answers = run(
            (0..40u64).collect(),
            8,
            |i| {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                // Later items finish sooner, so the order is not the
                // finishing order.
                std::thread::sleep(Duration::from_millis(40 - i));
                running.fetch_sub(1, Ordering::SeqCst);
                i * 2
            },
            |_| false,
        );
        let got: Vec<u64> = answers.into_iter().map(|a| a.unwrap()).collect();
        assert_eq!(got, (0..40u64).map(|i| i * 2).collect::<Vec<_>>());
        let peak = peak.load(Ordering::SeqCst);
        assert!((2..=8).contains(&peak), "peak {peak}");
    }

    #[test]
    fn a_halting_answer_starts_no_later_job() {
        // One at a time: exactly the items up to the failure run.
        let started = AtomicUsize::new(0);
        let answers = run(
            (0..100).collect(),
            1,
            |i: i32| {
                started.fetch_add(1, Ordering::SeqCst);
                if i == 3 {
                    Err(i)
                } else {
                    Ok(i)
                }
            },
            |r| r.is_err(),
        );
        assert_eq!(started.load(Ordering::SeqCst), 4);
        assert_eq!(answers[3], Some(Err(3)));
        assert!(answers[4..].iter().all(Option::is_none));

        // Side by side: the jobs before the failure wait until it is seen,
        // so the failure lands while they are still running. A job that
        // starts after that has slipped through the moment between the
        // failure and the halt; each worker can start at most one, since
        // such a job holds its worker far longer than that moment lasts.
        let workers = 4;
        let failed = AtomicBool::new(false);
        let late = AtomicUsize::new(0);
        let answers = run(
            (0..100).collect(),
            workers,
            |i: i32| {
                if i == 3 {
                    return Err(i);
                }
                if failed.load(Ordering::SeqCst) {
                    late.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(200));
                    return Ok(i);
                }
                while !failed.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(i)
            },
            |r| {
                let halts = r.is_err();
                if halts {
                    failed.store(true, Ordering::SeqCst);
                }
                halts
            },
        );
        assert_eq!(answers[3], Some(Err(3)));
        assert!(answers[..3].iter().all(Option::is_some));
        let late = late.load(Ordering::SeqCst);
        assert!(late < workers, "{late} jobs started after the failure");
        let answered = answers.iter().filter(|a| a.is_some()).count();
        assert!(answered <= 4 + late, "{answered} answered");
    }

    #[test]
    fn no_items_and_one_worker_are_fine() {
        assert!(run(Vec::<u8>::new(), 8, |i| i, |_| false).is_empty());
        assert_eq!(run(vec![1, 2], 0, |i| i + 1, |_| false), [Some(2), Some(3)]);
    }

    #[test]
    fn answers_are_taken_in_order_within_the_weight_held() {
        let held = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let mut got = Vec::new();
        in_order(
            0..60usize,
            8,
            30,
            |_| 10,
            |i| {
                let now = held.fetch_add(10, Ordering::SeqCst) + 10;
                peak.fetch_max(now, Ordering::SeqCst);
                // The first of each three is the slowest.
                std::thread::sleep(Duration::from_millis(6 - 2 * (i as u64 % 3)));
                Ok::<_, ()>(i)
            },
            |i| {
                held.fetch_sub(10, Ordering::SeqCst);
                got.push(i);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(got, (0..60).collect::<Vec<_>>());
        let peak = peak.load(Ordering::SeqCst);
        assert!((20..=30).contains(&peak), "held {peak}");
    }

    #[test]
    fn an_item_heavier_than_the_hold_runs_alone_and_no_items_is_fine() {
        let mut got = Vec::new();
        in_order(
            [5u64, 100, 5].into_iter(),
            4,
            10,
            |w| *w,
            Ok::<_, ()>,
            |w| {
                got.push(w);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(got, [5, 100, 5]);
        in_order(
            std::iter::empty::<u8>(),
            4,
            10,
            |_| 1,
            Ok::<_, ()>,
            |_| panic!("nothing to take"),
        )
        .unwrap();
    }

    #[test]
    fn the_first_error_in_order_ends_it() {
        // Item 5 fails at once, item 3 later: 3 is the error, and 0 to 2
        // are taken before it.
        let mut got = Vec::new();
        let started = AtomicUsize::new(0);
        let e = in_order(
            0..1000usize,
            4,
            1000,
            |_| 1,
            |i| {
                started.fetch_add(1, Ordering::SeqCst);
                match i {
                    3 => {
                        std::thread::sleep(Duration::from_millis(30));
                        Err(3)
                    }
                    5 => Err(5),
                    _ => Ok(i),
                }
            },
            |i| {
                got.push(i);
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!((e, got), (3, vec![0, 1, 2]));
        // 5 fails while 3 still runs, with room held for every item: without
        // a stop at 5, all of them would run before 3 is done.
        let started = started.load(Ordering::SeqCst);
        assert!(started < 500, "{started} started");

        // A reader that stops ends it too.
        let e = in_order(
            0..1000usize,
            4,
            8,
            |_| 1,
            Ok::<_, i32>,
            |i| if i == 2 { Err(9) } else { Ok(()) },
        );
        assert_eq!(e, Err(9));
    }

    #[test]
    fn a_job_that_panics_is_not_waited_for() {
        let ran = std::panic::catch_unwind(|| {
            in_order(
                0..100usize,
                4,
                4,
                |_| 1,
                |i| {
                    assert!(i != 7, "a job that fails");
                    Ok::<_, ()>(i)
                },
                |_| Ok(()),
            )
        });
        assert!(ran.is_err());
    }
}
