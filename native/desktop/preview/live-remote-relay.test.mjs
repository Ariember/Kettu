// Standalone verification for `native/desktop/preview/live-remote-relay.ts`.
// Run with `node native/desktop/preview/live-remote-relay.test.mjs`.
// Uses only in-memory mocks and temp directories: never touches real accounts,
// real network sockets, listeners, credentials, or external services.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setTimeout as delay } from 'node:timers/promises'

const RELAY_ID_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaa'
const RELAY_ID_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbb'
const RELAY_ID_C = 'cccccccccccccccccccccccccc'
const RELAY_ID_D = 'dddddddddddddddddddddddddd'

function makeKeyBase64(fill) {
  return Buffer.alloc(32, fill).toString('base64')
}

function makeKeyBase64Url(fill) {
  return Buffer.alloc(32, fill).toString('base64url')
}

function makeKr1Token(payload) {
  const encoded = Buffer.from(JSON.stringify(payload), 'utf8').toString('base64url')
  return `kr1.${encoded}.sig`
}

function makeFakeSocket(url) {
  const closeListeners = []
  let closed = false
  return {
    url,
    get closed() {
      return closed
    },
    addEventListener(event, listener) {
      if (event === 'close') closeListeners.push(listener)
    },
    close(code = 1000) {
      if (closed) return
      closed = true
      for (const listener of closeListeners.splice(0)) {
        listener({ code })
      }
    },
    emitClose(code) {
      closed = true
      for (const listener of closeListeners.splice(0)) {
        listener({ code })
      }
    },
  }
}

function makeMockAccount({ accountId = 'acc-1', grantImpl, initialNullForColdStart = false } = {}) {
  let currentAccountId = initialNullForColdStart ? null : accountId
  const listeners = new Set()
  let grantCalls = 0
  let subscribeCalls = 0
  let unsubscribeCalls = 0

  const emitChange = () => {
    for (const listener of [...listeners]) listener()
  }

  return {
    get grantCalls() {
      return grantCalls
    },
    get subscribeCalls() {
      return subscribeCalls
    },
    get unsubscribeCalls() {
      return unsubscribeCalls
    },
    get listenerCount() {
      return listeners.size
    },
    setAccountId(next, notify = true) {
      currentAccountId = next
      if (notify) emitChange()
    },
    account: {
      relayAccountId() {
        return currentAccountId
      },
      onRelayAccountChange(listener) {
        subscribeCalls++
        listeners.add(listener)
        return () => {
          if (listeners.delete(listener)) unsubscribeCalls++
        }
      },
      async relayGrant() {
        grantCalls++
        if (grantImpl) {
          return grantImpl({
            setAccountId: (next, notify = true) => {
              currentAccountId = next
              if (notify) emitChange()
            },
          })
        }
        if (initialNullForColdStart && currentAccountId === null) {
          currentAccountId = accountId
          emitChange()
        }
        return {
          account: currentAccountId ?? accountId,
          token: makeKr1Token({ a: currentAccountId ?? accountId, f: 'self-family' }),
          expiresAt: Date.now() + 60_000,
        }
      },
    },
  }
}

function makeMockClient({ deviceKey = Buffer.alloc(32, 0x01), hosts = [], discoverImpl } = {}) {
  let pairedHosts = hosts
  const calls = {
    discover: [],
    pairDiscovered: [],
    closePairing: [],
    leaveRelay: 0,
    accountChanged: 0,
  }
  return {
    calls,
    setPairedHosts(next) {
      pairedHosts = next
    },
    client: {
      options: { key: { publicKey: deviceKey } },
      list() {
        return pairedHosts
      },
      async discover(ownKey) {
        calls.discover.push(ownKey)
        if (discoverImpl) return discoverImpl(ownKey)
        return { state: 'ok', hosts: [] }
      },
      pairDiscovered(pairId, relayId, ownKey, model, group) {
        calls.pairDiscovered.push({ pairId, relayId, ownKey, model, group })
      },
      closePairing(pairId) {
        calls.closePairing.push(pairId)
      },
      leaveRelay() {
        calls.leaveRelay++
      },
      accountChanged() {
        calls.accountChanged++
      },
    },
  }
}

