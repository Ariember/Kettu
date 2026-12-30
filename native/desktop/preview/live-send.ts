import { randomUUID } from 'node:crypto'
import { setTimeout as delay } from 'node:timers/promises'
import type { HostParams, HostResult } from '@shared/agent-host'
import {
  confirmSend,
  fingerprint,
  mayHaveArrived,
  nextSend,
  type PendingSend,
} from '@shared/pending-send'
import { isPortError } from '@shared/port-rpc'
import type { UserContent } from '@shared/thread'
import { sendLiveMessage, type LiveMessage, type SendLiveMessageOptions } from './live-attachments'
import { PreviewError } from './protocol'
import type { HostRequester } from './replica'

type Method = 'sessions.create' | 'sessions.prompt' | 'sessions.queue'
type Attempt = {
  row: number
  pending: PendingSend
  content: UserContent[]
  controller: AbortController
  confirmed: boolean
}

// Keep at most the same number of unanswered messages as the desktop renderer.
const MAX_KEPT = 200
// A quick status response can recover a lost acknowledgement in the same submit. Longer
// confirmation runs separately so Stop, detach and subsequent submissions can proceed.
const ACK_GRACE_MS = 500

// A restriction, a timeout or a validation error about another field cannot prove the
// host rejected this send before dispatch. Only a named, unsupported field can do that.
export function rejectsUnarchive(error: unknown): boolean {
  if (!isPortError(error) || error.code !== 'invalid_params') return false
  return (
    /\b(?:unknown|unexpected|unrecognised|unrecognized|unsupported)\s+(?:(?:key|field|param(?:eter)?|option|property|argument)(?:\(s\))?(?: in object)?\s*[:=]?\s*)?["'\x60]?unarchive\b/i.test(
      error.message,
    ) ||
    /\bunarchive\b["'\x60]?\s+(?:is\s+)?(?:not (?:supported|recognised|recognized)|unknown|unsupported)\b/i.test(
      error.message,
    ) ||
    /(?:未知|不支持|无法识别)(?:的)?(?:字段|参数|选项)\s*[:：]?\s*["'“]?unarchive\b/i.test(
      error.message,
    )
  )
}

export class LiveSends {
  private readonly unanswered = new Map<string, Attempt>()
  private readonly restoreSends = new Map<number, symbol>()

  constructor(
    private readonly port: HostRequester,
    private readonly attachments: SendLiveMessageOptions,
  ) {}

  stopWatching(row: number): void {
    this.restoreSends.delete(row)
    for (const attempt of this.unanswered.values()) {
      if (attempt.row === row) attempt.controller.abort()
    }
  }

  canSleep(): boolean {
    return !this.unanswered.size && !this.restoreSends.size
  }

  close(): void {
    this.restoreSends.clear()
    for (const attempt of this.unanswered.values()) attempt.controller.abort()
    this.unanswered.clear()
  }

