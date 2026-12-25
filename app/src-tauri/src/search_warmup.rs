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

    fn fresh() -> &'static watch::Sender<WarmUps> {
        Box::leak(Box::new(watch::Sender::new(WarmUps::default())))
    }

    #[tokio::test]
    async fn a_warm_up_that_never_starts_is_waited_for_no_longer_than_the_grace() {
        settled_on(fresh(), Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn every_running_warm_up_is_waited_for() {
        let warm_ups = fresh();
        let (first, second) = (begin_on(warm_ups), begin_on(warm_ups));
        let waiting = tokio::spawn(settled_on(warm_ups, Duration::from_secs(60)));
        drop(first);
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "one is still running");
        drop(second);
        waiting.await.unwrap();
        settled_on(warm_ups, Duration::from_secs(60)).await;
    }
}
