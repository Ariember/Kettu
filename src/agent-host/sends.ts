// The messages clients sent with a `requestId`, so one whose answer was lost runs once however
// often it is sent again: over a dropped connection, and after this host restarts.

import path from 'node:path'
import { hostKernel } from './native-kernel'
import type { NativeSendLedgerHandle } from './native-send-ledger'
import { JsonFile, type LogFn } from './storage'

/** A draft waits in its composer for days before it is sent again. */
export const SENDS_KEPT_MS = 7 * 24 * 60 * 60_000
export const SENDS_KEPT_MAX = 2_000

const SENDS_VERSION = 1
const ID_CHARS = 512

/** What a send answered that its repeat answers too: an id, or null for a send that has none. */
export type SendAnswer = string | null

interface SentRecord {
  /** What the send was to: a session, a Bot or a task. */
  scope: string
  id: string
  answer: SendAnswer
  at: number
}

export interface SendsFile {
  version: 1
  sends: SentRecord[]
}

const LEDGER_SNAPSHOT: SendsFile = { version: 1, sends: [] }

function isSentRecord(value: unknown): value is SentRecord {
  if (typeof value !== 'object' || value === null) return false
  const { scope, id, answer, at } = value as Record<string, unknown>
  return (
    typeof scope === 'string' &&
    typeof id === 'string' &&
    scope.length <= ID_CHARS &&
    id.length <= ID_CHARS &&
    (answer === null || typeof answer === 'string') &&
    typeof at === 'number' &&
    Number.isFinite(at)
  )
}

export function parseSendsFile(data: Record<string, unknown>): SendsFile | string {
  if (!Array.isArray(data.sends)) return 'sends is not a list'
  return { version: 1, sends: data.sends.filter(isSentRecord) }
}

export function sendsFile(userDataPath: string, log: LogFn): JsonFile<SendsFile> {
  return new JsonFile<SendsFile>({
    file: path.join(userDataPath, 'state', 'sends.json'),
    version: SENDS_VERSION,
    migrations: {},
    parse: parseSendsFile,
    empty: () => ({ version: 1, sends: [] }),
    log,
    // After the 2 s the sessions wait for: a crash between must not leave a message known as sent
    // whose queue entry was lost.
    debounceMs: 3_000,
    compact: true,
  })
}

export class Sends {
  private readonly ledger: NativeSendLedgerHandle
  private readonly flights = new Map<number, Promise<SendAnswer>>()
  private readonly useRawSerializer: boolean

  constructor(
    private readonly file: JsonFile<SendsFile> | null,
    private readonly now: () => number = Date.now,
  ) {
    const { NativeSendLedger } = hostKernel()
    this.ledger = new NativeSendLedger(SENDS_KEPT_MS, SENDS_KEPT_MAX)
    if (file && typeof file.setSerializeRaw === 'function') {
      this.useRawSerializer = true
      file.setSerializeRaw((data) =>
        data === LEDGER_SNAPSHOT ? this.ledger.exportJson() : JSON.stringify(data),
      )
    } else {
      this.useRawSerializer = false
    }
  }

  async load(): Promise<void> {
    if (!this.file) return
    const loaded = await this.file.load()
    this.ledger.restore(loaded.sends, this.now())
  }

  async flush(): Promise<void> {
    await this.file?.flush()
  }

  /**
   * Runs `send` unless one with its id ran or runs, whose answer it then gets. A send that failed
   * is not kept: the next with its id runs.
   */
  async once(
    scope: string,
    id: string | undefined,
    send: () => Promise<SendAnswer>,
  ): Promise<SendAnswer> {
    if (id === undefined) return send()
    const claim = this.ledger.claim(scope, id, this.now())
    if (claim.kind === 'completed') return claim.answer ?? null
    if (claim.kind === 'in_flight') {
      const running = claim.flightId !== undefined ? this.flights.get(claim.flightId) : undefined
      if (!running) throw new Error('Send ledger in-flight handle is missing')
      return running
    }
    const flightId = claim.flightId
    if (flightId === undefined) throw new Error('Send ledger claim did not return a flight id')

    let resolveRun!: (answer: SendAnswer) => void
    let rejectRun!: (error: unknown) => void
    const run = new Promise<SendAnswer>((resolve, reject) => {
      resolveRun = resolve
      rejectRun = reject
    })
    // Register the in-flight promise before invoking `send()` so synchronous re-entry
    // observes the active handle instead of missing it.
    this.flights.set(flightId, run)

    let pending: Promise<SendAnswer>
    try {
      pending = Promise.resolve(send())
    } catch (error) {
      this.flights.delete(flightId)
      this.ledger.fail(flightId)
      rejectRun(error)
      return await run
    }

    pending.then(
      (answer) => {
        let completed = false
        try {
          const changed = this.ledger.complete(flightId, answer, this.now())
          completed = true
          this.flights.delete(flightId)
          if (changed) this.save()
          resolveRun(answer)
        } catch (error) {
          this.flights.delete(flightId)
          if (!completed) this.ledger.fail(flightId)
          rejectRun(error)
        }
      },
      (error: unknown) => {
        this.flights.delete(flightId)
        this.ledger.fail(flightId)
        rejectRun(error)
      },
    )

    return await run
  }

