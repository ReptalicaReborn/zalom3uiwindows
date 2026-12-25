//! What is being sent, saved or changed for the user. The process shouldn't end before it's done.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

/// How soon one thing leads to the next, like an answer to what the app does about it.
const FOLLOW_UP: Duration = Duration::from_millis(250);

/// How many things are in hand. All clones share the count.
#[derive(Clone)]
pub struct WorkInHand(Arc<watch::Sender<usize>>);

/// One of them, done when this is dropped.
#[must_use = "it counts as done when this is dropped"]
pub struct Work(WorkInHand);

impl Default for WorkInHand {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }
}

impl WorkInHand {
    pub fn begin(&self) -> Work {
        self.0.send_modify(|count| *count += 1);
        Work(self.clone())
    }

    pub fn is_empty(&self) -> bool {
        *self.0.borrow() == 0
    }

    /// Waits until everything is done, including what follows from it.
    pub async fn finished(&self) {
        let mut count = self.0.subscribe();
        while !self.is_empty() {
            // Only fails once the sender is gone, and we hold it.
            let _ = count.wait_for(|count| *count == 0).await;
            tokio::time::sleep(FOLLOW_UP).await;
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let WorkInHand(count) = &self.0;
        count.send_modify(|count| *count -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn finished_waits_for_everything_and_what_follows() {
        let work = WorkInHand::default();
        assert!(work.is_empty());
        work.finished().await;

        let (first, second) = (work.begin(), work.clone().begin());
        let waiting = work.clone();
        let finished = tokio::spawn(async move { waiting.finished().await });
        drop(first);
        tokio::time::sleep(FOLLOW_UP * 2).await;
        assert!(!work.is_empty() && !finished.is_finished());

        drop(second);
        tokio::time::sleep(FOLLOW_UP / 2).await;
        let next = work.begin();
        tokio::time::sleep(FOLLOW_UP * 2).await;
        assert!(!finished.is_finished(), "one thing led to another");

        drop(next);
        finished.await.unwrap();
        assert!(work.is_empty());
    }
}
