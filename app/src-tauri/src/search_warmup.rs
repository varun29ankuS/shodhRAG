//! When the search model's warm-up ahead of a question (`warm_search`) is over: work that
//! can wait lets it finish first, so opening the app stays as fast as it is.

use std::sync::OnceLock;
use std::time::Duration;

use tokio::sync::watch;

/// The warm-ups of this process.
#[derive(Debug, Default)]
struct WarmUps {
    started: bool,
    running: usize,
}

fn warm_ups() -> &'static watch::Sender<WarmUps> {
    static WARM_UPS: OnceLock<watch::Sender<WarmUps>> = OnceLock::new();
    WARM_UPS.get_or_init(|| watch::Sender::new(WarmUps::default()))
}

/// A warm-up in progress: over when dropped, however it ended.
pub struct Warming(&'static watch::Sender<WarmUps>);

/// A warm-up starts now.
pub fn begin() -> Warming {
    begin_on(warm_ups())
}

fn begin_on(warm_ups: &'static watch::Sender<WarmUps>) -> Warming {
    warm_ups.send_modify(|w| {
        w.started = true;
        w.running += 1;
    });
    Warming(warm_ups)
}

impl Drop for Warming {
    fn drop(&mut self) {
        self.0
            .send_modify(|w| w.running = w.running.saturating_sub(1));
    }
}

/// Returns once no warm-up is running. One that has not started yet is given `grace` to:
/// a window that opens on a view with no conversation never starts any.
pub async fn settled(grace: Duration) {
    settled_on(warm_ups(), grace).await;
}

async fn settled_on(warm_ups: &'static watch::Sender<WarmUps>, grace: Duration) {
    let mut seen = warm_ups.subscribe();
    let started = tokio::time::timeout(grace, seen.wait_for(|w| w.started))
        .await
        .is_ok();
    if started {
        // The sender is never dropped, so this only ends when the last warm-up does.
        let _ = seen.wait_for(|w| w.running == 0).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::Poll;

    fn fresh() -> &'static watch::Sender<WarmUps> {
        Box::leak(Box::new(watch::Sender::new(WarmUps::default())))
    }

    async fn is_over(mut work: Pin<&mut impl Future<Output = ()>>) -> bool {
        std::future::poll_fn(|cx| Poll::Ready(work.as_mut().poll(cx).is_ready())).await
    }

    #[tokio::test]
    async fn a_warm_up_that_never_starts_is_waited_for_no_longer_than_the_grace() {
        settled_on(fresh(), Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn every_running_warm_up_is_waited_for() {
        let warm_ups = fresh();
        let (first, second) = (begin_on(warm_ups), begin_on(warm_ups));
        let mut waiting = std::pin::pin!(settled_on(warm_ups, Duration::from_secs(60)));
        // Each poll takes the wait as far as it goes now.
        assert!(!is_over(waiting.as_mut()).await, "two are running");
        drop(first);
        assert!(!is_over(waiting.as_mut()).await, "one is still running");
        drop(second);
        assert!(is_over(waiting.as_mut()).await, "none is");
        settled_on(warm_ups, Duration::from_secs(60)).await;
    }
}