  /**
   * `once` for a send that answers more than an id: a repeat's answer is made anew by `again`.
   * Where `kept` says that what the send made is gone, the repeat runs.
   */
  async onceFor<T>(
    scope: string,
    id: string | undefined,
    send: () => Promise<T>,
    again: (answer: SendAnswer) => T | Promise<T>,
    answerOf: (result: T) => SendAnswer = () => null,
    kept?: (answer: SendAnswer) => boolean,
  ): Promise<T> {
    if (id !== undefined && kept !== undefined) {
      const before = this.ledger.getCompleted(scope, id, this.now())
      if (before.found && !kept(before.answer ?? null)) {
        this.ledger.deleteCompleted(scope, id)
      }
    }
    let made: { result: T } | undefined
    const answer = await this.once(scope, id, async () => {
      made = { result: await send() }
      return answerOf(made.result)
    })
    return made ? made.result : again(answer)
  }

  /** `once` for a send whose answer, a small plain value, its repeat gets as it was. */
  onceSame<T>(scope: string, id: string | undefined, send: () => Promise<T>): Promise<T> {
    const again = (answer: SendAnswer): T => JSON.parse(answer!) as T
    return this.onceFor(scope, id, send, again, (result) => JSON.stringify(result))
  }

  /** `once` for a send that answers nothing. */
  async onceVoid(
    scope: string,
    id: string | undefined,
    send: () => Promise<unknown>,
  ): Promise<void> {
    await this.once(scope, id, async () => {
      await send()
      return null
    })
  }

  /** Whether the send ran, once one that runs now is through. */
  async ran(scope: string, id: string): Promise<boolean> {
    const status = this.ledger.status(scope, id, this.now())
    if (status.kind === 'completed') return true
    if (status.kind !== 'in_flight' || status.flightId === undefined) return false
    const running = this.flights.get(status.flightId)
    return running
      ? running.then(
          () => true,
          () => false,
        )
      : false
  }

  /**
   * Bounded status check for `sessions.checkSend`: settles quickly with `{ sent: false, pending: true }`
   * when an in-flight send stays wedged past `waitMs` instead of hanging until the RPC timeout.
   */
  async check(
    scope: string,
    id: string,
    waitMs = 2_000,
  ): Promise<{ sent: boolean; pending?: true }> {
    const status = this.ledger.status(scope, id, this.now())
    if (status.kind === 'completed') return { sent: true }
    if (status.kind !== 'in_flight' || status.flightId === undefined) return { sent: false }
    const running = this.flights.get(status.flightId)
    if (!running) return { sent: false }
    let timer: ReturnType<typeof setTimeout> | undefined
    try {
      return await Promise.race([
        running.then(
          () => ({ sent: true }),
          () => ({ sent: false }),
        ),
        new Promise<{ sent: false; pending: true }>((resolve) => {
          timer = setTimeout(() => resolve({ sent: false, pending: true }), waitMs)
          timer.unref?.()
        }),
      ])
    } finally {
      if (timer !== undefined) clearTimeout(timer)
    }
  }

  /** What the sends were to is gone. */
  forget(scope: string): void {
    if (this.ledger.forgetScope(scope)) this.save()
  }

  private save(): void {
    if (!this.file) return
    if (this.useRawSerializer) {
      this.file.save(LEDGER_SNAPSHOT)
      return
    }
    this.file.save(JSON.parse(this.ledger.exportJson()) as SendsFile)
  }
}
