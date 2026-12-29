//! Native streaming usage log readers executed asynchronously on Tokio's blocking pool.
//! Combines file/zstd streaming, line framing, cursor tail fingerprinting, JSONL decoding,
//! and token extraction inside Rust without round-tripping raw lines across N-API.

mod antigravity;
mod claude;
mod codex;
pub(crate) mod common;
mod grok;
mod pi;
mod stream;
pub(crate) mod unknown;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;

pub use antigravity::{
    NativeAntigravityTranscriptRequest, NativeAntigravityTranscriptResult,
    NativeAntigravityTranscriptStep,
};
pub use claude::{
    NativeClaudeScanRequest, NativeClaudeScanResult, NativeModelTotal, NativeRunningTotal,
    NativeSessionTotals,
};
pub use codex::{
    NativeCodexRolloutRequest, NativeCodexRolloutResult, NativeCodexTimelineEvent,
    NativeCodexTimelineRequest, NativeCodexTimelineResult, NativeCodexTokens,
};
pub use common::NativeUsageRow;
pub use grok::{NativeGrokSessionRequest, NativeGrokSessionResult};
pub use pi::{NativePiScanRequest, NativePiScanResult};
pub use stream::{NativeZstdStream, open_zstd_stream};

use common::UsageError;

/// Cancellable async handle for running native usage log scans without blocking
/// the Node.js event loop. `cancel()` may be called concurrently while a scan runs.
#[napi]
pub struct NativeUsageReader {
    cancelled: Arc<AtomicBool>,
    pending_codex_replay: Arc<Mutex<Option<Box<codex::PendingCodexReplay>>>>,
}

impl Drop for NativeUsageReader {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[napi]
impl NativeUsageReader {
    #[napi]
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut slot) = self.pending_codex_replay.lock() {
            *slot = None;
        }
    }

    #[napi]
    pub fn scan_claude_log<'env>(
        &self,
        env: &'env Env,
        request: NativeClaudeScanRequest,
    ) -> Result<PromiseRaw<'env, NativeClaudeScanResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || claude::scan_claude_log_sync(request, &cancelled))
                .await
                .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
                .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn scan_codex_rollout<'env>(
        &self,
        env: &'env Env,
        request: NativeCodexRolloutRequest,
    ) -> Result<PromiseRaw<'env, NativeCodexRolloutResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        let pending_slot = Arc::clone(&self.pending_codex_replay);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || {
                let outcome = codex::scan_codex_rollout_sync(request, &cancelled)?;
                match outcome {
                    codex::CodexRolloutOutcome::Done(result) => Ok(result),
                    codex::CodexRolloutOutcome::NeedsReplay { result, pending } => {
                        let mut slot = pending_slot.lock().map_err(|_| {
                            UsageError::Processing("Codex replay state lock poisoned")
                        })?;
                        if cancelled.load(Ordering::Acquire) {
                            return Err(UsageError::Cancelled);
                        }
                        if slot.is_some() {
                            return Err(UsageError::InvalidArg(
                                "A Codex replay is already pending".into(),
                            ));
                        }
                        *slot = Some(pending);
                        Ok(result)
                    }
                }
            })
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
            .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn finish_codex_replay<'env>(
        &self,
        env: &'env Env,
        parent_signatures: Vec<String>,
    ) -> Result<PromiseRaw<'env, NativeCodexRolloutResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        let pending_slot = Arc::clone(&self.pending_codex_replay);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || {
                if cancelled.load(Ordering::Acquire) {
                    return Err(UsageError::Cancelled);
                }
                let pending = {
                    let mut slot = pending_slot
                        .lock()
                        .map_err(|_| UsageError::Processing("Codex replay state lock poisoned"))?;
                    slot.take()
                }
                .ok_or_else(|| {
                    UsageError::InvalidArg("No pending Codex fork replay state".to_string())
                })?;
                codex::finish_codex_replay_sync(*pending, parent_signatures, &cancelled)
            })
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
            .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn scan_codex_timeline<'env>(
        &self,
        env: &'env Env,
        request: NativeCodexTimelineRequest,
    ) -> Result<PromiseRaw<'env, NativeCodexTimelineResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || {
                codex::scan_codex_timeline_sync(request, &cancelled)
            })
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
            .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn scan_pi_log<'env>(
        &self,
        env: &'env Env,
        request: NativePiScanRequest,
    ) -> Result<PromiseRaw<'env, NativePiScanResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || pi::scan_pi_log_sync(request, &cancelled))
                .await
                .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
                .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn scan_antigravity_transcript<'env>(
        &self,
        env: &'env Env,
        request: NativeAntigravityTranscriptRequest,
    ) -> Result<PromiseRaw<'env, NativeAntigravityTranscriptResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || {
                antigravity::scan_antigravity_transcript_sync(request, &cancelled)
            })
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
            .map_err(UsageError::into_napi)
        })
    }

    #[napi]
    pub fn scan_grok_session<'env>(
        &self,
        env: &'env Env,
        request: NativeGrokSessionRequest,
    ) -> Result<PromiseRaw<'env, NativeGrokSessionResult>> {
        let cancelled = Arc::clone(&self.cancelled);
        env.spawn_future(async move {
            tokio::task::spawn_blocking(move || grok::scan_grok_session_sync(request, &cancelled))
                .await
                .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Usage scan task failed"))?
                .map_err(UsageError::into_napi)
        })
    }
}

#[napi]
pub fn create_usage_reader() -> NativeUsageReader {
    NativeUsageReader {
        cancelled: Arc::new(AtomicBool::new(false)),
        pending_codex_replay: Arc::new(Mutex::new(None)),
    }
}
