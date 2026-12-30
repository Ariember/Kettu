import { randomUUID } from 'node:crypto'
import { setTimeout as delay } from 'node:timers/promises'
import type { HostParams, HostResult } from '@shared/agent-host'
import { fingerprint } from '@shared/pending-send'
import { isPortError, portErrorCode } from '@shared/port-rpc'
import type { UserContent } from '@shared/thread'
import { hostKernel } from '../../../src/agent-host/native-kernel'
import type { NativeSendRecoveryHandle } from '../../../src/agent-host/native-send-recovery'
import { sendLiveMessage, type LiveMessage, type SendLiveMessageOptions } from './live-attachments'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

type Method = 'sessions.create' | 'sessions.prompt' | 'sessions.queue'

function errorInfo(error: unknown): { code: string | null; message: string | null } {
  if (isPortError(error)) return { code: error.code, message: error.message }
  return { code: portErrorCode(error), message: null }
}

// A restriction, a timeout or a validation error about another field cannot prove the
// host rejected this send before dispatch. Only a named, unsupported field can do that.
export function rejectsUnarchive(error: unknown): boolean {
  if (!isPortError(error)) return false
  return hostKernel().sendRecoveryRejectsUnarchive(error.code, error.message)
}

export class LiveSends {
  private readonly native: NativeSendRecoveryHandle
  private readonly controllers = new Map<number, AbortController>()
  private readonly contentByAttempt = new Map<number, UserContent[]>()

  constructor(
    private readonly port: HostRequester,
    private readonly attachments: SendLiveMessageOptions,
  ) {
    const { NativeSendRecovery } = hostKernel()
    this.native = new NativeSendRecovery()
  }

  stopWatching(row: number): void {
    this.abortAttempts(this.native.stopWatching(row))
  }

  canSleep(): boolean {
    return this.native.canSleep()
  }

  close(): void {
    const cleanup = this.native.close()
    this.applyCleanup(cleanup.abortAttemptIds, cleanup.dropContentAttemptIds)
    for (const controller of this.controllers.values()) controller.abort()
    this.controllers.clear()
    this.contentByAttempt.clear()
  }

  private abortAttempts(ids: readonly number[]): void {
    for (const id of ids) {
      const controller = this.controllers.get(id)
      if (controller) {
        this.controllers.delete(id)
        controller.abort()
      }
    }
  }

  private applyCleanup(abortIds: readonly number[], dropContentIds: readonly number[]): void {
    this.abortAttempts(abortIds)
    for (const id of dropContentIds) this.contentByAttempt.delete(id)
  }

