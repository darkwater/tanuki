//! The client's locks and its latest-value cell, the same with and without
//! std: std's mutex with the `std` feature, a critical section with
//! `critical-section` (`no_std` targets, which provide its implementation).

#[cfg(not(any(feature = "std", feature = "critical-section")))]
compile_error!("tanuki-client needs the `std` or the `critical-section` feature for its locks");

use event_listener::Event;

/// A lock whose value is only reached inside [`Mutex::with`], so no guard
/// can be held across an `.await`. Locking two different mutexes nested is
/// fine; locking the same one nested deadlocks (std) or panics.
pub(crate) struct Mutex<T> {
    #[cfg(feature = "std")]
    inner: std::sync::Mutex<T>,
    #[cfg(not(feature = "std"))]
    inner: critical_section::Mutex<core::cell::RefCell<T>>,
}

impl<T> Mutex<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            #[cfg(feature = "std")]
            inner: std::sync::Mutex::new(value),
            #[cfg(not(feature = "std"))]
            inner: critical_section::Mutex::new(core::cell::RefCell::new(value)),
        }
    }

    /// Runs `f` with the value locked. Keep it short: without std, it runs
    /// with interrupts disabled.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        #[cfg(feature = "std")]
        {
            f(&mut self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner))
        }
        #[cfg(not(feature = "std"))]
        {
            critical_section::with(|cs| f(&mut self.inner.borrow_ref_mut(cs)))
        }
    }
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// A value plus a notification when it changes; any number of waiters.
pub(crate) struct Latest<T> {
    value: Mutex<T>,
    changed: Event,
}

impl<T: Clone> Latest<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            changed: Event::new(),
        }
    }

    pub(crate) fn get(&self) -> T {
        self.value.with(|value| value.clone())
    }

    /// Replaces the value and wakes every waiter.
    pub(crate) fn set(&self, value: T) {
        self.value.with(|current| *current = value);
        self.changed.notify(usize::MAX);
    }

    /// The value once `accept` returns true for it; at once if it already
    /// does.
    pub(crate) async fn wait_for(&self, accept: impl Fn(&T) -> bool) -> T {
        loop {
            // Listening before checking: a change in between still wakes us.
            let listener = self.changed.listen();
            if let Some(value) = self
                .value
                .with(|value| accept(value).then(|| value.clone()))
            {
                return value;
            }
            listener.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;
    use core::{
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use super::Latest;

    #[test]
    fn wait_for_returns_a_matching_value_at_once() {
        let latest = Latest::new(3);
        let mut wait = pin!(latest.wait_for(|n| *n == 3));
        let poll = wait.as_mut().poll(&mut Context::from_waker(Waker::noop()));
        assert_eq!(poll, Poll::Ready(3));
    }

    #[test]
    fn wait_for_waits_for_a_matching_value() {
        let latest = Arc::new(Latest::new(0));
        let mut wait = pin!(latest.wait_for(|n| *n >= 2));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
        latest.set(1);
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Pending);
        latest.set(2);
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Ready(2));
        assert_eq!(latest.get(), 2);
    }
}
