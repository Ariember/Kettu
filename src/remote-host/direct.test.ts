import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { request as httpRequest } from 'node:http'
import { connect, createServer, type Server, type Socket } from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { DirectListen } from '@shared/remote/listen'
import type { Transport } from '@shared/remote/transport'
import {
  findAddresses,
  isUnheardOwn,
  onlyListening,
  resolveListen,
  type Interfaces,
} from './addresses'
import { DirectListener, MAX_UNREAD, MAX_UNREAD_PER_SOURCE } from './direct'
import { HandshakeLimits } from './limits'

interface Harness {
  direct: DirectListener
  port: number
  accepted: Transport[]
  refused: number
  openIdle(remoteAddress?: string): Promise<{ client: Socket; serverSocket: Socket }>
  closeAndWait(client: Socket, serverSocket: Socket): Promise<void>
  cleanup(): Promise<void>
}

async function startListener(options?: {
  firstBytesTimeoutMs?: number
  web?: boolean
  webRoot?: string | null
}): Promise<Harness> {
  const accepted: Transport[] = []
  let refused = 0
  const direct = new DirectListener({
    server: {
      accept: (transport) => {
        accepted.push(transport)
      },
      refusedOne: () => {
        refused++
      },
      setAddresses: () => {},
      frameFile: async () => null,
    },
    changed: () => {},
    log: () => {},
    host: '127.0.0.1',
    interfaces: () => ({}),
    limits: new HandshakeLimits(),
    webRoot: options?.webRoot ?? null,
    firstBytesTimeoutMs: options?.firstBytesTimeoutMs ?? 30_000,
  })

  await direct.apply({ enabled: true, web: options?.web ?? false, port: 0, addresses: [] })
  const status = direct.status
  if (status.state !== 'listening') throw new Error(`Expected listening, got ${status.state}`)
  const port = status.port

  const rawListener = [
    ...(direct as unknown as { listeners: Map<string, Server> }).listeners.values(),
  ][0]!
  const pendingRemotes: (string | undefined)[] = []
  const pendingAccepts: ((socket: Socket) => void)[] = []
  const clients = new Set<Socket>()

  // Assign synthetic remoteAddress before DirectListener.take runs, mimicking Node's behavior
  // where remoteAddress becomes undefined once the socket is destroyed.
  rawListener.prependListener('connection', (socket: Socket) => {
    const fakeAddress = pendingRemotes.shift()
    if (fakeAddress !== undefined) {
      Object.defineProperty(socket, 'remoteAddress', {
        configurable: true,
        get: () => (socket.destroyed ? undefined : fakeAddress),
      })
    }
  })
  // Runs synchronously after DirectListener.take has processed the new socket.
  rawListener.on('connection', (socket: Socket) => {
    pendingAccepts.shift()?.(socket)
  })

  const openIdle = async (
    remoteAddress?: string,
  ): Promise<{ client: Socket; serverSocket: Socket }> => {
    pendingRemotes.push(remoteAddress)
    const serverReady = new Promise<Socket>((resolve) => pendingAccepts.push(resolve))
    const client = connect({ host: '127.0.0.1', port })
    clients.add(client)
    client.on('error', () => {})
    client.once('close', () => clients.delete(client))
    const serverSocket = await serverReady
    return { client, serverSocket }
  }

  const closeAndWait = async (client: Socket, serverSocket: Socket): Promise<void> => {
    const serverClosed = serverSocket.destroyed
      ? Promise.resolve()
      : new Promise<void>((resolve) => serverSocket.once('close', () => resolve()))
    client.destroy()
    await serverClosed
  }

  return {
    direct,
    port,
    accepted,
    get refused() {
      return refused
    },
    openIdle,
    closeAndWait,
    cleanup: async () => {
      for (const client of clients) client.destroy()
      for (const transport of accepted) transport.close()
      direct.stop()
      await new Promise((resolve) => setTimeout(resolve, 10))
    },
  }
}

let harness: Harness | null = null

afterEach(async () => {
  await harness?.cleanup()
  harness = null
})

