//! Lookups shared while they are under way: threads that ask for one thing
//! at once send one request, and every one of them gets its answer.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use pk_cli_core::CliError;

/// Lookups under way, by key. A thread asking for a key that another thread
/// is looking up waits for that lookup's answer, success or error, rather
/// than sending a request of its own.
///
/// Nothing is kept once a lookup ends. A success is kept where the caller
/// keeps it, and the caller's `known` check finds it there. An error goes
/// only to the threads that waited on it; the next thread to ask looks
/// again.
pub(crate) struct Flights<T> {
    under_way: Mutex<HashMap<String, Arc<Flight<T>>>>,
}

struct Flight<T> {
    state: Mutex<State<T>>,
    ended: Condvar,
}

enum State<T> {
    Running,
    Done(Result<T, CliError>),
    /// The thread looking stopped with no answer (it panicked), so a thread
    /// that waited looks for itself.
    Abandoned,
}

/// Held by the thread doing a lookup. Dropped without an answer, it lets
/// the waiting threads go to look for themselves.
struct Lead<'a, T> {
    flights: &'a Flights<T>,
    key: &'a str,
    flight: &'a Arc<Flight<T>>,
    ended: bool,
}

impl<T> Lead<'_, T> {
    fn end(&mut self, state: State<T>) {
        self.ended = true;
        // Out of the map before the answer is in, so no thread joins a
        // lookup that has already answered.
        {
            let mut under_way = lock(&self.flights.under_way);
            if under_way
                .get(self.key)
                .is_some_and(|f| Arc::ptr_eq(f, self.flight))
            {
                under_way.remove(self.key);
            }
        }
        *lock(&self.flight.state) = state;
        self.flight.ended.notify_all();
    }
}

