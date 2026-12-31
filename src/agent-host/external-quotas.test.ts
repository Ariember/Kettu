import { createServer, type ServerResponse } from 'node:http'
import type { AddressInfo } from 'node:net'
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { providerQuotaSourceKey } from '@shared/external-quotas'
import type { ModelProvider, ProviderQuotaSpec } from '@shared/providers'
import {
  ExternalQuotaRegistry,
  type ExternalQuotaPollTimers,
  type ExternalQuotaRegistryDeps,
} from './external-quotas'

let baseUrl = ''
let server: ReturnType<typeof createServer>
let providerHits = 0
let providerShouldFail = false
const activeRegistries: ExternalQuotaRegistry[] = []

function createRegistry(deps: ExternalQuotaRegistryDeps): ExternalQuotaRegistry {
  const registry = new ExternalQuotaRegistry(deps)
  activeRegistries.push(registry)
  return registry
}

/**
 * Counts the registry's own pending poll timers. `vi.getTimerCount()` counts every timer on the fake
 * clock, so timers that other code leaves there, such as the HTTP client's, would count too.
 */
function trackPollTimers(): { pollTimers: ExternalQuotaPollTimers; pending(): number } {
  const live = new Set<ReturnType<typeof setTimeout>>()
  return {
    pollTimers: {
      set(callback, delayMs) {
        const timer = setTimeout(() => {
          live.delete(timer)
          callback()
        }, delayMs)
        live.add(timer)
        return timer
      },
      clear(timer) {
        live.delete(timer)
        clearTimeout(timer)
      },
    },
    pending: () => live.size,
  }
}

