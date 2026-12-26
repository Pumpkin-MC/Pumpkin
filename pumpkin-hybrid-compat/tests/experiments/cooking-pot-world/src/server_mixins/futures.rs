//! `CompletableFuture`, the server's class (Brigadier's suggestions take one), as a code mod
//! uses it: one call of the module runs at a time, so a future completes in the call that
//! completes it and runs its dependants there, in registration order, as the JDK does when
//! completion happens on the completing thread.

use super::{MODULE, Object, add, argument};
use pumpkin_hybrid_compat::aot::general_runtime::{read_array, retain_word};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What a future holds: nothing yet, a value (the module's word), or a failure (the module's
/// throwable, or 0 when it is the host's).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    Pending,
    Value(i64),
    Failed(i64),
}

/// A future and the dependants that wait for it.
pub(super) struct Future {
    pub(super) outcome: Outcome,
    dependants: Vec<Dependant>,
}

/// What runs once a future completes, and the future it completes in turn.
struct Dependant {
    kind: Kind,
    function: i64,
    next: Rc<RefCell<Future>>,
    /// `allOf`'s parts still pending, shared by its dependants.
    remaining: Option<Rc<Cell<usize>>>,
}

#[derive(Clone, Copy)]
enum Kind {
    /// `thenApply(function)`: the next future holds what the function returns.
    Apply,
    /// `thenAccept(consumer)`: the next future holds `null` after the consumer runs.
    Accept,
    /// `thenRun(runnable)`.
    Run,
    /// `thenCompose(function)`: the next future mirrors the returned future's outcome.
    Compose,
    /// `exceptionally(function)`: a failure becomes what the function returns.
    Recover,
    /// `exceptionallyCompose(function)`: a failure maps to the returned future's outcome.
    RecoverCompose,
    /// `allOf(...)`: the next future completes when the last of its futures does.
    All,
}

impl Future {
    /// The module's words it holds, for the module's collector.
    pub(super) fn words(&self) -> Vec<i64> {
        let outcome = match self.outcome {
            Outcome::Value(word) | Outcome::Failed(word) => word,
            Outcome::Pending => 0,
        };
        self.dependants.iter().map(|dependant| dependant.function).chain([outcome]).collect()
    }

    /// Inverts the word it holds, so it is not found in memory, until `show`: that inverted
    /// word; `None` when others wait for this future.
    pub(super) fn hide(&mut self) -> Option<Vec<i64>> {
        if !self.dependants.is_empty() {
            return None;
        }
        self.show();
        Some(match self.outcome {
            Outcome::Value(word) | Outcome::Failed(word) => vec![word],
            Outcome::Pending => Vec::new(),
        })
    }

    pub(super) fn show(&mut self) {
        if let Outcome::Value(word) | Outcome::Failed(word) = &mut self.outcome {
            *word = !*word;
        }
    }
}

fn new_future(outcome: Outcome) -> Rc<RefCell<Future>> {
    Rc::new(RefCell::new(Future { outcome, dependants: Vec::new() }))
}

fn wrap(future: Rc<RefCell<Future>>) -> i64 {
    add(Object::ModFuture(future))
}

pub(super) fn completed(value: i64) -> i64 {
    wrap(new_future(Outcome::Value(value)))
}

/// Runs a module lambda with `arguments`: its result, or the failure it reports.
fn run(function: i64, arguments: &[i64]) -> Outcome {
    let Some(module) = MODULE.get() else { return Outcome::Failed(0) };
    match module.run_lambda(function, arguments) {
        Some(Ok((0, result))) => Outcome::Value(result),
        other => {
            super::warn(&format!("Un paso de CompletableFuture falló: {other:?}"));
            Outcome::Failed(0)
        }
    }
}

/// Completes `future` with `outcome` if it is pending, then its dependants: whether this call
/// completed it.
pub(super) fn complete(future: &Rc<RefCell<Future>>, outcome: Outcome) -> bool {
    if let Outcome::Value(word) | Outcome::Failed(word) = outcome {
        retain_word(word);
    }
    let dependants = {
        let mut state = future.borrow_mut();
        if state.outcome != Outcome::Pending {
            return false;
        }
        state.outcome = outcome;
        std::mem::take(&mut state.dependants)
    };
    for dependant in dependants {
        resolve(dependant, outcome);
    }
    true
}

