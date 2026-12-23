//! Per-repository FIFO serialization for mutating Git worktree operations.
//!
//! `git worktree add` reads the metadata records of sibling worktrees and fails if another
//! operation in the same repository is mid-write. Taking all repository keys atomically under one
//! lock prevents deadlocks across multi-repository operations, while mid-queue cancellation
//! forwards predecessor completion to waiters so mutual exclusion is never broken.

use crate::worktrees::git_exec::WorktreeOpError;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::watch;

static LAST: LazyLock<Mutex<HashMap<String, watch::Receiver<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) struct TurnGuard {
    keys: Vec<String>,
    tx: watch::Sender<bool>,
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.tx.send_replace(true);
        let completed = self.tx.subscribe();
        if let Ok(mut map) = LAST.lock() {
            for key in &self.keys {
                if let Some(current) = map.get(key)
                    && current.same_channel(&completed)
                {
                    map.remove(key);
                }
            }
        }
    }
}

/// Acquires exclusive FIFO turns for all `keys` atomically, waiting for prior operations on any
/// of those repositories while honoring `cancel_rx`.
pub(crate) async fn acquire_turn(
    mut keys: Vec<String>,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<TurnGuard, WorktreeOpError> {
    keys.sort();
    keys.dedup();
    if keys.is_empty() {
        let (tx, _rx) = watch::channel(false);
        return Ok(TurnGuard { keys, tx });
    }
    if *cancel_rx.borrow() {
        return Err(WorktreeOpError::Cancelled);
    }

    let (tx, rx) = watch::channel(false);
    let predecessors: Vec<watch::Receiver<bool>> = {
        let mut map = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let mut preds = Vec::new();
        for key in &keys {
            if let Some(prev) = map.insert(key.clone(), rx.clone()) {
                preds.push(prev);
            }
        }
        preds
    };

    let guard = TurnGuard { keys, tx };
    let mut iter = predecessors.into_iter();
    while let Some(mut pred) = iter.next() {
        let cancelled = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|v| *v) => true,
            _ = pred.wait_for(|done| *done) => false,
        };
        if cancelled {
            // Keep our slot live until all predecessors finish so callers queued behind us never
            // overlap with the still-running operation ahead of us.
            let mut remaining = vec![pred];
            remaining.extend(iter);
            tokio::spawn(async move {
                for mut p in remaining {
                    let _ = p.wait_for(|done| *done).await;
                }
                drop(guard);
            });
            return Err(WorktreeOpError::Cancelled);
        }
    }

    if *cancel_rx.borrow() {
        return Err(WorktreeOpError::Cancelled);
    }
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn serializes_overlapping_multi_repo_turns_without_deadlock() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let (_tx1, rx1) = watch::channel(false);
        let (_tx2, rx2) = watch::channel(false);

        let order1 = Arc::clone(&order);
        let t1 = tokio::spawn(async move {
            let _guard = acquire_turn(vec!["turns-test:a".into(), "turns-test:b".into()], rx1)
                .await
                .unwrap();
            order1.lock().unwrap().push("first starts");
            tokio::time::sleep(Duration::from_millis(20)).await;
            order1.lock().unwrap().push("first ends");
        });

        tokio::time::sleep(Duration::from_millis(5)).await;
        let order2 = Arc::clone(&order);
        let t2 = tokio::spawn(async move {
            let _guard = acquire_turn(vec!["turns-test:b".into(), "turns-test:a".into()], rx2)
                .await
                .unwrap();
            order2.lock().unwrap().push("second starts");
            order2.lock().unwrap().push("second ends");
        });

        t1.await.unwrap();
        t2.await.unwrap();
        assert_eq!(
            *order.lock().unwrap(),
            vec!["first starts", "first ends", "second starts", "second ends"]
        );
    }

    #[tokio::test]
    async fn cancelling_a_waiter_never_lets_subsequent_waiters_overlap_running_holder() {
        let key = "turns-test:cancel-preserve".to_owned();
        let (_tx1, rx1) = watch::channel(false);
        let (tx2, rx2) = watch::channel(false);
        let (_tx3, rx3) = watch::channel(false);

        let guard1 = acquire_turn(vec![key.clone()], rx1).await.unwrap();
        let key2 = key.clone();
        let waiter2 = tokio::spawn(async move { acquire_turn(vec![key2], rx2).await });
        tokio::time::sleep(Duration::from_millis(10)).await;

        let entered3 = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entered3_clone = Arc::clone(&entered3);
        let key3 = key.clone();
        let waiter3 = tokio::spawn(async move {
            let _guard3 = acquire_turn(vec![key3], rx3).await.unwrap();
            entered3_clone.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(10)).await;

        tx2.send_replace(true);
        assert!(matches!(
            waiter2.await.unwrap(),
            Err(WorktreeOpError::Cancelled)
        ));
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(
            !entered3.load(std::sync::atomic::Ordering::SeqCst),
            "waiter3 must not enter while guard1 is still held"
        );

        drop(guard1);
        waiter3.await.unwrap();
        assert!(entered3.load(std::sync::atomic::Ordering::SeqCst));
    }
}