describe('DirectListener unread connection limits', () => {
  it('caps unread connections per source without blocking other sources', async () => {
    harness = await startListener()
    const held: { client: Socket; serverSocket: Socket }[] = []

    for (let i = 0; i < MAX_UNREAD_PER_SOURCE; i++) {
      const pair = await harness.openIdle('192.0.2.10')
      expect(pair.serverSocket.destroyed).toBe(false)
      held.push(pair)
    }

    // Same IPv4 and its IPv4-mapped IPv6 form are both rejected once the per-source cap is full.
    const extraV4 = await harness.openIdle('192.0.2.10')
    expect(extraV4.serverSocket.destroyed).toBe(true)
    const extraMapped = await harness.openIdle('::ffff:192.0.2.10')
    expect(extraMapped.serverSocket.destroyed).toBe(true)
    expect(harness.refused).toBe(2)

    // Another source is unaffected and can connect and start a channel handshake.
    const peer = await harness.openIdle('192.0.2.20')
    expect(peer.serverSocket.destroyed).toBe(false)
    peer.client.write(Buffer.from([0x00, 0x04, 0x01, 0x02, 0x03, 0x04]))
    await new Promise<void>((resolve) => {
      const check = (): void => {
        if (harness!.accepted.length > 0) resolve()
        else setTimeout(check, 5)
      }
      check()
    })
    expect(harness.accepted.length).toBe(1)

    // Closing one unread connection frees the slot cleanly (even though remoteAddress drops on close).
    await harness.closeAndWait(held[0]!.client, held[0]!.serverSocket)
    const replacement = await harness.openIdle('192.0.2.10')
    expect(replacement.serverSocket.destroyed).toBe(false)
    expect(harness.refused).toBe(2)
  })

  it('releases a source slot once first bytes arrive and does not double-decrement on close', async () => {
    harness = await startListener()
    const held: { client: Socket; serverSocket: Socket }[] = []

    for (let i = 0; i < MAX_UNREAD_PER_SOURCE; i++) {
      held.push(await harness.openIdle('2001:db8:1:2::1'))
    }

    // Another address in the same /64 shares the cap.
    const blocked = await harness.openIdle('2001:db8:1:2::99')
    expect(blocked.serverSocket.destroyed).toBe(true)
    expect(harness.refused).toBe(1)

    // Sending first bytes hands the socket to the channel path and releases its unread slot.
    held[0]!.client.write(Buffer.from([0x00, 0x02, 0xaa, 0xbb]))
    await new Promise<void>((resolve) => {
      const check = (): void => {
        if (harness!.accepted.length === 1) resolve()
        else setTimeout(check, 5)
      }
      check()
    })

    // Closing that upgraded socket must not underflow the per-source unread counter.
    await harness.closeAndWait(held[0]!.client, held[0]!.serverSocket)

    const replacement = await harness.openIdle('2001:db8:1:2::2')
    expect(replacement.serverSocket.destroyed).toBe(false)
    const stillCapped = await harness.openIdle('2001:db8:1:2::3')
    expect(stillCapped.serverSocket.destroyed).toBe(true)
    expect(harness.refused).toBe(2)
  })

  it('still enforces the global unread cap across distinct sources', async () => {
    harness = await startListener()
    const sources = Math.ceil(MAX_UNREAD / MAX_UNREAD_PER_SOURCE)
    const held: { client: Socket; serverSocket: Socket }[] = []

    for (let s = 0; s < sources && held.length < MAX_UNREAD; s++) {
      for (let i = 0; i < MAX_UNREAD_PER_SOURCE && held.length < MAX_UNREAD; i++) {
        const pair = await harness.openIdle(`10.0.${s}.1`)
        expect(pair.serverSocket.destroyed).toBe(false)
        held.push(pair)
      }
    }

    const overflow = await harness.openIdle('10.99.0.1')
    expect(overflow.serverSocket.destroyed).toBe(true)
    expect(harness.refused).toBe(1)

    await harness.closeAndWait(held[0]!.client, held[0]!.serverSocket)
    const admitted = await harness.openIdle('10.99.0.1')
    expect(admitted.serverSocket.destroyed).toBe(false)
  })
})

