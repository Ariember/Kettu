import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { afterEach, describe, expect, it } from 'vitest'
import {
  ResponseTooLarge,
  createBinaryHttpsTransport,
  createCustomBinaryTransport,
  createHttpsTransport,
  isPublicAddress,
  isPublicHost,
  publicLookup,
} from './https-transport'

let server: Server | null = null
afterEach(async () => {
  if (!server) return
  const closing = server
  server = null
  await new Promise<void>((resolve) => closing.close(() => resolve()))
})

describe('public address checks', () => {
  it('accepts public IP addresses and hostnames while refusing local and private targets', () => {
    expect(isPublicAddress('93.184.216.34')).toBe(true)
    expect(isPublicAddress('127.0.0.1')).toBe(false)
    expect(isPublicAddress('10.0.0.1')).toBe(false)
    expect(isPublicAddress('::1')).toBe(false)

    expect(isPublicHost('example.com')).toBe(true)
    expect(isPublicHost('localhost')).toBe(false)
    expect(isPublicHost('service.local')).toBe(false)
    expect(isPublicHost('127.0.0.1')).toBe(false)
    expect(isPublicHost('192.168.1.10')).toBe(false)
  })

  it('filters resolved DNS records down to public addresses', async () => {
    const lookup = publicLookup((_host, _opts, cb) =>
      cb(null, [
        { address: '127.0.0.1', family: 4 },
        { address: '93.184.216.34', family: 4 },
      ]),
    )
    const found = await new Promise<{ address: string; family: number }>((resolve, reject) => {
      lookup('example.com', {}, (err, address, family) => {
        if (err) reject(err)
        else resolve({ address: String(address), family: family ?? 0 })
      })
    })
    expect(found).toEqual({ address: '93.184.216.34', family: 4 })

    const privateOnly = publicLookup((_host, _opts, cb) =>
      cb(null, [{ address: '10.0.0.5', family: 4 }]),
    )
    await expect(
      new Promise((resolve, reject) => {
        privateOnly('example.com', {}, (err, address) => (err ? reject(err) : resolve(address)))
      }),
    ).rejects.toThrow(/private network/)
  })
})

describe('bounded HTTP/HTTPS transports', () => {
  it('refuses private/loopback targets on public transports', async () => {
    const text = createHttpsTransport({ allowHttp: true })
    const binary = createBinaryHttpsTransport({ allowHttp: true })
    await expect(
      text({
        url: new URL('http://127.0.0.1:8080/secret'),
        method: 'GET',
        headers: {},
        body: null,
        signal: AbortSignal.timeout(2_000),
      }),
    ).rejects.toThrow(/private network/)
    await expect(
      binary({
        url: new URL('http://127.0.0.1:8080/secret'),
        headers: {},
        maxBytes: 1024,
        signal: AbortSignal.timeout(2_000),
      }),
    ).rejects.toThrow(/private network/)
  })

  it('enforces byte limits and optional truncation on custom binary transport', async () => {
    server = createServer((_req, res) => {
      res.writeHead(200, { 'content-type': 'application/octet-stream' })
      res.end(Buffer.from('0123456789abcdef'))
    })
    await new Promise<void>((resolve) => server!.listen(0, '127.0.0.1', resolve))
    const { port } = server.address() as AddressInfo
    const url = new URL(`http://127.0.0.1:${port}/blob`)
    const binary = createCustomBinaryTransport()

    const full = await binary({
      url,
      headers: {},
      maxBytes: 32,
      signal: AbortSignal.timeout(2_000),
    })
    expect(full.status).toBe(200)
    expect(full.body.toString('utf8')).toBe('0123456789abcdef')
    expect(full.truncated).toBeUndefined()

    const cut = await binary({
      url,
      headers: {},
      maxBytes: 6,
      truncate: true,
      signal: AbortSignal.timeout(2_000),
    })
    expect(cut.body.toString('utf8')).toBe('012345')
    expect(cut.truncated).toBe(true)

    await expect(
      binary({
        url,
        headers: {},
        maxBytes: 6,
        signal: AbortSignal.timeout(2_000),
      }),
    ).rejects.toBeInstanceOf(ResponseTooLarge)
  })
})