  private forget(key: string): void {
    this.unanswered.get(key)?.controller.abort()
    this.unanswered.delete(key)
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
    // Detach can arrive while files are still uploading, before the first RPC.
    const token = restore ? Symbol() : undefined
    if (token) {
      if (this.restoreSends.has(message.id)) throw new PreviewError('session_busy')
      this.restoreSends.set(message.id, token)
    }
    const release = () => {
      if (token && this.restoreSends.get(message.id) === token) this.restoreSends.delete(message.id)
    }
    const canRestore = () => current() && this.restoreSends.get(message.id) === token
    let restoredParams: HostParams<M> | undefined
    const request = async (params: HostParams<M>, first: boolean): Promise<HostResult<M>> => {
      if (token && !canRestore()) throw new PreviewError('session_closed')
      if (restoredParams) return this.port.request(method, restoredParams)
      if (
        !first ||
        !restore ||
        method === 'sessions.create' ||
        !('unarchive' in params) ||
        params.unarchive !== true
      ) {
        return this.port.request(method, params)
      }
      try {
        return await this.port.request(method, params)
      } catch (error) {
        if (!rejectsUnarchive(error) || !canRestore()) throw error
      }
      try {
        await restore(canRestore)
      } catch (error) {
        // The restore RPC may have timed out, but the send was definitively rejected.
        throw error instanceof PreviewError ? error : new PreviewError('request_failed')
      }
      if (!canRestore()) throw new PreviewError('session_closed')
      const plain = { ...params } as HostParams<M> & { unarchive?: boolean }
      delete plain.unarchive
      restoredParams = plain
      return this.port.request(method, plain)
    }
    if (!this.attachments.remote) {
      return sendLiveMessage(
        this.port,
        message,
        project,
        async (content) => request(await prepare(content), true),
        this.attachments,
      ).finally(release)
    }

    // Desktop queue tokens and subscription epochs change on retry. Attachment IDs are
    // allocated at upload, so identify the original selection and keep its staged refs.
    const { id: row, text, attachments, pluginMentions, terminalRefs } = message
    const sent = {
      scope,
      message: fingerprint([text, attachments, pluginMentions, terminalRefs]),
      options: fingerprint([method, options]),
    }
    const key = JSON.stringify([row, scope, sent.message, sent.options])
    const before = this.unanswered.get(key)
    const pending = nextSend(before?.pending, sent, randomUUID)
    type Answer = { value: HostResult<M> } | { unanswered: unknown }
    const submit = async (content: UserContent[]): Promise<Answer> => {
      const params = await prepare(content)
      if (!current()) throw new PreviewError('session_closed')
      const issue = (first = false) => request({ ...params, requestId: pending.requestId }, first)
      this.forget(key)
      if (before?.confirmed && method === 'sessions.prompt') {
        return { value: undefined as HostResult<M> }
      }
      try {
        return { value: await issue(!before) }
      } catch (error) {
        if (!mayHaveArrived(error)) {
          // A retry rejected before dispatch says nothing about the original send.
          if (
            before &&
            current() &&
            ((error instanceof PreviewError && error.code === 'agent_unavailable') ||
              rejectsUnarchive(error))
          ) {
            this.unanswered.set(key, before)
          }
          throw error
        }
        // An unanswered send may already own the staged attachments. Returning an envelope
        // keeps sendLiveMessage's definite-failure cleanup from deleting them under a turn.
        if (!current()) return { unanswered: error }
        const attempt: Attempt = {
          row,
          pending,
          content,
          controller: new AbortController(),
          confirmed: before?.confirmed ?? false,
        }
        this.unanswered.set(key, attempt)
        if (this.unanswered.size > MAX_KEPT) this.forget(this.unanswered.keys().next().value!)
        const { signal } = attempt.controller
        const active = () => !signal.aborted && this.unanswered.get(key) === attempt && current()
        const confirmed = confirmSend({
          ask: () =>
            this.port.request('sessions.checkSend', { scope, requestId: pending.requestId }),
          current: active,
          wait: (ms) => delay(ms, undefined, { signal, ref: false }),
        })
          .then((arrived) => {
            if (arrived && active()) attempt.confirmed = true
            return arrived
          })
          .catch(() => false)
        let waiting = true
        const recover = confirmed.then(async (arrived): Promise<Answer> => {
          if (!arrived || !waiting || !active()) return { unanswered: error }
          // checkSend confirms delivery, but a create/queue also needs the original session
          // or item ID. The host returns its saved answer for the same requestId.
          if (method === 'sessions.prompt') return { value: undefined as HostResult<M> }
          try {
            return { value: await issue() }
          } catch {
            return { unanswered: error }
          }
        })
        const grace = delay(ACK_GRACE_MS, { unanswered: error }, { signal, ref: false }).catch(
          () => ({ unanswered: error }),
        )
        const answer = await Promise.race([recover, grace])
        waiting = false
        if ('value' in answer && active()) {
          this.forget(key)
          return answer
        }
        return { unanswered: error }
      }
    }
    const answer = await (
      before
        ? submit(before.content)
        : sendLiveMessage(this.port, message, project, submit, this.attachments)
    ).finally(release)
    if ('unanswered' in answer) throw answer.unanswered
    return answer.value
  }
}
