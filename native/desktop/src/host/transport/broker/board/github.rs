//! GitHub lookups own no profile handles. Only the broker may validate the
//! row binding, read AutoFix watches, publish events, or commit cached data.
use super::*;
use std::sync::mpsc;

const PARALLEL_LOOKUPS: usize = 4;

struct Lookup {
    parsed: ParsedGitHubRefUrl,
    cached: bool,
    value: Option<ReferenceLookup>,
}

pub(super) struct Batch {
    started: i64,
    entries: Vec<Lookup>,
}

impl Batch {
    pub(super) fn prepare(state: &State, urls: Vec<ParsedGitHubRefUrl>, fresh: bool) -> Self {
        let started = now_ms();
        let entries = urls
            .into_iter()
            .map(|parsed| {
                let value = if fresh {
                    None
                } else {
                    state.cached_ref(&parsed.url, started).cloned()
                };
                Lookup {
                    parsed,
                    cached: value.is_some(),
                    value,
                }
            })
            .collect();
        Self { started, entries }
    }

    pub(super) fn has_misses(&self) -> bool {
        self.entries.iter().any(|e| !e.cached)
    }

    fn fetch(
        mut self,
        cancelled: &AtomicBool,
        fetch: impl Fn(&ParsedGitHubRefUrl) -> ResultOf<ReferenceLookup> + Sync,
    ) -> ResultOf<Self> {
        let mut misses: Vec<_> = self.entries.iter_mut().filter(|e| !e.cached).collect();
        let size = misses.len().div_ceil(PARALLEL_LOOKUPS).max(1);
        let fetch = &fetch;
        thread::scope(|scope| {
            for group in misses.chunks_mut(size) {
                scope.spawn(move || {
                    for entry in group {
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        // A single inaccessible issue is an unavailable reference,
                        // independent of other entries in this same request.
                        entry.value = fetch(&entry.parsed).ok();
                    }
                });
            }
        });
        if cancelled.load(Ordering::Acquire) {
            return Err("conflict");
        }
        Ok(self)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit(
        self,
        state: &mut State,
        path: &Path,
        resume: &Resume,
        row: usize,
        session: &str,
        project: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let urls: HashSet<String> = self.entries.iter().map(|e| e.parsed.url.clone()).collect();
        let watches: Vec<_> = board::autofix::snapshot_for_project(path, project, &urls)?
            .iter()
            .map(board::project_autofix_watch)
            .collect();
        state.watched_by_row.insert(
            row,
            RowWatch {
                session_id: session.to_owned(),
                urls,
            },
        );
        let mut references = Vec::with_capacity(self.entries.len());
        let now = now_ms();
        for entry in self.entries {
            let url = entry.parsed.url;
            if let Some(newer) = state.ref_cache.get(&url).filter(|v| v.at_ms > self.started) {
                references.push(board::project_reference_lookup(&url, &newer.value));
                continue;
            }
            let Some(found) = entry.value else {
                references.push(
                    json!({"kind":"unavailable","url":url,"unavailableReason":"unavailable"}),
                );
                continue;
            };
            let projected = board::project_reference_lookup(&url, &found);
            if !entry.cached {
                if let ReferenceLookup::Pull(pr) = &found {
                    state.cache_pr(url.clone(), pr.clone(), now);
                }
                if state.cache_ref(url.clone(), found, now) {
                    state.broadcast_github_update(
                        resume,
                        responses,
                        Some(row),
                        &url,
                        &projected,
                    )?;
                }
            }
            references.push(projected);
        }
        Ok(json!({"action":"githubSync","references":references,"watches":watches}))
    }
}

pub(super) struct Worker {
    id: usize,
    token: u32,
    binding: Binding,
    cancelled: Arc<AtomicBool>,
    result: mpsc::Receiver<ResultOf<Batch>>,
    join: Option<thread::JoinHandle<()>>,
}

impl Worker {
    #[cfg(test)]
    pub(super) fn completed(id: usize, binding: Binding, url: ParsedGitHubRefUrl) -> Self {
        let (sender, result) = mpsc::channel();
        let batch = Batch::prepare(&State::default(), vec![url], true);
        assert!(sender.send(Ok(batch)).is_ok());
        Self {
            id,
            token: 7,
            binding,
            cancelled: Arc::new(AtomicBool::new(false)),
            result,
            join: Some(thread::spawn(|| {})),
        }
    }