function makeResponse(status, body, headers = {}) {
  const lower = Object.fromEntries(
    Object.entries(headers).map(([key, value]) => [key.toLowerCase(), value]),
  )
  return {
    status,
    header: (name) => lower[name.toLowerCase()] ?? null,
    text: typeof body === 'string' ? body : JSON.stringify(body),
  }
}

export async function verifyLiveRemoteRelay(mods) {
  const {
    LiveRemoteRelay,
    NotSignedIn,
    AccountServiceError,
    HostClient,
    HostStore,
    importKeyPair,
  } = mods

  // 1. Lazy bindAccount: zero IO, no account resolution, empty STUN, fixed official RELAY_URL.
  {
    const prevEnv = process.env.KETTU_RELAY_URL
    process.env.KETTU_RELAY_URL = 'https://evil.override.example'
    try {
      let resolveCalls = 0
      let cloudCalls = 0
      let changedCount = 0
      let requestCalls = 0
      const mockClient = makeMockClient()
      const relay = new LiveRemoteRelay(
        () => mockClient.client,
        () => {
          changedCount++
        },
        {
          relayRequest: async () => {
            requestCalls++
            return makeResponse(200, {})
          },
        },
      )

      const unbind = relay.bindAccount(
        () => {
          resolveCalls++
          return makeMockAccount().account
        },
        () => {
          cloudCalls++
          return true
        },
      )

      assert.deepEqual(relay.stunServers(), [])
      assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })
      const opts = relay.clientOptions()
      assert.equal(opts.relay.main, 'https://relay.kettu.sh')
      assert.equal(opts.relay.token(), null)
      assert.equal(opts.account(), null)
      assert.equal(opts.relay.ownRelay, undefined)
      assert.equal(opts.relay.ownRelays, undefined)

      // refresh() while off must remain off with zero IO and zero account resolution.
      await relay.refresh()
      assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })
      assert.equal(resolveCalls, 0)
      assert.equal(cloudCalls, 0)
      assert.equal(requestCalls, 0)
      assert.equal(changedCount, 0)

      // openSocket and fetchJson fail closed while off.
      assert.throws(() =>
        opts.relay.openSocket(`wss://relay.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`),
      )
      await assert.rejects(() => opts.relay.fetchJson('https://relay.kettu.sh/v1'))

      unbind()
      relay.close()
    } finally {
      if (prevEnv === undefined) delete process.env.KETTU_RELAY_URL
      else process.env.KETTU_RELAY_URL = prevEnv
    }
  }

  // 2. Cloud disabled fails closed BEFORE resolving account or requesting a grant.
  {
    let resolveCalls = 0
    const mockClient = makeMockClient()
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
    )
    relay.bindAccount(
      () => {
        resolveCalls++
        return makeMockAccount().account
      },
      () => false,
    )
    await relay.enable()
    assert.deepEqual(relay.snapshot(), {
      state: 'failed',
      enabled: false,
      reason: 'cloud_disabled',
      candidates: [],
    })
    assert.equal(resolveCalls, 0)
    assert.equal(mockClient.calls.discover.length, 0)
    relay.close()
  }

  // 3. Cold-start sign-in, strict filtering (self/paired/ownRelay/sensitive), opaque IDs, and pair().
  {
    let nowMs = 1_000_000
    const ownHostKey = makeKeyBase64(0x22)
    const deviceKey = Buffer.alloc(32, 0x11)
    const pairedKey = makeKeyBase64(0x33)
    const goodKey = makeKeyBase64(0x44)
    const ownClientKey = makeKeyBase64(0x55)
    const ownRelayKey = makeKeyBase64(0x66)
    const sensitiveNameKey = makeKeyBase64(0x77)

    const mockAccount = makeMockAccount({
      accountId: 'acc-cold',
      initialNullForColdStart: true,
      grantImpl: async ({ setAccountId }) => {
        // Simulates AccountService lazily hydrating account.json during relayGrant().
        setAccountId('acc-cold', true)
        return {
          account: 'acc-cold',
          token: makeKr1Token({ a: 'acc-cold', f: 'this-device-family' }),
          expiresAt: nowMs + 60_000,
        }
      },
    })

    const mockClient = makeMockClient({
      deviceKey,
      hosts: [
        {
          id: 'paired-host-1',
          publicKey: pairedKey,
          removed: false,
          relay: { id: RELAY_ID_B, urls: ['https://relay.kettu.sh'] },
        },
      ],
      discoverImpl: async () => ({
        state: 'ok',
        hosts: [
          // Self by ownKey
          { relayId: RELAY_ID_A, publicKey: ownHostKey, name: 'My Own Host', platform: 'win32' },
          // Self by deviceKey
          {
            relayId: RELAY_ID_A,
            publicKey: deviceKey.toString('base64'),
            name: 'My Device',
            platform: 'win32',
          },
          // Self by token family clientId
          {
            relayId: RELAY_ID_C,
            publicKey: ownClientKey,
            name: 'Same Install',
            platform: 'darwin',
            clientId: 'this-device-family',
          },
          // Already paired
          { relayId: RELAY_ID_B, publicKey: pairedKey, name: 'Already Paired', platform: 'linux' },
          // Self-hosted ownRelay candidate must be dropped
          {
            relayId: RELAY_ID_D,
            publicKey: ownRelayKey,
            name: 'Own Relay Box',
            platform: 'linux',
            ownRelay: 'https://own.example.com',
          },
          // Sensitive marker in name must be dropped
          {
            relayId: 'eeeeeeeeeeeeeeeeeeeeeeeeee',
            publicKey: sensitiveNameKey,
            name: 'https://kettu.sh/pair#secret',
            platform: 'linux',
          },
          // Valid candidate
          {
            relayId: RELAY_ID_D,
            publicKey: goodKey,
            name: '  Work\tMacBook  ',
            platform: 'darwin',
            clientId: 'other-family',
          },
        ],
      }),
    })

    let idSeq = 0
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
      {
        now: () => nowMs,
        ownKey: () => ownHostKey,
        randomId: () => `opaque-cand-${++idSeq}`,
      },
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )

    await relay.enable()
    const snap = relay.snapshot()
    assert.equal(snap.state, 'ready')
    assert.equal(snap.enabled, true)
    assert.equal(snap.reason, undefined)
    assert.equal(snap.candidates.length, 1)
    assert.deepEqual(snap.candidates[0], {
      id: 'opaque-cand-1',
      name: 'Work MacBook',
      platform: 'darwin',
    })
    // Wire candidate never exposes relayId, publicKey, clientId, or URL.
    assert.deepEqual(Object.keys(snap.candidates[0]).sort(), ['id', 'name', 'platform'])
    assert.equal(relay.clientOptions().account(), 'acc-cold')
    assert.equal(mockClient.calls.accountChanged, 1)

    // Pair with valid opaque candidate ID uses real relayId, ownKey, and null group.
    relay.pair(7, 'opaque-cand-1', 'Kettu Desktop')
    assert.deepEqual(mockClient.calls.pairDiscovered, [
      {
        pairId: 7,
        relayId: RELAY_ID_D,
        ownKey: ownHostKey,
        model: 'Kettu Desktop',
        group: null,
      },
    ])

    // Guessing raw relayId or unknown candidate ID fails with not_found.
    assert.throws(() => relay.pair(8, RELAY_ID_D, 'Kettu Desktop'), { code: 'not_found' })
    assert.throws(() => relay.pair(9, 'opaque-missing', 'Kettu Desktop'), { code: 'not_found' })

    // Refresh issues fresh opaque IDs; old opaque ID is invalidated and relayGrant is NOT re-called.
    await relay.refresh()
    assert.equal(mockAccount.grantCalls, 1)
    const refreshed = relay.snapshot()
    assert.equal(refreshed.candidates[0].id, 'opaque-cand-2')
    assert.throws(() => relay.pair(10, 'opaque-cand-1', 'Kettu Desktop'), { code: 'not_found' })

    // Once host becomes paired in client.list(), snapshot drops it and pair() rejects with conflict.
    mockClient.setPairedHosts([
      {
        id: 'newly-paired',
        publicKey: goodKey,
        removed: false,
        relay: { id: RELAY_ID_D, urls: [] },
      },
    ])
    assert.throws(() => relay.pair(11, 'opaque-cand-2', 'Kettu Desktop'), { code: 'conflict' })
    assert.deepEqual(relay.snapshot().candidates, [])

    // disable() seals token, closes tracked pairings, leaves relay, and unsubscribes account listener.
    relay.disable()
    assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })
    assert.equal(relay.clientOptions().relay.token(), null)
    assert.equal(relay.clientOptions().account(), null)
    assert.deepEqual(mockClient.calls.closePairing, [7])
    assert.equal(mockClient.calls.leaveRelay, 1)
    assert.equal(mockClient.calls.accountChanged, 2)
    assert.equal(mockAccount.listenerCount, 0)
    relay.close()
  }

  // 4. Real HostClient integration: official origin allowlist, pinned/untrusted/redirect rejection,
  //    token isolation, unauthorized 401/4401 sealing, and blocking background maybeAutoHeal().
  {
    const tempDir = await mkdtemp(path.join(tmpdir(), 'kettu-relay-test-'))
    let hostClient = null
    try {
      let nowMs = 2_000_000
      const relayToken = makeKr1Token({ a: 'acc-real', f: 'client-self' })
      const requests = []
      const openedSockets = []
      let hostsStatus = 200
      let redirectHosts = false
      let includeHostsFeature = true

      const mockAccount = makeMockAccount({
        accountId: 'acc-real',
        grantImpl: async () => ({
          account: 'acc-real',
          token: relayToken,
          expiresAt: nowMs + 60_000,
        }),
      })

      const relay = new LiveRemoteRelay(
        () => hostClient,
        () => {},
        {
          now: () => nowMs,
          relayRequest: async (url, req) => {
            requests.push({ url, headers: { ...(req.headers ?? {}) }, pin: req.pin })
            if (url === 'https://relay.kettu.sh/v1') {
              return makeResponse(200, {
                relay: 'kettu',
                protocol: 1,
                features: includeHostsFeature ? ['hosts', 'relay-tokens'] : ['relay-tokens'],
                regions: [
                  { id: 'us', url: 'https://us.kettu.sh' },
                  { id: 'pinned', url: 'https://1.2.3.4', pin: 'deadbeef' },
                  { id: 'evil', url: 'https://evil.example.com' },
                  { id: 'http', url: 'http://insecure.kettu.sh' },
                ],
              })
            }
            if (redirectHosts) {
              return makeResponse(302, '', { location: 'https://evil.example.com/steal' })
            }
            if (hostsStatus !== 200) {
              return makeResponse(hostsStatus, { error: 'unauthorized' })
            }
            if (url === 'https://us.kettu.sh/v1/hosts') {
              return makeResponse(200, {
                hosts: [
                  {
                    id: RELAY_ID_A,
                    key: makeKeyBase64Url(0x88),
                    name: 'US Studio',
                    platform: 'darwin',
                  },
                ],
              })
            }
            return makeResponse(200, { hosts: [] })
          },
          openSocket: (url, pin) => {
            assert.equal(pin, undefined)
            const sock = makeFakeSocket(url)
            openedSockets.push(sock)
            return sock
          },
        },
      )
      relay.bindAccount(
        () => mockAccount.account,
        () => true,
      )

      const key = await importKeyPair(Buffer.alloc(32, 0x09))
      const hosts = await HostStore.load(tempDir, () => {})
      hostClient = new HostClient({
        key,
        hosts,
        client: { kind: 'desktop', version: '1.0.0', platform: 'win32' },
        browser: false,
        name: () => 'Local Desktop',
        changed: () => {},
        pairing: () => {},
        log: () => {},
        networkCheckMs: null,
        ...relay.clientOptions(),
      })

      await relay.enable()
      assert.equal(relay.snapshot().state, 'ready')
      assert.equal(relay.snapshot().candidates.length, 1)
      assert.equal(relay.snapshot().candidates[0].name, 'US Studio')

      // Only official main + vetted official region were requested; /v1 had no Authorization header.
      assert.deepEqual(
        requests.map((entry) => entry.url),
        [
          'https://relay.kettu.sh/v1',
          'https://relay.kettu.sh/v1/hosts',
          'https://us.kettu.sh/v1/hosts',
        ],
      )
      assert.equal(requests[0].headers.authorization, undefined)
      assert.equal(requests[1].headers.authorization, `Bearer ${relayToken}`)
      assert.equal(requests[2].headers.authorization, `Bearer ${relayToken}`)

      assert.deepEqual(
        hostClient
          .relayNodes()
          .official.map((node) => node.id)
          .sort(),
        ['main', 'us'],
      )
      const previous = requests.length
      await hostClient.measureRelays()
      assert.deepEqual([...new Set(requests.slice(previous).map((item) => item.url))].sort(), [
        'https://relay.kettu.sh/v1/ping',
        'https://us.kettu.sh/v1/ping',
      ])
      assert.ok(
        requests
          .slice(previous)
          .every((entry) => entry.headers.authorization === undefined && entry.pin === undefined),
      )
      assert.ok(hostClient.relayNodes().official.every((node) => node.rtt !== null))
      hostClient.setRelayPreference('official:us')
      assert.equal(hostClient.relayNodes().preference, 'official:us')

      const opts = relay.clientOptions()
      // Background auto-heal / out-of-window fetchJson is strictly blocked.
      const beforeCount = requests.length
      hostClient.maybeAutoHeal({ force: true })
      await delay(20)
      assert.equal(requests.length, beforeCount)
      await assert.rejects(() =>
        opts.relay.fetchJson('https://relay.kettu.sh/v1/hosts', relayToken),
      )

      // Strict WebSocket validation: rejects ws://, evil origin, unapproved *.kettu.sh, custom port,
      // userinfo, pinned IP, and wrong path.
      assert.throws(() =>
        opts.relay.openSocket(`ws://relay.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`),
      )
      assert.throws(() =>
        opts.relay.openSocket(`wss://evil.example.com/v1/hosts/${RELAY_ID_A}/connect`),
      )
      assert.throws(() =>
        opts.relay.openSocket(`wss://www.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`),
      )
      assert.throws(() =>
        opts.relay.openSocket(`wss://relay.kettu.sh:8443/v1/hosts/${RELAY_ID_A}/connect`),
      )
      assert.throws(() =>
        opts.relay.openSocket(`wss://u:p@relay.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`),
      )
      assert.throws(() =>
        opts.relay.openSocket(`wss://us.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`, 'some-pin'),
      )
      assert.throws(() =>
        opts.relay.openSocket('wss://relay.kettu.sh/v1/hosts/not-a-relay-id/connect'),
      )

      // Authorized official region wss socket succeeds and is tracked.
      const ws = opts.relay.openSocket(`wss://us.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`)
      assert.equal(openedSockets.length, 1)
      assert.equal(ws.closed, false)

      // Redirect responses on refresh are blocked (never followed / accepted).
      redirectHosts = true
      await relay.refresh()
      assert.deepEqual(relay.snapshot(), {
        state: 'failed',
        enabled: true,
        reason: 'unavailable',
        candidates: [],
      })
      redirectHosts = false

      // 401 refusal seals token, closes open sockets, and transitions to unauthorized.
      hostsStatus = 401
      await relay.refresh()
      assert.deepEqual(relay.snapshot(), {
        state: 'failed',
        enabled: false,
        reason: 'unauthorized',
        candidates: [],
      })
      assert.equal(opts.relay.token(), null)
      assert.equal(ws.closed, true)
      assert.deepEqual(hostClient.relayNodes().official, [])
      await assert.rejects(() => hostClient.measureRelays(), { code: 'operation_restricted' })

      // Re-enabling when main relay lacks HOSTS_FEATURE fails with unsupported.
      hostsStatus = 200
      includeHostsFeature = false
      await relay.enable()
      assert.deepEqual(relay.snapshot(), {
        state: 'failed',
        enabled: false,
        reason: 'unsupported',
        candidates: [],
      })
      assert.equal(opts.relay.token(), null)

      relay.close()
    } finally {
      await hostClient?.stop()
      await rm(tempDir, { recursive: true, force: true })
    }
  }

  // 5. Expiry, WS 4401 refusal, sign-out, account switch, cloud off, and late-result isolation.
  {
    // 5a. Token expiry seals token and calls leaveRelay() + accountChanged().
    let nowMs = 3_000_000
    const mockClient = makeMockClient({
      discoverImpl: async () => ({
        state: 'ok',
        hosts: [
          { relayId: RELAY_ID_A, publicKey: makeKeyBase64(0x41), name: 'Box A', platform: 'linux' },
        ],
      }),
    })
    const mockAccount = makeMockAccount({
      accountId: 'acc-exp',
      grantImpl: async () => ({
        account: 'acc-exp',
        token: makeKr1Token({ a: 'acc-exp' }),
        expiresAt: nowMs + 40,
      }),
    })
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
      { now: () => nowMs },
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )
    await relay.enable()
    assert.equal(relay.snapshot().state, 'ready')

    nowMs += 50
    await delay(60)
    assert.deepEqual(relay.snapshot(), {
      state: 'failed',
      enabled: false,
      reason: 'expired',
      candidates: [],
    })
    assert.equal(relay.clientOptions().relay.token(), null)
    assert.equal(mockClient.calls.leaveRelay, 1)
    assert.equal(mockClient.calls.accountChanged, 2)
    relay.close()
  }

  {
    // 5b. Account switch revokes old grant and NEVER auto-enables for the new account.
    const mockClient = makeMockClient({
      discoverImpl: async () => ({
        state: 'ok',
        hosts: [
          { relayId: RELAY_ID_A, publicKey: makeKeyBase64(0x42), name: 'Box A', platform: 'linux' },
        ],
      }),
    })
    const mockAccount = makeMockAccount({ accountId: 'acc-one' })
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )
    await relay.enable()
    assert.equal(relay.snapshot().state, 'ready')
    assert.equal(mockAccount.grantCalls, 1)

    mockAccount.setAccountId('acc-two', true)
    assert.deepEqual(relay.snapshot(), {
      state: 'failed',
      enabled: false,
      reason: 'signed_out',
      candidates: [],
    })
    assert.equal(relay.clientOptions().relay.token(), null)
    assert.equal(relay.clientOptions().account(), null)
    assert.equal(mockAccount.grantCalls, 1)
    assert.equal(mockClient.calls.leaveRelay, 1)

    // refresh() must NOT silently re-enable for acc-two.
    await relay.refresh()
    assert.equal(relay.snapshot().enabled, false)
    assert.equal(mockAccount.grantCalls, 1)
    relay.close()
  }

  {
    // 5c. Cloud disabled while active seals token on snapshot()/token()/pair().
    let cloudOn = true
    const mockClient = makeMockClient({
      discoverImpl: async () => ({
        state: 'ok',
        hosts: [
          { relayId: RELAY_ID_A, publicKey: makeKeyBase64(0x43), name: 'Box A', platform: 'linux' },
        ],
      }),
    })
    const mockAccount = makeMockAccount({ accountId: 'acc-cloud' })
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => cloudOn,
    )
    await relay.enable()
    assert.equal(relay.snapshot().state, 'ready')

    cloudOn = false
    assert.deepEqual(relay.snapshot(), {
      state: 'failed',
      enabled: false,
      reason: 'cloud_disabled',
      candidates: [],
    })
    assert.equal(relay.clientOptions().relay.token(), null)
    assert.equal(mockClient.calls.leaveRelay, 1)
    relay.close()
  }

  {
    // 5d. Late grant and late discover results after disable() or close() NEVER re-enable.
    const deferredGrant = Promise.withResolvers()
    const mockAccount = makeMockAccount({
      accountId: 'acc-late',
      grantImpl: () => deferredGrant.promise,
    })
    const mockClient = makeMockClient()
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )

    const enabling = relay.enable()
    assert.equal(relay.snapshot().state, 'loading')
    relay.disable()
    assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })

    deferredGrant.resolve({
      account: 'acc-late',
      token: makeKr1Token({ a: 'acc-late' }),
      expiresAt: Date.now() + 60_000,
    })
    await enabling
    assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })
    assert.equal(relay.clientOptions().relay.token(), null)
    assert.equal(mockClient.calls.discover.length, 0)

    // Late discover result after disable() also cannot overwrite or re-enable.
    const deferredDiscover = Promise.withResolvers()
    const mockClient2 = makeMockClient({ discoverImpl: () => deferredDiscover.promise })
    const mockAccount2 = makeMockAccount({ accountId: 'acc-late-2' })
    const relay2 = new LiveRemoteRelay(
      () => mockClient2.client,
      () => {},
    )
    relay2.bindAccount(
      () => mockAccount2.account,
      () => true,
    )

    const enabling2 = relay2.enable()
    await delay(10)
    relay2.disable()
    deferredDiscover.resolve({
      state: 'ok',
      hosts: [
        {
          relayId: RELAY_ID_A,
          publicKey: makeKeyBase64(0x45),
          name: 'Late Host',
          platform: 'linux',
        },
      ],
    })
    await enabling2
    assert.deepEqual(relay2.snapshot(), { state: 'off', enabled: false, candidates: [] })
    assert.equal(relay2.clientOptions().relay.token(), null)

    relay.close()
    relay2.close()
  }

  {
    // 5e. Grant error classification without leaking raw exception text, plus WS 4401 refusal.
    const mockClient = makeMockClient()
    let mode = 'signed_out'
    const mockAccount = makeMockAccount({
      accountId: 'acc-err',
      grantImpl: async () => {
        if (mode === 'signed_out') throw new NotSignedIn()
        if (mode === 'unauthorized') {
          throw new AccountServiceError('invalid_token', 'SECRET_BEARER_TOKEN_123', 401)
        }
        return {
          account: 'acc-err',
          token: makeKr1Token({ a: 'acc-err' }),
          expiresAt: Date.now() + 60_000,
        }
      },
    })
    const openedSockets = []
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
      {
        openSocket: (url) => {
          const sock = makeFakeSocket(url)
          openedSockets.push(sock)
          return sock
        },
      },
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )

    await relay.enable()
    assert.equal(relay.snapshot().reason, 'signed_out')

    mode = 'unauthorized'
    await relay.enable()
    assert.equal(relay.snapshot().reason, 'unauthorized')
    assert.ok(!JSON.stringify(relay.snapshot()).includes('SECRET_BEARER_TOKEN_123'))

    // WS 4401 closes session and seals token; stale token refusal does not affect newer grant.
    mode = 'ok'
    await relay.enable()
    assert.equal(relay.snapshot().state, 'ready')
    relay.clientOptions().relay.unauthorized('stale-other-token')
    assert.equal(relay.snapshot().state, 'ready')

    const sock = relay
      .clientOptions()
      .relay.openSocket(`wss://relay.kettu.sh/v1/hosts/${RELAY_ID_A}/connect`)
    sock.emitClose(4401)
    assert.deepEqual(relay.snapshot(), {
      state: 'failed',
      enabled: false,
      reason: 'unauthorized',
      candidates: [],
    })
    assert.equal(relay.clientOptions().relay.token(), null)

    // After close(), enable() is a permanent no-op and pair() / pairGroup() reject.
    relay.close()
    await relay.enable()
    assert.deepEqual(relay.snapshot(), { state: 'off', enabled: false, candidates: [] })
    assert.throws(() => relay.pair(1, 'any', 'Kettu Desktop'), { code: 'operation_restricted' })
    assert.throws(
      () =>
        relay.pairGroup(
          [
            { pairId: 1, candidateId: 'a' },
            { pairId: 2, candidateId: 'b' },
          ],
          'Kettu Desktop',
        ),
      { code: 'operation_restricted' },
    )
  }

  {
    // 6. pairGroup passes one shared PairGroup to pairDiscovered, returns pairId -> relayId map,
    // rolls back on partial failure, and cleans up tracked pairIds on disable().
    let failSecondPair = false
    const mockClient = makeMockClient({
      discoverImpl: async () => ({
        state: 'ok',
        hosts: [
          {
            relayId: RELAY_ID_B,
            publicKey: makeKeyBase64(0x52),
            name: 'Beta Linux',
            platform: 'linux',
          },
          {
            relayId: RELAY_ID_A,
            publicKey: makeKeyBase64(0x51),
            name: 'Alpha Mac',
            platform: 'darwin',
          },
        ],
      }),
    })
    const origPairDiscovered = mockClient.client.pairDiscovered
    mockClient.client.pairDiscovered = (pairId, relayId, ownKey, model, group) => {
      if (failSecondPair && mockClient.calls.pairDiscovered.length === 1) {
        throw new Error('simulated second host failure')
      }
      return origPairDiscovered(pairId, relayId, ownKey, model, group)
    }

    const mockAccount = makeMockAccount({ accountId: 'acc-group' })
    const relay = new LiveRemoteRelay(
      () => mockClient.client,
      () => {},
    )
    relay.bindAccount(
      () => mockAccount.account,
      () => true,
    )
    await relay.enable()
    const [candBeta, candAlpha] = relay.snapshot().candidates
    assert.ok(candBeta && candAlpha)

    // Rejects fewer than 2 pairs or duplicate candidate IDs.
    assert.throws(() => relay.pairGroup([{ pairId: 1, candidateId: candBeta.id }], 'Desktop'), {
      code: 'invalid_request',
    })
    assert.throws(
      () =>
        relay.pairGroup(
          [
            { pairId: 1, candidateId: candBeta.id },
            { pairId: 2, candidateId: candBeta.id },
          ],
          'Desktop',
        ),
      { code: 'invalid_request' },
    )

    // Partial failure rolls back already-started pairId via closePairing.
    failSecondPair = true
    assert.throws(
      () =>
        relay.pairGroup(
          [
            { pairId: 10, candidateId: candBeta.id },
            { pairId: 11, candidateId: candAlpha.id },
          ],
          'Kettu Desktop',
        ),
      { code: 'request_failed' },
    )
    assert.deepEqual(mockClient.calls.closePairing, [10])
    failSecondPair = false
    mockClient.calls.pairDiscovered.length = 0
    mockClient.calls.closePairing.length = 0

    // Successful pairGroup shares one sorted PairGroup across both candidates.
    const mapped = relay.pairGroup(
      [
        { pairId: 21, candidateId: candBeta.id },
        { pairId: 22, candidateId: candAlpha.id },
      ],
      'Kettu Desktop',
    )
    assert.equal(mapped.get(21), RELAY_ID_B)
    assert.equal(mapped.get(22), RELAY_ID_A)
    assert.equal(mockClient.calls.pairDiscovered.length, 2)
    const [call1, call2] = mockClient.calls.pairDiscovered
    assert.ok(call1.group && call2.group)
    assert.equal(call1.group.id, call2.group.id)
    assert.deepEqual(call1.group.hosts, [RELAY_ID_A, RELAY_ID_B].sort())
    assert.deepEqual(call2.group.hosts, [RELAY_ID_A, RELAY_ID_B].sort())

    // disable() cancels both tracked group pairIds cleanly.
    relay.disable()
    assert.deepEqual(mockClient.calls.closePairing.sort(), [21, 22])
    relay.close()
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const entryDir = await mkdtemp(path.join(tmpdir(), 'kettu-remote-relay-entry-'))
  try {
    const entry = path.join(entryDir, 'entry.ts')
    await writeFile(
      entry,
      `export { LiveRemoteRelay } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-remote-relay.ts'),
      )}\n` +
        `export { NotSignedIn } from ${JSON.stringify(
          path.resolve(import.meta.dirname, '../../../src/host-services/account/index.ts'),
        )}\n` +
        `export { AccountServiceError } from '@shared/account-api'\n` +
        `export { HostClient } from ${JSON.stringify(
          path.resolve(import.meta.dirname, '../../../src/remote-host/client.ts'),
        )}\n` +
        `export { HostStore } from ${JSON.stringify(
          path.resolve(import.meta.dirname, '../../../src/remote-host/hosts.ts'),
        )}\n` +
        `export { importKeyPair } from '@shared/remote/noise'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveRemoteRelay(module)
    console.log('Live remote relay checks passed.')
  } finally {
    await rm(entryDir, { recursive: true, force: true })
  }
}