describe('DirectListener cleartext LAN HTTP web toggle', () => {
  function httpGet(port: number, pathname = '/'): Promise<{ status: number; body: string }> {
    return new Promise((resolve, reject) => {
      const req = httpRequest(
        {
          host: '127.0.0.1',
          port,
          path: pathname,
          agent: false,
          headers: { Connection: 'close' },
        },
        (res) => {
          const chunks: Buffer[] = []
          res.on('data', (chunk: Buffer) => chunks.push(chunk))
          res.on('end', () =>
            resolve({
              status: res.statusCode ?? 0,
              body: Buffer.concat(chunks).toString('utf8'),
            }),
          )
        },
      )
      req.on('error', reject)
      req.end()
    })
  }

  function makeWebRoot(): string {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'kettu-direct-web-'))
    mkdirSync(path.join(dir, 'assets'), { recursive: true })
    writeFileSync(
      path.join(dir, 'index.html'),
      '<!doctype html><html><body>kettu-lan</body></html>',
    )
    return dir
  }

  it('rejects HTTP connections immediately while accepting native binary Noise channels when direct.web is false', async () => {
    const webRoot = makeWebRoot()
    try {
      harness = await startListener({ web: false, webRoot })

      // An HTTP request starting with an uppercase method letter is rejected immediately.
      await expect(httpGet(harness.port, '/')).rejects.toThrow()
      expect(harness.accepted).toHaveLength(0)

      // Native binary Noise connections (2-byte length prefix) continue to work normally.
      const peer = await harness.openIdle('192.0.2.50')
      peer.client.write(Buffer.from([0x00, 0x04, 0xde, 0xad, 0xbe, 0xef]))
      await expect.poll(() => harness!.accepted.length).toBe(1)
      expect(peer.serverSocket.destroyed).toBe(false)
    } finally {
      rmSync(webRoot, { recursive: true, force: true })
    }
  })

  it('serves the web client over HTTP when direct.web is true', async () => {
    const webRoot = makeWebRoot()
    try {
      harness = await startListener({ web: true, webRoot })
      const res = await httpGet(harness.port, '/pair')
      expect(res.status).toBe(200)
      expect(res.body).toContain('kettu-lan')
    } finally {
      rmSync(webRoot, { recursive: true, force: true })
    }
  })

  it('toggles direct.web at runtime without breaking existing Noise channels and closes active HTTP sockets when turned off', async () => {
    const webRoot = makeWebRoot()
    try {
      harness = await startListener({ web: false, webRoot })

      // Establish a native Noise channel first.
      const noisePeer = await harness.openIdle('192.0.2.60')
      const receivedOnNoise: Uint8Array[] = []
      noisePeer.client.write(Buffer.from([0x00, 0x02, 0xaa, 0xbb]))
      await expect.poll(() => harness!.accepted.length).toBe(1)
      harness.accepted[0]!.onMessage((msg) => receivedOnNoise.push(msg))
      await expect.poll(() => receivedOnNoise.length).toBe(1)

      // HTTP is rejected while direct.web is false.
      await expect(httpGet(harness.port, '/')).rejects.toThrow()

      // Enable direct.web at runtime: HTTP works and the existing Noise channel stays alive.
      await harness.direct.apply({ enabled: true, web: true, port: 0, addresses: [] })
      const page = await httpGet(harness.port, '/')
      expect(page.status).toBe(200)
      expect(page.body).toContain('kettu-lan')

      // Open an active partial HTTP connection that stays open inside WebServer.
      const httpPeer = await harness.openIdle('192.0.2.61')
      httpPeer.client.write('GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n')
      const httpClosed = new Promise<void>((resolve) =>
        httpPeer.serverSocket.once('close', () => resolve()),
      )
      await new Promise((resolve) => setTimeout(resolve, 20))
      expect(httpPeer.serverSocket.destroyed).toBe(false)

      // Disable direct.web at runtime: active HTTP sockets close, new HTTP requests are rejected,
      // and the existing Noise channel continues carrying frames uninterrupted.
      await harness.direct.apply({ enabled: true, web: false, port: 0, addresses: [] })
      await httpClosed
      expect(httpPeer.serverSocket.destroyed).toBe(true)
      await expect(httpGet(harness.port, '/')).rejects.toThrow()

      expect(noisePeer.serverSocket.destroyed).toBe(false)
      noisePeer.client.write(Buffer.from([0x00, 0x02, 0xcc, 0xdd]))
      await expect.poll(() => receivedOnNoise.length).toBe(2)
      expect(Array.from(receivedOnNoise[1]!)).toEqual([0xcc, 0xdd])
    } finally {
      rmSync(webRoot, { recursive: true, force: true })
    }
  })
})