  async send<M extends Method>(
    method: M,
    message: LiveMessage & { id: number },
    project: () => string,
    scope: string,
    options: unknown,
    current: () => boolean,
    prepare: (content: UserContent[]) => HostParams<M> | Promise<HostParams<M>>,
    restore?: (current: () => boolean) => Promise<void>,
  ): Promise<HostResult<M>> {
    const remote = this.attachments.remote === true
    // Desktop queue tokens and subscription epochs change on retry. Attachment IDs are
    // allocated at upload, so identify the original selection and keep its staged refs.
    const begin = this.native.beginSend({
      remote,
      method,
      row: message.id,
      hasRestore: Boolean(restore),
      ...(remote
        ? {
            scope,
            messageFp: fingerprint([
              message.text,
              message.attachments,
              message.pluginMentions,
              message.terminalRefs,
            ]),
            optionsFp: fingerprint([method, options]),
            candidateRequestId: randomUUID(),
          }
        : {}),
    })
    if (begin.status === 'busy' || begin.sendId === null) {
      throw new PreviewError('session_busy')
    }
    const sendId = begin.sendId
    const release = () => {
      this.native.finishSend(sendId)
    }
    const canRestore = () => this.native.canRestore(sendId, current())

    let restoredParams: HostParams<M> | undefined
    const request = async (params: HostParams<M>, first: boolean): Promise<HostResult<M>> => {
      const hasUnarchive = 'unarchive' in params && params.unarchive === true
      const plan = this.native.planRequest(sendId, first, hasUnarchive, current())
      if (plan === 'session_closed') throw new PreviewError('session_closed')
      if (plan === 'send_plain') {
        if (!restoredParams) {
          const plain = { ...params } as HostParams<M> & { unarchive?: boolean }
          delete plain.unarchive
          restoredParams = plain
        }
        return this.port.request(method, restoredParams)
      }
      try {
        return await this.port.request(method, params)
      } catch (error) {
        const { code, message: errorMessage } = errorInfo(error)
        const action = this.native.onRequestError(sendId, code, errorMessage, current())
        if (action !== 'restore_and_retry' || !restore) throw error
      }
      try {
        await restore(canRestore)
      } catch (error) {
        // The restore RPC may have timed out, but the send was definitively rejected.
        throw error instanceof PreviewError ? error : new PreviewError('request_failed')
      }
      if (this.native.onRestoreComplete(sendId, current()) === 'session_closed') {
        throw new PreviewError('session_closed')
      }
      const plain = { ...params } as HostParams<M> & { unarchive?: boolean }
      delete plain.unarchive
      restoredParams = plain
      return this.port.request(method, plain)
    }

    if (begin.status === 'local') {
      return sendLiveMessage(
        this.port,
        message,
        project,
        async (content) => request(await prepare(content), true),
        this.attachments,
      ).finally(release)
    }

    const reusedContent =
      begin.reusedAttemptId !== null ? this.contentByAttempt.get(begin.reusedAttemptId) : undefined
    type Answer = { value: HostResult<M> } | { unanswered: unknown }
    const submit = async (content: UserContent[]): Promise<Answer> => {
      const params = await prepare(content)
      const dispatch = this.native.onDispatchReady(sendId, current())
      this.applyCleanup(dispatch.abortAttemptIds, dispatch.dropContentAttemptIds)
      if (dispatch.status === 'session_closed') throw new PreviewError('session_closed')
      if (dispatch.status === 'already_confirmed') {
        return { value: undefined as HostResult<M> }
      }
      const requestId = dispatch.requestId ?? begin.requestId
      if (!requestId) throw new PreviewError('request_failed')
      const issue = (first = false) => request({ ...params, requestId }, first)
      try {
        return { value: await issue(dispatch.first) }
      } catch (error) {
        const { code, message: errorMessage } = errorInfo(error)
        const outcome = this.native.onRemoteFailure(
          sendId,
          code,
          errorMessage,
          error instanceof PreviewError,
          current(),
        )
        if (outcome.action === 'throw') {
          this.applyCleanup(outcome.abortAttemptIds, outcome.dropContentAttemptIds)
          if (outcome.reinsertedAttemptId !== null) {
            this.contentByAttempt.set(outcome.reinsertedAttemptId, content)
          }
          throw error
        }
        // An unanswered send may already own the staged attachments. Returning an envelope
        // keeps sendLiveMessage's definite-failure cleanup from deleting them under a turn.
        if (
          outcome.action !== 'watch' ||
          outcome.attemptId === null ||
          outcome.firstWaitMs === null ||
          outcome.graceMs === null
        ) {
          this.applyCleanup(outcome.abortAttemptIds, outcome.dropContentAttemptIds)
          return { unanswered: error }
        }
        const attemptId = outcome.attemptId
        const watchRequestId = outcome.requestId ?? requestId
        this.applyCleanup(outcome.abortAttemptIds, outcome.dropContentAttemptIds)
        const controller = new AbortController()
        this.controllers.set(attemptId, controller)
        this.contentByAttempt.set(attemptId, content)
        const { signal } = controller
        const graceController = new AbortController()
        const abortGrace = () => graceController.abort()
        signal.addEventListener('abort', abortGrace, { once: true })

        let waiting = true
        let confirmEnded = false
        const confirmed = (async () => {
          try {
            let waitMs: number | null = outcome.firstWaitMs
            while (waitMs !== null) {
              if (waitMs > 0) {
                try {
                  await delay(waitMs, undefined, { signal, ref: false })
                } catch {
                  return 'stop' as const
                }
              }
              if (signal.aborted || !this.native.canCheckConfirm(attemptId, current())) {
                return 'stop' as const
              }
              let sent = false
              let checkErrorCode: string | null = null
              try {
                const checked = await this.port.request('sessions.checkSend', {
                  scope,
                  requestId: watchRequestId,
                })
                sent = Boolean(checked?.sent)
              } catch (checkError) {
                checkErrorCode = portErrorCode(checkError)
              }
              const step = this.native.onConfirmCheck(
                attemptId,
                sent,
                checkErrorCode,
                !signal.aborted && current(),
              )
              if (step.action === 'wait' && step.waitMs !== null) {
                waitMs = step.waitMs
                continue
              }
              return step.action
            }
            return 'stop' as const
          } catch {
            return 'stop' as const
          } finally {
            confirmEnded = true
            if (!waiting && this.controllers.get(attemptId) === controller) {
              this.controllers.delete(attemptId)
            }
          }
        })()

        const recover = confirmed.then(async (action): Promise<Answer> => {
          if (!waiting) return { unanswered: error }
          // checkSend confirms delivery, but a create/queue also needs the original session
          // or item ID. The host returns its saved answer for the same requestId.
          if (action === 'recover_prompt') return { value: undefined as HostResult<M> }
          if (action !== 'recover_replay') return { unanswered: error }
          try {
            return { value: await issue() }
          } catch {
            return { unanswered: error }
          }
        })

        const grace = delay(outcome.graceMs, { unanswered: error } as Answer, {
          signal: graceController.signal,
          ref: false,
        }).catch((): Answer => ({ unanswered: error }))

        let answer: Answer
        try {
          answer = await Promise.race([recover, grace])
        } finally {
          waiting = false
          signal.removeEventListener('abort', abortGrace)
          graceController.abort()
        }

        if ('value' in answer) {
          const recovered = this.native.onRecovered(attemptId, !signal.aborted && current())
          this.applyCleanup(recovered.abortAttemptIds, recovered.dropContentAttemptIds)
          if (recovered.accepted) return answer
        }
        this.native.onGraceExpired(attemptId)
        if (confirmEnded && this.controllers.get(attemptId) === controller) {
          this.controllers.delete(attemptId)
        }
        return { unanswered: error }
      }
    }

    const answer = await (
      reusedContent !== undefined
        ? submit(reusedContent)
        : sendLiveMessage(this.port, message, project, submit, this.attachments)
    ).finally(release)
    if ('unanswered' in answer) throw answer.unanswered
    return answer.value
  }
}