impl<T> Drop for Lead<'_, T> {
    fn drop(&mut self) {
        if !self.ended {
            self.end(State::Abandoned);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl<T: Clone> Flights<T> {
    pub(crate) fn new() -> Self {
        Flights {
            under_way: Mutex::new(HashMap::new()),
        }
    }

    /// The answer for `key`: `known`'s, when it has one; else that of the
    /// lookup another thread has under way for `key`, waited for; else
    /// `look`'s, run here while threads asking for `key` meanwhile wait.
    ///
    /// `look` keeps what it finds where `known` reads it before it returns,
    /// so a thread that asks just after the lookup ended finds the answer
    /// there rather than looking again. `known` runs while no lookup for
    /// `key` can start or end.
    pub(crate) fn share(
        &self,
        key: &str,
        known: impl Fn() -> Option<T>,
        look: impl FnOnce() -> Result<T, CliError>,
    ) -> Result<T, CliError> {
        loop {
            let (flight, leads) = {
                let mut under_way = lock(&self.under_way);
                match under_way.get(key) {
                    Some(f) => (Arc::clone(f), false),
                    None => {
                        if let Some(answer) = known() {
                            return Ok(answer);
                        }
                        let f = Arc::new(Flight {
                            state: Mutex::new(State::Running),
                            ended: Condvar::new(),
                        });
                        under_way.insert(key.to_string(), Arc::clone(&f));
                        (f, true)
                    }
                }
            };
            if leads {
                let mut lead = Lead {
                    flights: self,
                    key,
                    flight: &flight,
                    ended: false,
                };
                let answer = look();
                lead.end(State::Done(answer.clone()));
                return answer;
            }
            let mut state = lock(&flight.state);
            loop {
                match &*state {
                    State::Running => {
                        state = flight.ended.wait(state).unwrap_or_else(|p| p.into_inner());
                    }
                    State::Done(answer) => return answer.clone(),
                    State::Abandoned => break,
                }
            }
        }
    }

    /// How many threads wait on the lookup under way for `key`.
    #[cfg(test)]
    fn waiting(&self, key: &str) -> usize {
        // The map and the thread looking hold one each.
        lock(&self.under_way)
            .get(key)
            .map_or(0, |f| Arc::strong_count(f).saturating_sub(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    const THREADS: usize = 8;

    /// Waits until `n` threads wait on `key`, so the lookup answers only
    /// once all of them have joined it.
    fn until_waiting(flights: &Flights<u32>, key: &str, n: usize) {
        let start = Instant::now();
        while flights.waiting(key) < n {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{} of {n} threads joined",
                flights.waiting(key)
            );
            std::thread::yield_now();
        }
    }

    /// `THREADS` threads ask for `key` while the first one's lookup is held
    /// until the rest wait on it; each thread's answer, and how many
    /// lookups ran.
    fn ask_together(
        flights: &Flights<u32>,
        answer: Result<u32, CliError>,
    ) -> (Vec<Result<u32, CliError>>, usize) {
        let looks = AtomicUsize::new(0);
        let (go, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let answers = std::thread::scope(|s| {
            let look = || {
                looks.fetch_add(1, Ordering::SeqCst);
                lock(&held).recv().unwrap();
                answer.clone()
            };
            let first = s.spawn(move || flights.share("k", || None, look));
            // The first thread is looking before the others ask.
            while looks.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            let rest: Vec<_> = (1..THREADS)
                .map(|_| s.spawn(|| flights.share("k", || None, || panic!("a second lookup ran"))))
                .collect();
            until_waiting(flights, "k", THREADS - 1);
            go.send(()).unwrap();
            let mut all = vec![first.join().unwrap()];
            all.extend(rest.into_iter().map(|t| t.join().unwrap()));
            all
        });
        (answers, looks.load(Ordering::SeqCst))
    }

    #[test]
    fn threads_asking_at_once_share_one_lookup() {
        let flights = Flights::new();
        let (answers, looks) = ask_together(&flights, Ok(7));
        assert_eq!(looks, 1);
        assert_eq!(answers.len(), THREADS);
        assert!(answers.iter().all(|a| a.as_ref().ok() == Some(&7)));
    }

    #[test]
    fn an_error_reaches_every_thread_that_waited_and_is_not_kept() {
        let flights = Flights::new();
        let err = CliError::Upstream("listing: the server said no".into());
        let (answers, looks) = ask_together(&flights, Err(err.clone()));
        assert_eq!(looks, 1);
        for a in &answers {
            let e = a.as_ref().unwrap_err();
            assert_eq!(e.exit_code(), 5);
            assert_eq!(e.to_string(), err.to_string());
        }
        // The next thread to ask looks again.
        let again = AtomicUsize::new(0);
        let got = flights.share(
            "k",
            || None,
            || {
                again.fetch_add(1, Ordering::SeqCst);
                Ok(9)
            },
        );
        assert_eq!(got.unwrap(), 9);
        assert_eq!(again.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_known_answer_needs_no_lookup_and_keys_do_not_share() {
        let flights = Flights::new();
        assert_eq!(
            flights
                .share("k", || Some(3), || panic!("looked up"))
                .unwrap(),
            3
        );
        let kept: Mutex<Option<u32>> = Mutex::new(None);
        let known = || *lock(&kept);
        let first = flights.share("k", known, || {
            *lock(&kept) = Some(4);
            Ok(4)
        });
        assert_eq!(first.unwrap(), 4);
        assert_eq!(
            flights
                .share("k", known, || panic!("looked up again"))
                .unwrap(),
            4
        );
        assert_eq!(flights.share("j", || None, || Ok(5)).unwrap(), 5);
    }

    #[test]
    fn a_lookup_that_panics_lets_a_waiting_thread_look_for_itself() {
        let flights: Flights<u32> = Flights::new();
        let (go, held) = mpsc::channel::<()>();
        let held = Mutex::new(held);
        let looks = AtomicUsize::new(0);
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                flights.share(
                    "k",
                    || None,
                    || {
                        looks.fetch_add(1, Ordering::SeqCst);
                        lock(&held).recv().unwrap();
                        panic!("the lookup broke")
                    },
                )
            });
            while looks.load(Ordering::SeqCst) == 0 {
                std::thread::yield_now();
            }
            let second = s.spawn(|| {
                flights.share(
                    "k",
                    || None,
                    || {
                        looks.fetch_add(1, Ordering::SeqCst);
                        Ok(11)
                    },
                )
            });
            until_waiting(&flights, "k", 1);
            go.send(()).unwrap();
            assert!(first.join().is_err(), "the first thread panicked");
            assert_eq!(second.join().unwrap().unwrap(), 11);
        });
        assert_eq!(looks.load(Ordering::SeqCst), 2);
        assert_eq!(flights.waiting("k"), 0);
    }
}