fn resolve(dependant: Dependant, outcome: Outcome) {
    let next = match (dependant.kind, outcome) {
        (Kind::Apply, Outcome::Value(value)) => run(dependant.function, &[value]),
        (Kind::Accept, Outcome::Value(value)) => match run(dependant.function, &[value]) {
            Outcome::Value(_) => Outcome::Value(0),
            failed => failed,
        },
        (Kind::Run, Outcome::Value(_)) => match run(dependant.function, &[]) {
            Outcome::Value(_) => Outcome::Value(0),
            failed => failed,
        },
        (Kind::Compose, Outcome::Value(value)) => match run(dependant.function, &[value]) {
            Outcome::Value(word) => match super::argument(word) {
                Some(Object::ModFuture(inner)) => inner.borrow().outcome,
                _ => Outcome::Failed(0),
            },
            failed => failed,
        },
        (Kind::Recover, Outcome::Failed(throwable)) => run(dependant.function, &[throwable]),
        (Kind::Recover, value) => value,
        (Kind::RecoverCompose, Outcome::Failed(throwable)) => {
            match run(dependant.function, &[throwable]) {
                Outcome::Value(word) => match super::argument(word) {
                    Some(Object::ModFuture(inner)) => inner.borrow().outcome,
                    _ => Outcome::Failed(0),
                },
                failed => failed,
            }
        }
        (Kind::RecoverCompose, value) => value,
        // `allOf`: a dependant per pending part, sharing the count; the last completes it.
        (Kind::All, Outcome::Failed(throwable)) => Outcome::Failed(throwable),
        (Kind::All, _) => {
            let Some(remaining) = &dependant.remaining else { return };
            remaining.set(remaining.get().saturating_sub(1));
            if remaining.get() > 0 {
                return;
            }
            Outcome::Value(0)
        }
        (_, failed) => failed,
    };
    complete(&dependant.next, next);
}

/// Adds a dependant of `kind` to `future`, or runs it now if `future` is complete: the next
/// future.
fn then(future: &Rc<RefCell<Future>>, kind: Kind, function: i64) -> i64 {
    let next = new_future(Outcome::Pending);
    let outcome = future.borrow().outcome;
    let dependant = Dependant { kind, function, next: next.clone(), remaining: None };
    if outcome == Outcome::Pending {
        // The function lives until the future completes, in a later call.
        retain_word(function);
        future.borrow_mut().dependants.push(dependant);
    } else {
        resolve(dependant, outcome);
    }
    wrap(next)
}