beforeAll(async () => {
  server = createServer((_req, res: ServerResponse) => {
    providerHits += 1
    if (providerShouldFail) {
      res.writeHead(502, { 'content-type': 'text/plain', connection: 'close' })
      res.end('gateway offline')
      return
    }
    res.writeHead(200, { 'content-type': 'application/json', connection: 'close' })
    res.end(
      JSON.stringify({
        version: 1,
        cards: [
          {
            id: 'h1',
            title: 'Gateway HTTP Card',
            brand: 'claude',
            observedAt: 1_770_000_000_000,
            limits: [{ window: 'five_hour', label: '5-hour', usedPercent: 60, resetsAt: null }],
          },
        ],
      }),
    )
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', () => resolve()))
  const addr = server.address() as AddressInfo
  baseUrl = `http://127.0.0.1:${addr.port}`
})

afterEach(() => {
  providerShouldFail = false
  while (activeRegistries.length > 0) {
    activeRegistries.pop()?.dispose()
  }
  vi.useRealTimers()
})

afterAll(async () => {
  await new Promise<void>((resolve) => server.close(() => resolve()))
})

function makeProvider(
  id: string,
  quotaMode: 'auto' | 'off' | ProviderQuotaSpec = 'auto',
  endpointUrl?: string,
): ModelProvider {
  const quotaSpec: ProviderQuotaSpec | null =
    typeof quotaMode === 'string' ? (quotaMode === 'off' ? null : { mode: quotaMode }) : quotaMode
  return {
    id,
    name: 'Local Gateway',
    icon: 'local',
    kind: 'local',
    presetId: null,
    isLocal: true,
    endpoints: { chat: endpointUrl ?? `${baseUrl}/v1` },
    authKind: 'none',
    headers: {},
    key: { set: false, last4: null },
    currency: null,
    balanceSpec: null,
    quotaSpec,
    balance: null,
    followPresetUpdates: false,
    budget: null,
    models: [],
    status: { state: 'connected', checkedAt: 1_770_000_000_000, latencyMs: 5, error: null },
    createdAt: 1_770_000_000_000,
    updatedAt: 1_770_000_000_000,
  }
}

function makeHttpQuotaResponse(
  usedPercent: number,
  nextRefreshSeconds?: number,
  options?: { observedAt?: number; resetsAt?: number | null },
): Response {
  return new Response(
    JSON.stringify({
      version: 1,
      ...(nextRefreshSeconds !== undefined ? { nextRefreshSeconds } : {}),
      cards: [
        {
          id: 'h1',
          title: 'Gateway HTTP Card',
          brand: 'claude',
          observedAt: options?.observedAt ?? Date.now(),
          limits: [
            {
              window: 'five_hour',
              label: '5-hour',
              usedPercent,
              resetsAt: options?.resetsAt ?? null,
            },
          ],
        },
      ],
    }),
    {
      status: 200,
      headers: { 'content-type': 'application/json' },
    },
  )
}

function deferred<T>(): {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (error: unknown) => void
} {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

describe('ExternalQuotaRegistry', () => {
  it('aggregates provider sources, enforces throttle, preserves last good cards on error, and evicts on removal', async () => {
    providerHits = 0
    let now = 1_770_000_000_000
    let providers: ModelProvider[] = [makeProvider('gw-http')]

    const hKey = providerQuotaSourceKey('gw-http')
    const onChange = vi.fn()

    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => providers,
      providerSecretKey: () => null,
      fetchFn: fetch,
      now: () => now,
      log: () => {},
    })
    registry.onChange(onChange)

    const snap1 = await registry.refresh({ force: true })
    expect(snap1.sources).toHaveLength(1)
    expect(snap1.cards).toHaveLength(1)
    expect(snap1.cards.some((c) => c.sourceKey === hKey)).toBe(true)
    expect(providerHits).toBe(1)

    // Non-forced refresh within minRefreshSeconds is throttled (no upstream call)
    now += 10_000
    await registry.refresh({ force: false })
    expect(providerHits).toBe(1)

    // Failure preserves last-good cards as stale and records error on source
    now += 70_000
    providerShouldFail = true
    const snap2 = await registry.refresh({ sourceKey: hKey, force: true })
    const failedSrc = snap2.sources.find((s) => s.sourceKey === hKey)
    const staleCard = snap2.cards.find((c) => c.sourceKey === hKey)
    expect(failedSrc?.state).toBe('error')
    expect(failedSrc?.error).toBeTruthy()
    expect(staleCard?.state).toBe('error')
    expect(staleCard?.limits[0]?.usedPercent).toBe(60)

    // Disabling provider quotaSpec immediately evicts cached cards and broadcasts
    const changesBefore = onChange.mock.calls.length
    providers = [makeProvider('gw-http', 'off')]
    registry.reconcileSources()
    const snap3 = registry.snapshot()
    expect(snap3.sources).toHaveLength(0)
    expect(snap3.cards).toHaveLength(0)
    expect(onChange.mock.calls.length).toBeGreaterThan(changesBefore)
  })

  it('schedules HTTP Model Provider GET polling honoring max(defaultRefreshSeconds, nextRefreshSeconds)', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(1_770_000_000_000)

    const provider = makeProvider('gw-http', 'auto', 'http://127.0.0.1:8317/v1')
    const hKey = providerQuotaSourceKey('gw-http')

    let call = 0
    const mockFetch = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
      expect(init?.method).toBe('GET')
      call += 1
      if (call === 1) return makeHttpQuotaResponse(25, 20) // clamped up to provider default 60s
      if (call === 2) return makeHttpQuotaResponse(55, 120) // honors 120s > 60s
      return makeHttpQuotaResponse(80)
    })

    const onChange = vi.fn()
    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => [provider],
      providerSecretKey: () => null,
      fetchFn: mockFetch as typeof fetch,
      log: () => {},
    })
    registry.onChange(onChange)

    await registry.refresh({ force: false })
    expect(mockFetch).toHaveBeenCalledTimes(1)
    expect(
      registry.snapshot().cards.find((c) => c.sourceKey === hKey)?.limits[0]?.usedPercent,
    ).toBe(25)

    // Provider default minRefreshSeconds is 60s even when payload asks for 20s.
    await vi.advanceTimersByTimeAsync(59_999)
    expect(mockFetch).toHaveBeenCalledTimes(1)

    const changesBefore = onChange.mock.calls.length
    await vi.advanceTimersByTimeAsync(1)
    expect(mockFetch).toHaveBeenCalledTimes(2)
    expect(onChange.mock.calls.length).toBeGreaterThan(changesBefore)
    expect(
      registry.snapshot().cards.find((c) => c.sourceKey === hKey)?.limits[0]?.usedPercent,
    ).toBe(55)

    // Second payload asked for nextRefreshSeconds=120.
    await vi.advanceTimersByTimeAsync(119_999)
    expect(mockFetch).toHaveBeenCalledTimes(2)

    await vi.advanceTimersByTimeAsync(1)
    expect(mockFetch).toHaveBeenCalledTimes(3)
    expect(
      registry.snapshot().cards.find((c) => c.sourceKey === hKey)?.limits[0]?.usedPercent,
    ).toBe(80)
  })

  it('applies exponential failure backoff and resets on manual or scheduled recovery', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(1_770_000_000_000)
    const timers = trackPollTimers()

    const hKey = providerQuotaSourceKey('gw-http')
    const providers = [makeProvider('gw-http', 'auto', 'http://127.0.0.1:8317/v1')]

    let httpAttempt = 0
    const mockFetch = vi.fn(async () => {
      httpAttempt += 1
      if (httpAttempt <= 2) {
        return new Response('unavailable', { status: 503 })
      }
      return makeHttpQuotaResponse(65)
    })

    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => providers,
      providerSecretKey: () => null,
      fetchFn: mockFetch as typeof fetch,
      pollTimers: timers.pollTimers,
      log: () => {},
    })

    // Verify HTTP provider failure backoff (60s default -> 120s on 1st failure) and manual recovery reset.
    await registry.refresh({ sourceKey: hKey, force: false })
    expect(mockFetch).toHaveBeenCalledTimes(1)
    expect(registry.snapshot().sources.find((s) => s.sourceKey === hKey)?.state).toBe('error')

    // During 120s backoff, non-forced open refresh stays throttled.
    await vi.advanceTimersByTimeAsync(119_999)
    await registry.refresh({ sourceKey: hKey, force: false })
    expect(mockFetch).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(1)
    expect(mockFetch).toHaveBeenCalledTimes(2)

    // Manual forced refresh bypasses 240s backoff, succeeds, and resets poll cadence to 60s.
    await registry.refresh({ sourceKey: hKey, force: true })
    expect(mockFetch).toHaveBeenCalledTimes(3)
    expect(registry.snapshot().sources.find((s) => s.sourceKey === hKey)?.state).toBe('ready')

    await vi.advanceTimersByTimeAsync(60_000)
    expect(mockFetch).toHaveBeenCalledTimes(4)
  })

  it('coalesces concurrent open/manual refreshes with in-flight polls and resets timers cleanly', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(1_770_000_000_000)

    const provider = makeProvider('gw-http', 'auto', 'http://127.0.0.1:8317/v1')
    let pendingGate: ReturnType<typeof deferred<Response>> | null = null
    let callCount = 0

    const mockFetch = vi.fn(async (): Promise<Response> => {
      callCount += 1
      if (pendingGate) {
        const gate = pendingGate
        pendingGate = null
        return await gate.promise
      }
      return makeHttpQuotaResponse(callCount * 10)
    })

    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => [provider],
      providerSecretKey: () => null,
      fetchFn: mockFetch as typeof fetch,
      log: () => {},
    })

    // Initial open refresh at t=0 -> schedules poll for t=60s.
    await registry.refresh({ force: false })
    expect(callCount).toBe(1)

    // Trigger scheduled poll at t=60s and keep it in-flight.
    const pollGate = deferred<Response>()
    pendingGate = pollGate
    await vi.advanceTimersByTimeAsync(60_000)
    expect(callCount).toBe(2)
    expect(registry.snapshot().sources[0]?.state).toBe('reading')

    // While poll is in-flight, open and manual coalesce without overlapping reads.
    const openPromise = registry.refresh({ force: false })
    const manualPromise = registry.refresh({ force: true })
    expect(callCount).toBe(2)

    // Resolve the in-flight poll 5s later (t=65s) -> next poll schedules for t=125s.
    await vi.advanceTimersByTimeAsync(5_000)
    pollGate.resolve(makeHttpQuotaResponse(99))
    const [openSnap, manualSnap] = await Promise.all([openPromise, manualPromise])
    expect(openSnap.cards[0]?.limits[0]?.usedPercent).toBe(99)
    expect(manualSnap.cards[0]?.limits[0]?.usedPercent).toBe(99)
    expect(callCount).toBe(2)

    // At t=115s (10s before scheduled t=125s poll), start a 2s manual refresh -> cancels old timer.
    await vi.advanceTimersByTimeAsync(50_000)
    const manualGate = deferred<Response>()
    pendingGate = manualGate
    const manualRun = registry.refresh({ force: true })
    expect(callCount).toBe(3)

    await vi.advanceTimersByTimeAsync(2_000)
    manualGate.resolve(makeHttpQuotaResponse(55))
    await manualRun // finishes at t=117s -> next poll must be at t=177s, NOT old t=125s.

    await vi.advanceTimersByTimeAsync(59_999)
    expect(callCount).toBe(3)

    await vi.advanceTimersByTimeAsync(1) // t=177s
    expect(callCount).toBe(4)
  })

  it('cancels and cleans up timers on start, reconfiguration, disable, disappearance, and dispose', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(1_770_000_000_000)
    const timers = trackPollTimers()

    let providers: ModelProvider[] = [
      makeProvider('gw-http', { mode: 'kettu-v1', url: 'http://127.0.0.1:8317/old-quotas' }),
    ]

    const requestedUrls: string[] = []
    let holdOldUrlFetch: ReturnType<typeof deferred<Response>> | null = null
    const mockFetch = vi.fn(async (url: string | URL | Request) => {
      const textUrl = String(url)
      requestedUrls.push(textUrl)
      if (textUrl.endsWith('/old-quotas') && holdOldUrlFetch) {
        const gate = holdOldUrlFetch
        holdOldUrlFetch = null
        return await gate.promise
      }
      return makeHttpQuotaResponse(textUrl.endsWith('/new-quotas') ? 88 : 11)
    })

    const onChange = vi.fn()
    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => providers,
      providerSecretKey: () => null,
      fetchFn: mockFetch as typeof fetch,
      pollTimers: timers.pollTimers,
      log: () => {},
    })
    registry.onChange(onChange)

    // start() schedules initial poll for runnable sources without immediate calls.
    registry.start()
    expect(mockFetch).toHaveBeenCalledTimes(0)
    expect(timers.pending()).toBe(1)

    // At 60s: provider fires against /old-quotas; hold it in-flight and reconfigure to /new-quotas.
    const oldUrlGate = deferred<Response>()
    holdOldUrlFetch = oldUrlGate
    await vi.advanceTimersByTimeAsync(60_000)
    expect(requestedUrls).toEqual(['http://127.0.0.1:8317/old-quotas'])

    providers = [
      makeProvider('gw-http', { mode: 'kettu-v1', url: 'http://127.0.0.1:8317/new-quotas' }),
    ]
    registry.reconcileSources()

    // Old in-flight response resolves later -> must be ignored and must not populate stale cards.
    oldUrlGate.resolve(makeHttpQuotaResponse(11))
    await Promise.resolve()
    await Promise.resolve()
    expect(
      registry.snapshot().cards.filter((c) => c.sourceKey === providerQuotaSourceKey('gw-http')),
    ).toHaveLength(0)

    // Advance 60s (total 120s): reconfigured provider polls /new-quotas.
    await vi.advanceTimersByTimeAsync(60_000)
    expect(requestedUrls).toEqual([
      'http://127.0.0.1:8317/old-quotas',
      'http://127.0.0.1:8317/new-quotas',
    ])
    expect(
      registry.snapshot().cards.find((c) => c.sourceKey === providerQuotaSourceKey('gw-http'))
        ?.limits[0]?.usedPercent,
    ).toBe(88)

    // Turning provider quotaSpec off cancels every timer immediately.
    providers = [makeProvider('gw-http', 'off')]
    registry.reconcileSources()
    expect(timers.pending()).toBe(0)

    await vi.advanceTimersByTimeAsync(600_000)
    expect(requestedUrls).toHaveLength(2)

    // Re-enabling provider resumes scheduled polling because registry is started.
    providers = [
      makeProvider('gw-http', { mode: 'kettu-v1', url: 'http://127.0.0.1:8317/new-quotas' }),
    ]
    registry.reconcileSources()
    expect(timers.pending()).toBe(1)

    // If a source disappears mid-flight without reconcileSources(), settling broadcasts eviction and leaves 0 timers.
    const disappearGate = deferred<Response>()
    mockFetch.mockImplementationOnce(() => disappearGate.promise)
    const disappearingRefresh = registry.refresh({ force: true })
    expect(registry.snapshot().sources[0]?.state).toBe('reading')

    const changesBeforeDisappear = onChange.mock.calls.length
    providers = []
    disappearGate.resolve(makeHttpQuotaResponse(77))
    const disappearedSnap = await disappearingRefresh
    expect(disappearedSnap.sources).toHaveLength(0)
    expect(disappearedSnap.cards).toHaveLength(0)
    expect(onChange.mock.calls.length).toBeGreaterThan(changesBeforeDisappear)
    expect(timers.pending()).toBe(0)

    // Re-add provider, start an in-flight read, and dispose() before it settles: zero timers, zero post-dispose broadcasts.
    providers = [
      makeProvider('gw-http', { mode: 'kettu-v1', url: 'http://127.0.0.1:8317/new-quotas' }),
    ]
    registry.reconcileSources()
    expect(timers.pending()).toBe(1)

    const inflightGate = deferred<Response>()
    mockFetch.mockImplementationOnce(() => inflightGate.promise)
    const pendingRefresh = registry.refresh({ force: true })
    const callsBeforeDispose = mockFetch.mock.calls.length

    const changesAtDispose = onChange.mock.calls.length
    registry.dispose()
    expect(timers.pending()).toBe(0)

    inflightGate.resolve(makeHttpQuotaResponse(95))
    await pendingRefresh
    expect(timers.pending()).toBe(0)
    expect(onChange.mock.calls.length).toBe(changesAtDispose)

    // Post-dispose operations are no-ops and never leak timers.
    registry.start()
    registry.reconcileSources()
    await registry.refresh({ force: true })
    expect(mockFetch).toHaveBeenCalledTimes(callsBeforeDispose)
    expect(timers.pending()).toBe(0)
  })

  it('does not broadcast onChange when a background poll only updates check timestamps while snapshot exposes latest readAt', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(1_770_000_000_000)

    const fixedResetAt = 1_770_003_600_000
    const provider = makeProvider('gw-http', 'auto', 'http://127.0.0.1:8317/v1')
    const mockFetch = vi.fn(async () =>
      makeHttpQuotaResponse(42, undefined, { observedAt: Date.now(), resetsAt: fixedResetAt }),
    )

    const onChange = vi.fn()
    const registry = createRegistry({
      locale: () => 'en',
      listProviders: () => [provider],
      providerSecretKey: () => null,
      fetchFn: mockFetch as typeof fetch,
      log: () => {},
    })
    registry.onChange(onChange)

    const initial = await registry.refresh({ force: true })
    expect(initial.sources[0]?.readAt).toBe(1_770_000_000_000)
    expect(initial.cards[0]?.observedAt).toBe(1_770_000_000_000)

    const changesAfterInitial = onChange.mock.calls.length

    // Scheduled background poll returns identical quota values with a newer timestamp.
    await vi.advanceTimersByTimeAsync(60_000)
    expect(mockFetch).toHaveBeenCalledTimes(2)
    expect(onChange.mock.calls.length).toBe(changesAfterInitial)

    // Active query via snapshot() still sees the latest readAt and observedAt timestamps.
    const latest = registry.snapshot()
    expect(latest.sources[0]?.readAt).toBe(1_770_000_060_000)
    expect(latest.cards[0]?.observedAt).toBe(1_770_000_060_000)
  })
})