    pub(super) fn detach(&self, row: usize) {
        if self.id == row {
            self.cancelled.store(true, Ordering::Release);
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(thread) = self.join.take() {
            let _ = thread.join();
        }
    }
}

impl State {
    pub(in super::super) fn busy(&self) -> bool {
        self.sync.is_some()
    }
}

impl Local {
    pub(in super::super) fn start_board_sync(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
    ) -> bool {
        if data["action"] != "githubSync" || self.board.busy() || board::parse_row_id(id).is_err() {
            return false;
        }
        let Ok(BoardRequest::GitHubSync { urls, fresh }) = board::parse_request(data) else {
            return false;
        };
        let batch = Batch::prepare(&self.board, urls, fresh);
        if !batch.has_misses() {
            return false;
        }
        let Ok((binding, _)) = load_binding(path, resume, id) else {
            return false;
        };
        self.board_live
            .sync_session(&mut self.board, &binding.session.id, now_ms() as u64);
        let (sender, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let wake = self.turns.wake.clone();
        let Ok(join) = thread::Builder::new()
            .name("desktop-board-github".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    batch.fetch(&stop, board::github::fetch_reference)
                }))
                .unwrap_or(Err("request_failed"));
                let _ = sender.send(outcome);
                let _ = wake.try_send(Next::Tick);
            })
        else {
            return false;
        };
        self.board.sync = Some(Worker {
            id,
            token,
            binding,
            cancelled,
            result,
            join: Some(join),
        });
        true
    }

    pub(in super::super) fn poll_board(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(worker) = self.board.sync.as_ref() else {
            return Ok(());
        };
        let result = match worker.result.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => Err("request_failed"),
        };
        let mut worker = self.board.sync.take().ok_or("request_failed")?;
        let reply = (|| {
            worker
                .join
                .take()
                .ok_or("request_failed")?
                .join()
                .map_err(|_| "request_failed")?;
            let batch = result?;
            if worker.cancelled.load(Ordering::Acquire)
                || resume.bound(worker.id) != Some(worker.binding.session.id.as_str())
            {
                return Err("conflict");
            }
            let (binding, _) = load_binding(path, resume, worker.id)?;
            if binding != worker.binding {
                return Err("conflict");
            }
            batch.commit(
                &mut self.board,
                path,
                resume,
                worker.id,
                &binding.session.id,
                &binding.project_path,
                responses,
            )
        })();
        let frame = crate::host::services::Frame::local(worker.id, "board", worker.token, || reply)
            .ok_or("request_failed")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn hits_and_network_failures_keep_request_order_and_do_not_poison_cache() {
        let profile = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let urls: Vec<_> = (1..=10)
            .map(|n| {
                board::parse_github_ref_url_str(&format!("https://github.com/Fox/Kettu/issues/{n}"))
                    .unwrap()
            })
            .collect();
        state.cache_ref(
            urls[0].url.clone(),
            ReferenceLookup::Unavailable {
                reason: "not_found".into(),
            },
            now_ms(),
        );
        let calls = AtomicUsize::new(0);
        let batch = Batch::prepare(&state, urls.clone(), false)
            .fetch(&AtomicBool::new(false), |url| {
                calls.fetch_add(1, Ordering::Relaxed);
                if url.number == 3 {
                    return Err("request_failed");
                }
                Ok(ReferenceLookup::Unavailable {
                    reason: "not_found".into(),
                })
            })
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 9);
        let (tx, _rx) = bounded(2);
        let reply = batch
            .commit(
                &mut state,
                profile.path(),
                &Resume::new(None),
                1,
                "session",
                "",
                &tx,
            )
            .unwrap();
        for (pos, url) in urls.iter().enumerate() {
            assert_eq!(reply["references"][pos]["url"], url.url);
        }
        assert_eq!(reply["references"][2]["unavailableReason"], "unavailable");
        assert!(state.cached_ref(&urls[2].url, now_ms()).is_none());
        assert_eq!(state.watched_by_row[&1].urls.len(), 10);
        assert!(Batch::prepare(&state, urls[..2].to_vec(), true).has_misses());
        assert!(!Batch::prepare(&state, urls[..2].to_vec(), false).has_misses());
    }

    #[test]
    fn detached_row_cancels_before_any_more_github_calls() {
        let url = board::parse_github_ref_url_str("https://github.com/Fox/Kettu/pull/1").unwrap();
        let batch = Batch::prepare(&State::default(), vec![url], true);
        assert!(matches!(
            batch.fetch(&AtomicBool::new(true), |_| panic!("cancelled")),
            Err("conflict")
        ));
    }
}
