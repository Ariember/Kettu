// Pure type definitions for the native Rust send-recovery kernel bindings.

export type SendRecoveryMethod = 'sessions.create' | 'sessions.prompt' | 'sessions.queue'

export interface SendRecoveryBeginInput {
  remote: boolean
  method: SendRecoveryMethod
  row: number
  hasRestore: boolean
  scope?: string | null
  messageFp?: string | null
  optionsFp?: string | null
  candidateRequestId?: string | null
}

export interface SendRecoveryBeginResult {
  status: 'busy' | 'local' | 'remote'
  sendId: number | null
  requestId: string | null
  reusedAttemptId: number | null
}

export interface SendRecoveryDispatchResult {
  status: 'session_closed' | 'already_confirmed' | 'issue'
  first: boolean
  requestId: string | null
  abortAttemptIds: number[]
  dropContentAttemptIds: number[]
}

export type SendRecoveryRequestPlan = 'session_closed' | 'send_original' | 'send_plain'

export type SendRecoveryRequestErrorAction = 'rethrow' | 'restore_and_retry'

export type SendRecoveryRestoreResult = 'session_closed' | 'send_plain'

export interface SendRecoveryFailureResult {
  action: 'throw' | 'unanswered' | 'watch'
  reinsertedAttemptId: number | null
  attemptId: number | null
  requestId: string | null
  firstWaitMs: number | null
  graceMs: number | null
  abortAttemptIds: number[]
  dropContentAttemptIds: number[]
}

export interface SendRecoveryConfirmResult {
  action: 'stop' | 'wait' | 'confirmed_late' | 'recover_prompt' | 'recover_replay'
  waitMs: number | null
}

export interface SendRecoveryRecoverResult {
  accepted: boolean
  abortAttemptIds: number[]
  dropContentAttemptIds: number[]
}

export interface SendRecoveryCloseResult {
  abortAttemptIds: number[]
  dropContentAttemptIds: number[]
}

export interface NativeSendRecoveryHandle {
  canSleep(): boolean
  stopWatching(row: number): number[]
  close(): SendRecoveryCloseResult
  beginSend(input: SendRecoveryBeginInput): SendRecoveryBeginResult
  canRestore(sendId: number, current: boolean): boolean
  onDispatchReady(sendId: number, current: boolean): SendRecoveryDispatchResult
  planRequest(
    sendId: number,
    first: boolean,
    hasUnarchive: boolean,
    current: boolean,
  ): SendRecoveryRequestPlan
  onRequestError(
    sendId: number,
    errorCode: string | null | undefined,
    errorMessage: string | null | undefined,
    current: boolean,
  ): SendRecoveryRequestErrorAction
  onRestoreComplete(sendId: number, current: boolean): SendRecoveryRestoreResult
  onRemoteFailure(
    sendId: number,
    errorCode: string | null | undefined,
    errorMessage: string | null | undefined,
    isPreviewError: boolean,
    current: boolean,
  ): SendRecoveryFailureResult
  canCheckConfirm(attemptId: number, current: boolean): boolean
  onConfirmCheck(
    attemptId: number,
    sent: boolean,
    errorCode: string | null | undefined,
    current: boolean,
  ): SendRecoveryConfirmResult
  onGraceExpired(attemptId: number): void
  onRecovered(attemptId: number, current: boolean): SendRecoveryRecoverResult
  finishSend(sendId: number): void
}

export interface SendRecoveryKernel {
  sendRecoveryRejectsUnarchive(code?: string | null, message?: string | null): boolean
  NativeSendRecovery: new (maxKept?: number | null) => NativeSendRecoveryHandle
}