describe('DirectListener EADDRINUSE recovery after restart', () => {
  it('automatically retries binding when the direct port is briefly held by a restarting process', async () => {
    const blocker = createServer()
    await new Promise<void>((resolve) => blocker.listen({ port: 0, host: '127.0.0.1' }, resolve))
    const addr = blocker.address()
    if (!addr || typeof addr === 'string') throw new Error('Expected TCP port')
    const port = addr.port

    const reportedAddresses: unknown[] = []
    const direct = new DirectListener({
      server: {
        accept: () => {},
        refusedOne: () => {},
        setAddresses: (addresses) => reportedAddresses.push(addresses),
        frameFile: async () => null,
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => ({
        en0: [
          {
            address: '192.168.1.25',
            netmask: '255.255.255.0',
            family: 'IPv4',
            mac: '00:00:00:00:00:00',
            internal: false,
            cidr: '192.168.1.25/24',
          },
        ],
      }),
      retryDelaysMs: [20, 40, 80],
    })

    try {
      await direct.apply({ enabled: true, web: false, port, addresses: [] })
      expect(direct.status).toEqual({ state: 'failed', port, reason: 'port_in_use' })

      // Release the occupied port as the previous app instance finishes exiting.
      await new Promise<void>((resolve) => blocker.close(() => resolve()))

      await expect.poll(() => direct.status.state, { timeout: 10_000 }).toBe('listening')
      expect(direct.status).toEqual({
        state: 'listening',
        port,
        addresses: [{ host: '192.168.1.25', port }],
      })
      expect(reportedAddresses[reportedAddresses.length - 1]).toEqual([
        { host: '192.168.1.25', port },
      ])
    } finally {
      direct.stop()
      blocker.close()
    }
  })

  it('re-attempts binding on checkAddresses after transient retries are exhausted', async () => {
    const blocker = createServer()
    await new Promise<void>((resolve) => blocker.listen({ port: 0, host: '127.0.0.1' }, resolve))
    const addr = blocker.address()
    if (!addr || typeof addr === 'string') throw new Error('Expected TCP port')
    const port = addr.port

    const direct = new DirectListener({
      server: {
        accept: () => {},
        refusedOne: () => {},
        setAddresses: () => {},
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => ({}),
      retryDelaysMs: [],
    })

    try {
      await direct.apply({ enabled: true, web: false, port, addresses: [] })
      expect(direct.status).toEqual({ state: 'failed', port, reason: 'port_in_use' })

      await new Promise<void>((resolve) => blocker.close(() => resolve()))
      direct.checkAddresses()

      await expect.poll(() => direct.status.state, { timeout: 10_000 }).toBe('listening')
    } finally {
      direct.stop()
      blocker.close()
    }
  })

  it('arms the periodic check timer on recoverable port_in_use failure without repeating logs and recovers once freed', async () => {
    const blocker = createServer()
    await new Promise<void>((resolve) => blocker.listen({ port: 0, host: '127.0.0.1' }, resolve))
    const addr = blocker.address()
    if (!addr || typeof addr === 'string') throw new Error('Expected TCP port')
    const port = addr.port

    const warnLogs: string[] = []
    const direct = new DirectListener({
      server: {
        accept: () => {},
        refusedOne: () => {},
        setAddresses: () => {},
        frameFile: async () => null,
      },
      changed: () => {},
      log: (level, message) => {
        if (level === 'warn') warnLogs.push(message)
      },
      host: '127.0.0.1',
      interfaces: () => ({}),
      retryDelaysMs: [],
      checkAddressesMs: 30,
    })

    try {
      await direct.apply({ enabled: true, web: false, port, addresses: [] })
      expect(direct.status).toEqual({ state: 'failed', port, reason: 'port_in_use' })
      expect((direct as unknown as { timer: unknown }).timer).not.toBeNull()
      expect(warnLogs).toHaveLength(1)

      // Several periodic checks run while the port stays occupied without duplicating the warning.
      await new Promise((resolve) => setTimeout(resolve, 140))
      expect(direct.status).toEqual({ state: 'failed', port, reason: 'port_in_use' })
      expect(warnLogs).toHaveLength(1)

      // Once the blocker releases the port, the periodic timer recovers automatically.
      await new Promise<void>((resolve) => blocker.close(() => resolve()))
      await expect.poll(() => direct.status.state, { timeout: 5_000 }).toBe('listening')
    } finally {
      direct.stop()
      blocker.close()
    }
  })

  it('does not arm the periodic check timer on not_permitted, disabled settings, or stop', async () => {
    const blocker = createServer()
    await new Promise<void>((resolve) => blocker.listen({ port: 0, host: '127.0.0.1' }, resolve))
    const addr = blocker.address()
    if (!addr || typeof addr === 'string') throw new Error('Expected TCP port')
    const port = addr.port

    const makeDirect = () =>
      new DirectListener({
        server: {
          accept: () => {},
          refusedOne: () => {},
          setAddresses: () => {},
          frameFile: async () => null,
        },
        changed: () => {},
        log: () => {},
        host: '127.0.0.1',
        interfaces: () => ({}),
        retryDelaysMs: [],
        checkAddressesMs: 30,
      })

    const denied = makeDirect()
    const toggled = makeDirect()
    try {
      vi.spyOn(denied as unknown as { open: () => Promise<Server> }, 'open').mockRejectedValue(
        Object.assign(new Error('permission denied'), { code: 'EACCES' }),
      )
      await denied.apply({ enabled: true, web: false, port, addresses: [] })
      expect(denied.status).toEqual({ state: 'failed', port, reason: 'not_permitted' })
      expect((denied as unknown as { timer: unknown }).timer).toBeNull()

      await toggled.apply({ enabled: true, web: false, port, addresses: [] })
      expect((toggled as unknown as { timer: unknown }).timer).not.toBeNull()

      // Disabling clears the periodic timer.
      await toggled.apply({ enabled: false, web: false, port, addresses: [] })
      expect(toggled.status).toEqual({ state: 'off' })
      expect((toggled as unknown as { timer: unknown }).timer).toBeNull()

      // Re-enabling arms it again, and stop() clears it permanently.
      await toggled.apply({ enabled: true, web: false, port, addresses: [] })
      expect((toggled as unknown as { timer: unknown }).timer).not.toBeNull()
      toggled.stop()
      expect((toggled as unknown as { timer: unknown }).timer).toBeNull()
    } finally {
      denied.stop()
      toggled.stop()
      blocker.close()
    }
  })
})

/** Fake interfaces; loopback addresses are the only ones a test may really listen on. */
function fakeInterfaces(all: Record<string, string[]>): Interfaces {
  return Object.fromEntries(
    Object.entries(all).map(([name, addresses]) => [
      name,
      addresses.map((address) => ({ address, internal: false }) as os.NetworkInterfaceInfo),
    ]),
  )
}

describe('DirectListener where the owner picked to listen', () => {
  let now: Interfaces = {}
  let direct: DirectListener

  const start = async (listen: DirectListen | undefined, interfaces: Interfaces, port = 0) => {
    now = interfaces
    direct = new DirectListener({
      server: {
        accept: (transport) => transport.close(),
        refusedOne: () => {},
        setAddresses: () => {},
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => now,
      checkPickedMs: 20,
    })
    await direct.apply({ enabled: true, web: false, port, addresses: [], listen })
  }
  const on = (): string[] | string | undefined =>
    direct.status.state === 'listening' ? direct.status.on : direct.status.state
  const port = (): number => (direct.status.state === 'listening' ? direct.status.port : 0)
  const reaches = (host: string, at: number): Promise<boolean> =>
    new Promise((resolve) => {
      const socket = connect({ host, port: at })
      socket.once('connect', () => {
        socket.destroy()
        resolve(true)
      })
      socket.once('error', () => resolve(false))
    })

  afterEach(() => direct.stop())

  it('listens as before when nothing is picked, also in settings from before the pick', async () => {
    await start(undefined, fakeInterfaces({ lo: ['127.0.0.1'] }))
    expect(direct.status).toMatchObject({ state: 'listening' })
    expect(on()).toBeUndefined()
    await direct.apply({ enabled: true, web: false, port: 0, addresses: [], listen: null })
    expect(on()).toBeUndefined()
  })

  it('listens on an interface, on one of its families, or on an address alone', async () => {
    const both = fakeInterfaces({ ts0: ['127.0.0.1', '::1'] })
    await start([{ interface: 'ts0' }], both)
    expect(on()).toEqual(['127.0.0.1', '::1'])
    const pick = (listen: DirectListen) =>
      direct.apply({ enabled: true, web: false, port: 0, addresses: [], listen })

    await pick([{ interface: 'ts0', family: 'ipv4' }])
    expect(on()).toEqual(['127.0.0.1'])
    expect(await reaches('127.0.0.1', port())).toBe(true)
    expect(await reaches('::1', port())).toBe(false)

    await pick([{ interface: 'ts0', family: 'ipv6' }])
    expect(on()).toEqual(['::1'])
    expect(await reaches('::1', port())).toBe(true)
    expect(await reaches('127.0.0.1', port())).toBe(false)

    await pick([{ address: '127.0.0.1' }])
    expect(on()).toEqual(['127.0.0.1'])
  })

  it('leaves no listener behind when the pick changes', async () => {
    await start([{ address: '127.0.0.1' }], fakeInterfaces({ lo: ['127.0.0.1', '::1'] }))
    const before = port()
    await direct.apply({
      enabled: true,
      web: false,
      port: 0,
      addresses: [],
      listen: [{ address: '::1' }],
    })
    expect(on()).toEqual(['::1'])
    expect(await reaches('127.0.0.1', before)).toBe(false)
  })

  it('listens nowhere while the pick is away, and again once it is back', async () => {
    await start([{ interface: 'ts0' }], fakeInterfaces({ lo: ['127.0.0.1', '::1'] }))
    expect(direct.status).toEqual({
      state: 'failed',
      port: 0,
      reason: 'address_missing',
      unavailable: [{ target: 'ts0', reason: 'address_missing' }],
    })
    now = fakeInterfaces({ ts0: ['127.0.0.1'] })
    await vi.waitFor(() => expect(on()).toEqual(['127.0.0.1']))
    const at = port()
    now = {}
    await vi.waitFor(() => expect(on()).toBe('failed'))
    expect(await reaches('127.0.0.1', at)).toBe(false)
  })

  it('follows an interface to its new address', async () => {
    await start([{ interface: 'ts0' }], fakeInterfaces({ ts0: ['127.0.0.1'] }))
    const at = port()
    now = fakeInterfaces({ ts0: ['::1'] })
    await vi.waitFor(() => expect(on()).toEqual(['::1']))
    expect(port()).toBe(at)
    expect(await reaches('127.0.0.1', at)).toBe(false)
  })

  it('listens nowhere when a damaged pick kept nothing', async () => {
    await start([], fakeInterfaces({ lo: ['127.0.0.1'] }))
    expect(on()).toBe('failed')
  })
})

describe('the addresses told to devices when the owner picked where to listen', () => {
  const interfaces = fakeInterfaces({
    en0: ['192.168.1.8', 'fe80::1'],
    ts0: ['100.64.0.1', 'fd7a::1'],
  })

  it('resolves picks to addresses the system lists, never a wildcard', () => {
    expect(resolveListen([{ interface: 'ts0' }, { address: '10.0.0.9' }], interfaces)).toEqual({
      hosts: ['100.64.0.1', 'fd7a::1'],
      missing: [{ address: '10.0.0.9' }],
    })
    const wild = fakeInterfaces({ odd: ['0.0.0.0', '::', '::ffff:1.2.3.4'] })
    expect(resolveListen([{ interface: 'odd' }], wild).hosts).toEqual([])
  })

  it('leaves out what is not listened on, and own addresses only when surely here', () => {
    const heard = new Set(['100.64.0.1'])
    expect(findAddresses(onlyListening(interfaces, heard), 4567)).toEqual([
      { host: '100.64.0.1', port: 4567 },
    ])
    const unheard = (host: string, port = 4567) =>
      isUnheardOwn({ host, port }, interfaces, heard, 4567)
    expect(unheard('192.168.1.8')).toBe(true)
    expect(unheard('localhost')).toBe(true)
    expect(unheard('100.64.0.1')).toBe(false)
    expect(unheard('203.0.113.5')).toBe(false)
    expect(unheard('frp.example.com')).toBe(false)
    expect(unheard('192.168.1.8', 7000)).toBe(false)
  })
})

describe('DirectListener desktop socket handoff', () => {
  async function openLoopbackPair(): Promise<{
    broker: Socket
    handed: Socket
    close: () => Promise<void>
  }> {
    let resolveBroker!: (socket: Socket) => void
    const brokerReady = new Promise<Socket>((resolve) => {
      resolveBroker = resolve
    })
    const pipeServer = createServer((socket) => {
      socket.on('error', () => {})
      resolveBroker(socket)
    })
    await new Promise<void>((resolve) => pipeServer.listen({ host: '127.0.0.1', port: 0 }, resolve))
    const addr = pipeServer.address()
    if (!addr || typeof addr === 'string') throw new Error('Expected loopback pipe port')
    const handed = connect({ host: '127.0.0.1', port: addr.port })
    handed.on('error', () => {})
    await new Promise<void>((resolve, reject) => {
      handed.once('connect', resolve)
      handed.once('error', reject)
    })
    const broker = await brokerReady
    return {
      broker,
      handed,
      close: async () => {
        broker.destroy()
        handed.destroy()
        await new Promise<void>((resolve) => pipeServer.close(() => resolve()))
      },
    }
  }

  it('validates loopback origin, typed IPs, port, duplicate handoff, and scoped bindings', async () => {
    const direct = new DirectListener({
      server: {
        accept: (transport) => transport.close(),
        refusedOne: () => {},
        setAddresses: () => {},
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => fakeInterfaces({ lo: ['127.0.0.1', '::1'] }),
      firstBytesTimeoutMs: 30_000,
    })
    const pairs: Array<{ close: () => Promise<void> }> = []
    const makePair = async () => {
      const pair = await openLoopbackPair()
      pairs.push(pair)
      return pair
    }

    try {
      // Rejects before listening starts and rejects non-Socket values.
      expect(
        direct.acceptDesktopSocket({} as unknown as Socket, '203.0.113.1', '127.0.0.1', 51000),
      ).toBe(false)
      const beforeStart = await makePair()
      expect(
        direct.acceptDesktopSocket(beforeStart.handed, '203.0.113.1', '127.0.0.1', 51000),
      ).toBe(false)
      expect(beforeStart.handed.destroyed).toBe(true)

      await direct.apply({
        enabled: true,
        web: false,
        port: 0,
        addresses: [],
        listen: [{ address: '127.0.0.1' }],
      })
      expect(direct.status.state).toBe('listening')
      const port = direct.status.state === 'listening' ? direct.status.port : 0
      expect(direct.hasPendingWork).toBe(false)

      // Rejects non-loopback original socket endpoints.
      const nonLoopRemote = await makePair()
      Object.defineProperty(nonLoopRemote.handed, 'remoteAddress', {
        configurable: true,
        get: () => '203.0.113.9',
      })
      expect(
        direct.acceptDesktopSocket(nonLoopRemote.handed, '203.0.113.1', '127.0.0.1', port),
      ).toBe(false)
      expect(nonLoopRemote.handed.destroyed).toBe(true)

      const nonLoopLocal = await makePair()
      Object.defineProperty(nonLoopLocal.handed, 'localAddress', {
        configurable: true,
        get: () => '192.168.1.5',
      })
      expect(
        direct.acceptDesktopSocket(nonLoopLocal.handed, '203.0.113.1', '127.0.0.1', port),
      ).toBe(false)
      expect(nonLoopLocal.handed.destroyed).toBe(true)

      // Rejects invalid peer/local IP arguments, family mismatch, bad port, and unbound scoped local.
      const badCases: Array<[unknown, unknown, unknown]> = [
        ['example.com', '127.0.0.1', port],
        ['0.0.0.0', '127.0.0.1', port],
        ['224.0.0.1', '127.0.0.1', port],
        ['127.0.0.1:443', '127.0.0.1', port],
        [1234, '127.0.0.1', port],
        ['203.0.113.1', '0.0.0.0', port],
        ['2001:db8::1', '127.0.0.1', port],
        ['2001:db8::1', '::1', port],
        ['203.0.113.1', '127.0.0.1', port + 1],
        ['203.0.113.1', '127.0.0.1', 0],
      ]
      for (const [peer, local, badPort] of badCases) {
        const pair = await makePair()
        expect(
          direct.acceptDesktopSocket(
            pair.handed,
            peer as string,
            local as string,
            badPort as number,
          ),
        ).toBe(false)
        expect(pair.handed.destroyed).toBe(true)
      }

      // Valid handoff succeeds, tracks pending work, and rejects duplicate handoff on same socket.
      const ok = await makePair()
      expect(direct.acceptDesktopSocket(ok.handed, '203.0.113.10', '127.0.0.1', port)).toBe(true)
      expect(direct.hasPendingWork).toBe(true)
      expect(direct.acceptDesktopSocket(ok.handed, '203.0.113.10', '127.0.0.1', port)).toBe(false)
      expect(ok.handed.destroyed).toBe(true)
      await expect.poll(() => direct.hasPendingWork).toBe(false)

      // Rejects after stop.
      direct.stop()
      const afterStop = await makePair()
      expect(direct.acceptDesktopSocket(afterStop.handed, '203.0.113.10', '127.0.0.1', port)).toBe(
        false,
      )
      expect(afterStop.handed.destroyed).toBe(true)
    } finally {
      direct.stop()
      await Promise.all(pairs.map((p) => p.close()))
    }
  })

  it('propagates peer IP for LAN classification, channel info, and per-source unread limits', async () => {
    const accepted: Array<{
      transport: Transport
      via: string | undefined
      info: { address?: string } | undefined
    }> = []
    let refused = 0
    const direct = new DirectListener({
      server: {
        accept: (transport, via, info) => {
          accepted.push({ transport, via, info })
        },
        refusedOne: () => {
          refused++
        },
        setAddresses: () => {},
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => ({}),
      limits: new HandshakeLimits(),
      firstBytesTimeoutMs: 30_000,
    })
    const pairs: Array<{ broker: Socket; handed: Socket; close: () => Promise<void> }> = []
    const makePair = async () => {
      const pair = await openLoopbackPair()
      pairs.push(pair)
      return pair
    }

    try {
      await direct.apply({ enabled: true, web: false, port: 0, addresses: [] })
      const port = direct.status.state === 'listening' ? direct.status.port : 0

      // Public IPv4 (and IPv4-mapped IPv6) must classify as direct, never lan-direct.
      const pub = await makePair()
      expect(direct.acceptDesktopSocket(pub.handed, '203.0.113.5', '127.0.0.1', port)).toBe(true)
      pub.broker.write(Buffer.from([0x00, 0x02, 0xaa, 0xbb]))
      await expect.poll(() => accepted.length).toBe(1)
      expect(accepted[0]!.via).toBe('direct')
      expect(accepted[0]!.info).toEqual({ address: '203.0.113.5' })

      const mappedPub = await makePair()
      expect(
        direct.acceptDesktopSocket(
          mappedPub.handed,
          '::ffff:203.0.113.6',
          '::ffff:127.0.0.1',
          port,
        ),
      ).toBe(true)
      mappedPub.broker.write(Buffer.from([0x00, 0x02, 0xcc, 0xdd]))
      await expect.poll(() => accepted.length).toBe(2)
      expect(accepted[1]!.via).toBe('direct')
      expect(accepted[1]!.info).toEqual({ address: '203.0.113.6' })

      // Private LAN peer classifies as lan-direct with real peer IP.
      const lan = await makePair()
      expect(direct.acceptDesktopSocket(lan.handed, '192.168.1.50', '127.0.0.1', port)).toBe(true)
      lan.broker.write(Buffer.from([0x00, 0x02, 0x11, 0x22]))
      await expect.poll(() => accepted.length).toBe(3)
      expect(accepted[2]!.via).toBe('lan-direct')
      expect(accepted[2]!.info).toEqual({ address: '192.168.1.50' })

      // Per-source unread limits track peer IP, not the loopback broker pipe IP.
      for (let i = 0; i < MAX_UNREAD_PER_SOURCE; i++) {
        const idle = await makePair()
        expect(direct.acceptDesktopSocket(idle.handed, '198.51.100.10', '127.0.0.1', port)).toBe(
          true,
        )
        expect(idle.handed.destroyed).toBe(false)
      }
      const capped = await makePair()
      expect(
        direct.acceptDesktopSocket(capped.handed, '::ffff:198.51.100.10', '127.0.0.1', port),
      ).toBe(true)
      expect(capped.handed.destroyed).toBe(true)
      expect(refused).toBe(1)

      const otherPeer = await makePair()
      expect(direct.acceptDesktopSocket(otherPeer.handed, '198.51.100.20', '127.0.0.1', port)).toBe(
        true,
      )
      expect(otherPeer.handed.destroyed).toBe(false)
    } finally {
      for (const entry of accepted) entry.transport.close()
      direct.stop()
      await Promise.all(pairs.map((p) => p.close()))
    }
  })

  it('routes handed-off HTTP and WebSocket /channel through direct web without trusting headers', async () => {
    const webRoot = mkdtempSync(path.join(os.tmpdir(), 'kettu-direct-handoff-web-'))
    mkdirSync(path.join(webRoot, 'assets'), { recursive: true })
    writeFileSync(
      path.join(webRoot, 'index.html'),
      '<!doctype html><html><body>handoff-web</body></html>',
    )
    const limits = new HandshakeLimits()
    const admitSpy = vi.spyOn(limits, 'admit')
    const accepted: Transport[] = []
    const direct = new DirectListener({
      server: {
        accept: (transport) => accepted.push(transport),
        refusedOne: () => {},
        setAddresses: () => {},
        frameFile: async () => null,
      },
      changed: () => {},
      log: () => {},
      host: '127.0.0.1',
      interfaces: () => ({}),
      limits,
      webRoot,
      firstBytesTimeoutMs: 30_000,
    })
    const pairs: Array<{ broker: Socket; handed: Socket; close: () => Promise<void> }> = []
    const makePair = async () => {
      const pair = await openLoopbackPair()
      pairs.push(pair)
      return pair
    }

    try {
      await direct.apply({ enabled: true, web: false, port: 0, addresses: [] })
      const port = direct.status.state === 'listening' ? direct.status.port : 0

      // HTTP is rejected while direct.web is false.
      const blocked = await makePair()
      expect(direct.acceptDesktopSocket(blocked.handed, '203.0.113.7', '127.0.0.1', port)).toBe(
        true,
      )
      const blockedClosed = new Promise<void>((resolve) =>
        blocked.handed.once('close', () => resolve()),
      )
      blocked.broker.write(
        'GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 127.0.0.1\r\n\r\n',
      )
      await blockedClosed
      expect(blocked.handed.destroyed).toBe(true)

      // Enable direct.web and serve HTTP over handed-off socket.
      await direct.apply({ enabled: true, web: true, port: 0, addresses: [] })
      const httpPair = await makePair()
      expect(direct.acceptDesktopSocket(httpPair.handed, '203.0.113.7', '127.0.0.1', port)).toBe(
        true,
      )
      let responseText = ''
      const httpDone = new Promise<void>((resolve) => {
        httpPair.broker.on('data', (chunk: Buffer) => {
          responseText += chunk.toString('utf8')
        })
        httpPair.broker.once('end', resolve)
        httpPair.broker.once('close', resolve)
      })
      httpPair.broker.write(
        'GET /pair HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 127.0.0.1\r\nConnection: close\r\n\r\n',
      )
      await httpDone
      expect(responseText).toContain('200 OK')
      expect(responseText).toContain('handoff-web')

      // WebSocket /channel upgrade uses propagated peer IP in HandshakeLimits, ignoring X-Forwarded-For.
      const wsPair = await makePair()
      expect(direct.acceptDesktopSocket(wsPair.handed, '203.0.113.8', '127.0.0.1', port)).toBe(true)
      let upgradeText = ''
      wsPair.broker.on('data', (chunk: Buffer) => {
        upgradeText += chunk.toString('utf8')
      })
      wsPair.broker.write(
        [
          'GET /channel HTTP/1.1',
          `Host: 127.0.0.1:${port}`,
          'Upgrade: websocket',
          'Connection: Upgrade',
          'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==',
          'Sec-WebSocket-Version: 13',
          'X-Forwarded-For: 127.0.0.1',
          '',
          '',
        ].join('\r\n'),
      )
      await expect.poll(() => accepted.length).toBe(1)
      await expect.poll(() => upgradeText).toContain('101 Switching Protocols')
      expect(admitSpy).toHaveBeenCalledWith('203.0.113.8')
      expect(admitSpy).not.toHaveBeenCalledWith('127.0.0.1')
    } finally {
      for (const transport of accepted) transport.close()
      direct.stop()
      await Promise.all(pairs.map((p) => p.close()))
      rmSync(webRoot, { recursive: true, force: true })
    }
  })
})