pub(super) fn serve(class: &str, name: &str, this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
    if class != "CompletableFuture" {
        return None;
    }
    let future = match &this {
        Some(Object::ModFuture(future)) => Some(future.clone()),
        _ => None,
    };
    let answer = match (name, future) {
        ("<init>", _) => Some(wrap(new_future(Outcome::Pending))),
        ("completedFuture", _) => Some(wrap(new_future(Outcome::Value(arguments[0])))),
        // The supplier runs now: nothing else runs the module meanwhile.
        ("supplyAsync", _) => Some(wrap(new_future(run(arguments[0], &[])))),
        ("runAsync", _) => Some(wrap(new_future(match run(arguments[0], &[]) {
            Outcome::Value(_) => Outcome::Value(0),
            failed => failed,
        }))),
        ("allOf", _) => {
            let parts: Vec<Rc<RefCell<Future>>> = read_array(arguments[0])?
                .into_iter()
                .filter_map(|word| match argument(word)? {
                    Object::ModFuture(future) => Some(future),
                    _ => None,
                })
                .collect();
            let all = new_future(Outcome::Pending);
            let pending: Vec<_> = parts.iter().filter(|part| part.borrow().outcome == Outcome::Pending).cloned().collect();
            if let Some(failed) = parts.iter().find_map(|part| match part.borrow().outcome {
                Outcome::Failed(throwable) => Some(throwable),
                _ => None,
            }) {
                complete(&all, Outcome::Failed(failed));
            } else if pending.is_empty() {
                complete(&all, Outcome::Value(0));
            } else {
                let remaining = Rc::new(Cell::new(pending.len()));
                for part in pending {
                    part.borrow_mut().dependants.push(Dependant { kind: Kind::All, function: 0, next: all.clone(), remaining: Some(remaining.clone()) });
                }
            }
            Some(wrap(all))
        }
        ("complete", Some(future)) => Some(i64::from(complete(&future, Outcome::Value(arguments[0])))),
        ("completeExceptionally", Some(future)) => Some(i64::from(complete(&future, Outcome::Failed(arguments[0])))),
        ("isDone", Some(future)) => Some(i64::from(future.borrow().outcome != Outcome::Pending)),
        ("isCompletedExceptionally", Some(future)) => Some(i64::from(matches!(future.borrow().outcome, Outcome::Failed(_)))),
        // shortcut: a future still pending at `join`/`get` cannot wait here (one call runs at a
        // time), so it reports unsupported; complete it on the server's thread when a mod
        // waits on work the server does later.
        ("join" | "get" | "getNow", Some(future)) => match future.borrow().outcome {
            Outcome::Value(value) => Some(value),
            Outcome::Pending if name == "getNow" => Some(arguments[0]),
            _ => None,
        },
        ("thenApply" | "thenApplyAsync", Some(future)) => {
            Some(then(&future, Kind::Apply, arguments[0]))
        }
        ("thenAccept" | "thenAcceptAsync", Some(future)) => {
            Some(then(&future, Kind::Accept, arguments[0]))
        }
        ("thenRun" | "thenRunAsync", Some(future)) => {
            Some(then(&future, Kind::Run, arguments[0]))
        }
        ("thenCompose" | "thenComposeAsync", Some(future)) => {
            Some(then(&future, Kind::Compose, arguments[0]))
        }
        ("exceptionally", Some(future)) => Some(then(&future, Kind::Recover, arguments[0])),
        ("exceptionallyCompose", Some(future)) => {
            Some(then(&future, Kind::RecoverCompose, arguments[0]))
        }
        ("instanceof", _) => Some(i64::from(matches!(this, Some(Object::ModFuture(_))))),
        _ => return None,
    };
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_completes_with_its_last_part() {
        let parts: Vec<_> = (0..3).map(|_| new_future(Outcome::Pending)).collect();
        let all = new_future(Outcome::Pending);
        let remaining = Rc::new(Cell::new(parts.len()));
        for part in &parts {
            part.borrow_mut().dependants.push(Dependant { kind: Kind::All, function: 0, next: all.clone(), remaining: Some(remaining.clone()) });
        }
        assert!(complete(&parts[0], Outcome::Value(1)));
        assert!(complete(&parts[2], Outcome::Value(3)));
        assert_eq!(all.borrow().outcome, Outcome::Pending);
        assert!(!complete(&parts[0], Outcome::Value(9)), "a future completes once");
        assert!(complete(&parts[1], Outcome::Value(2)));
        assert_eq!(all.borrow().outcome, Outcome::Value(0));
    }

    #[test]
    fn a_hidden_future_shows_the_same_again() {
        let mut future = Future { outcome: Outcome::Value(40), dependants: Vec::new() };
        assert_eq!(future.hide(), Some(vec![!40]));
        assert_eq!(future.outcome, Outcome::Value(!40));
        future.show();
        assert_eq!(future.outcome, Outcome::Value(40));
        let next = new_future(Outcome::Pending);
        future.dependants.push(Dependant { kind: Kind::Run, function: 0, next, remaining: None });
        assert_eq!(future.hide(), None);
        assert_eq!(future.outcome, Outcome::Value(40));
    }

    #[test]
    fn a_failure_reaches_all_of() {
        let part = new_future(Outcome::Pending);
        let all = new_future(Outcome::Pending);
        part.borrow_mut().dependants.push(Dependant { kind: Kind::All, function: 0, next: all.clone(), remaining: Some(Rc::new(Cell::new(1))) });
        complete(&part, Outcome::Failed(7));
        assert_eq!(all.borrow().outcome, Outcome::Failed(7));
    }
}
