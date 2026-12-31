// End-to-end and security boundary tests for the native component Stream Bus:
// covers 0600 local Unix Domain Socket permissions, 32-byte one-time constant-time auth token
// (rejection & anti-replay), full-duplex binary streaming with credit backpressure/half-close/cancel
// over real DataLaneRouter + StreamMux + RemoteServer + HostClient, socket cleanup on dispose,
// cross-component namespace isolation, and remote.stream permission enforcement.

import { createHash, randomBytes } from 'node:crypto'
import { existsSync } from 'node:fs'
import { mkdtemp, rm, stat } from 'node:fs/promises'
import net, { type Socket } from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  decodeAckPayload,
  decodeCreditPayload,
  decodeOpenPayload,
  encodeAckPayload,
  encodeBusFrame,
  encodeCreditPayload,
  encodeErrorPayload,
  encodeOpenPayload,
  MAX_BUS_FRAME_PAYLOAD_BYTES,
  PLUGIN_STREAM_FRAME_HEADER_BYTES,
  PLUGIN_STREAM_TOKEN_BYTES,
  PluginStreamFrameDecoder,
  PluginStreamFrameType,
  type PluginStreamFrame,
} from '@shared/plugin-stream-bus'
import { generateKeyPair } from '@shared/remote/noise'
import { ActivityLog } from './activity'
import { HostClient } from './client'
import { DataLaneRouter } from './data-lane'
import { DeviceStore } from './devices'
import { HostStore } from './hosts'
import { PairingCodes } from './pairing'
import {
  attachPluginStreamBus,
  createPluginStreamBus,
  type PluginPermissionChecker,
} from './plugin-stream-bus'
import { RemoteServer } from './server'
import { memoryPorts, memoryTransports } from './testing/memory'

const base64 = (bytes: Uint8Array): string => Buffer.from(bytes).toString('base64')

const cleanups: (() => Promise<void>)[] = []

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) {
    await cleanup()
  }
})

function sha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex')
}

function concatBytes(chunks: readonly Uint8Array[]): Uint8Array {
  const total = chunks.reduce((sum, part) => sum + part.length, 0)
  const out = new Uint8Array(total)
  let offset = 0
  for (const part of chunks) {
    out.set(part, offset)
    offset += part.length
  }
  return out
}

/** 模拟通过 32 字节一次性会话令牌接入本地 Unix Socket 的 Tier 3 原生插件客户端。 */
class FakeNativePluginSocketClient {
  private readonly decoder = new PluginStreamFrameDecoder()
  private readonly queue: PluginStreamFrame[] = []
  private readonly waiters: {
    predicate: (frame: PluginStreamFrame) => boolean
    resolve: (frame: PluginStreamFrame) => void
    reject: (error: Error) => void
  }[] = []
  private closed = false

  private constructor(readonly socket: Socket) {
    socket.on('data', (chunk: Buffer) => {
      const res = this.decoder.push(chunk)
      if (!res.ok) {
        this.failAll(new Error(res.message))
        socket.destroy()
        return
      }
      for (const frame of res.frames) {
        const idx = this.waiters.findIndex((w) => w.predicate(frame))
        if (idx >= 0) {
          const [waiter] = this.waiters.splice(idx, 1)
          waiter!.resolve(frame)
        } else {
          this.queue.push(frame)
        }
      }
    })
    socket.on('close', () => {
      this.closed = true
      this.failAll(new Error('Native socket closed'))
    })
    socket.on('error', (err) => {
      this.closed = true
      this.failAll(err)
    })
  }

  static async connect(
    socketPath: string,
    token: Uint8Array,
  ): Promise<FakeNativePluginSocketClient> {
    const socket = await new Promise<Socket>((resolve, reject) => {
      const sock = net.createConnection(socketPath)
      sock.once('connect', () => {
        sock.off('error', reject)
        resolve(sock)
      })
      sock.once('error', reject)
    })
    const client = new FakeNativePluginSocketClient(socket)
    socket.write(Buffer.from(token))
    return client
  }

  send(frame: PluginStreamFrame): void {
    this.socket.write(Buffer.from(encodeBusFrame(frame)))
  }

  nextFrame(
    predicate: (frame: PluginStreamFrame) => boolean = () => true,
    timeoutMs = 10_000,
  ): Promise<PluginStreamFrame> {
    const existingIdx = this.queue.findIndex(predicate)
    if (existingIdx >= 0) {
      return Promise.resolve(this.queue.splice(existingIdx, 1)[0]!)
    }
    if (this.closed) {
      return Promise.reject(new Error('Native socket already closed'))
    }
    return new Promise<PluginStreamFrame>((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = this.waiters.indexOf(entry)
        if (idx >= 0) this.waiters.splice(idx, 1)
        reject(new Error('Timed out waiting for binary bus frame'))
      }, timeoutMs)
      const entry = {
        predicate,
        resolve: (frame: PluginStreamFrame) => {
          clearTimeout(timer)
          resolve(frame)
        },
        reject: (error: Error) => {
          clearTimeout(timer)
          reject(error)
        },
      }
      this.waiters.push(entry)
    })
  }

  close(): void {
    this.socket.destroy()
  }

  private failAll(error: Error): void {
    for (const waiter of this.waiters.splice(0)) waiter.reject(error)
  }
}

/** 建立一对真实经由 Noise_IK + StreamMux + DataLaneRouter 互通的宿主与客户端环境。 */
async function setupEndToEndPair(options: {
  clientPermissions: PluginPermissionChecker
  hostPermissions: PluginPermissionChecker
}) {
  const dir = await mkdtemp(path.join(os.tmpdir(), 'kettu-psb-'))
  const logs: string[] = []
  const log = (level: string, message: string) => logs.push(`${level}: ${message}`)

  const hostDir = path.join(dir, 'host')
  const clientDir = path.join(dir, 'client')
  const [devices, activity, hosts] = await Promise.all([
    DeviceStore.load(hostDir, log),
    ActivityLog.load(hostDir, log),
    HostStore.load(clientDir, log),
  ])
  const hostKey = await generateKeyPair()
  const deviceKey = await generateKeyPair()
  await devices.add({
    publicKey: base64(deviceKey.publicKey),
    name: 'Laptop',
    kind: 'desktop',
    platform: 'macOS',
    model: 'MacBook Pro',
  })

  const pairing = new PairingCodes({
    hostKey: hostKey.publicKey,
    addresses: () => [{ host: '127.0.0.1', port: 47821 }],
    send: () => {},
  })

  const hostRouter = new DataLaneRouter()
  const server = new RemoteServer({
    staticKey: hostKey,
    devices,
    activity,
    pairing,
    host: { name: 'BuildBox', platform: process.platform, version: '1.0.0-test' },
    uploads: path.join(hostDir, 'uploads'),
    openAgentPort: async () => memoryPorts()[0],
    dataLaneRouter: hostRouter,
    changed: () => {},
    log,
  })

  const knownHost = (await hosts.add({
    publicKey: base64(hostKey.publicKey),
    name: 'BuildBox',
    platform: process.platform,
    version: '1.0.0-test',
    addresses: [{ host: '127.0.0.1', port: 47821 }],
    deviceName: 'Laptop',
  }))!

  const client = new HostClient({
    key: deviceKey,
    hosts,
    client: { kind: 'desktop', version: '1.0.0-test', platform: 'macOS' },
    name: () => 'Laptop',
    account: () => null,
    changed: () => {},
    pairing: () => {},
    log,
    networkCheckMs: null,
    connect: async () => {
      const [deviceSide, hostSide] = memoryTransports()
      server.accept(hostSide, 'direct')
      return deviceSide
    },
  })

  const hostBus = attachPluginStreamBus(hostRouter, {
    openDataStream: () => {
      throw new Error('Host side does not open outbound streams in this test')
    },
    permissions: options.hostPermissions,
    socketDir: path.join(dir, 's-h'),
    log,
  })

  const clientBus = createPluginStreamBus({
    openDataStream: (hostId, target, meta, opts) =>
      client.openDataStream(hostId, target, meta, opts),
    permissions: options.clientPermissions,
    socketDir: path.join(dir, 's-c'),
    log,
  })

  cleanups.push(async () => {
    await clientBus.dispose()
    await hostBus.dispose()
    await client.stop()
    await server.stop('stopping')
    await rm(dir, { recursive: true, force: true })
  })

  return { dir, server, client, hostRouter, hostBus, clientBus, knownHost, logs }
}

function makePermissions(
  grants: Record<string, { enabled: boolean; permissions: readonly string[] }>,
): PluginPermissionChecker {
  return {
    isEnabled: (pluginId) => grants[pluginId]?.enabled === true,
    hasPermission: (pluginId, permission) =>
      grants[pluginId]?.enabled === true && grants[pluginId]!.permissions.includes(permission),
  }
}

describe('二进制帧协议编解码与安全校验', () => {
  it('支持任意字节拆包粘包解码并拒绝非法魔数、版本或超限载荷', () => {
    const decoder = new PluginStreamFrameDecoder()
    const payload = randomBytes(512)
    const f1 = encodeBusFrame({
      type: PluginStreamFrameType.DATA,
      streamId: 1,
      payload,
    })
    const f2 = encodeBusFrame({
      type: PluginStreamFrameType.END,
      streamId: 1,
      payload: new Uint8Array(0),
    })
    const merged = concatBytes([f1, f2])

    // 按每 7 字节切碎输入，验证精确重组
    const decoded: PluginStreamFrame[] = []
    for (let i = 0; i < merged.length; i += 7) {
      const res = decoder.push(merged.subarray(i, i + 7))
      expect(res.ok).toBe(true)
      if (res.ok) decoded.push(...res.frames)
    }
    expect(decoded).toHaveLength(2)
    expect(decoded[0]!.type).toBe(PluginStreamFrameType.DATA)
    expect(Buffer.from(decoded[0]!.payload).equals(payload)).toBe(true)
    expect(decoded[1]!.type).toBe(PluginStreamFrameType.END)

    // 伪造超限帧长度头：收到 12 字节头即刻拦截，防止内存耗尽
    const badLenHeader = new Uint8Array(PLUGIN_STREAM_FRAME_HEADER_BYTES)
    badLenHeader[0] = 0x4b
    badLenHeader[1] = 0x53
    badLenHeader[2] = 1
    badLenHeader[3] = PluginStreamFrameType.DATA
    new DataView(badLenHeader.buffer).setUint32(4, 1, false)
    new DataView(badLenHeader.buffer).setUint32(8, MAX_BUS_FRAME_PAYLOAD_BYTES + 1, false)
    const badRes = new PluginStreamFrameDecoder().push(badLenHeader)
    expect(badRes).toMatchObject({ ok: false, code: 'frame_too_large' })
  })
})

describe('Tier 3 本地 Unix Socket 安全认证、0600 权限与端到端二进制流桥接', () => {
  it('校验 0600 权限、拒绝错误令牌、接受正确 32 字节一次性令牌并拒绝二次重放，停止后删除 socket 文件', async () => {
    const perms = makePermissions({
      'sh.kettu.native-a': { enabled: true, permissions: ['remote.stream'] },
    })
    const env = await setupEndToEndPair({ clientPermissions: perms, hostPermissions: perms })
    const binding = await env.hostBus.bindNativePluginSocket('sh.kettu.native-a')

    // 1. POSIX 上必须为 0600 权限
    if (process.platform !== 'win32') {
      const info = await stat(binding.socketPath)
      expect(info.mode & 0o777).toBe(0o600)
    }
    expect(binding.token.byteLength).toBe(PLUGIN_STREAM_TOKEN_BYTES)

    // 2. 错误令牌 -> 连接被宿主立即销毁关闭
    const badToken = Buffer.from(binding.token)
    badToken[0] = badToken[0]! ^ 0xff
    const badSocketClosed = await new Promise<boolean>((resolve) => {
      const sock = net.createConnection(binding.socketPath)
      let receivedAny = false
      sock.on('error', () => {})
      sock.on('data', () => {
        receivedAny = true
      })
      sock.on('connect', () => {
        sock.write(badToken)
      })
      sock.on('close', () => resolve(!receivedAny))
    })
    expect(badSocketClosed).toBe(true)
    expect(binding.connected).toBe(false)

    // 3. 正确 32 字节令牌 -> 认证成功并建立会话
    const validClient = await FakeNativePluginSocketClient.connect(
      binding.socketPath,
      binding.token,
    )
    // 等待宿主侧完成 32 字节令牌校验
    await new Promise((resolve) => setTimeout(resolve, 30))
    expect(binding.connected).toBe(true)

    // 4. 用同一正确令牌再次重放连接 -> 被宿主立即销毁拒绝
    const replayRejected = await new Promise<boolean>((resolve) => {
      const sock = net.createConnection(binding.socketPath)
      let receivedAny = false
      sock.on('error', () => {})
      sock.on('data', () => {
        receivedAny = true
      })
      sock.on('connect', () => {
        sock.write(Buffer.from(binding.token))
      })
      sock.on('close', () => resolve(!receivedAny))
    })
    expect(replayRejected).toBe(true)

    validClient.close()

    // 5. dispose 后彻底删除磁盘上的 socket 文件
    await binding.dispose()
    if (process.platform !== 'win32') {
      expect(existsSync(binding.socketPath)).toBe(false)
    }
  })

  it.each([
    ['', {}],
    ['（每帧立即写出）', { writesAtOnce: true }],
  ])(
    '经真实 DataLaneRouter/StreamMux 完成 Tier 3 二进制流双向传输、信用背压、半关闭与取消%s',
    async (_, options) => {
      const pluginId = 'sh.kettu.drop-helper'
      const perms = makePermissions({
        [pluginId]: { enabled: true, permissions: ['remote.stream'] },
      })
      const env = await setupEndToEndPair({ clientPermissions: perms, hostPermissions: perms })

      const hostBinding = await env.hostBus.bindNativePluginSocket(pluginId, options)
      const clientBinding = await env.clientBus.bindNativePluginSocket(pluginId, options)

      const hostPlugin = await FakeNativePluginSocketClient.connect(
        hostBinding.socketPath,
        hostBinding.token,
      )
      const clientPlugin = await FakeNativePluginSocketClient.connect(
        clientBinding.socketPath,
        clientBinding.token,
      )
      cleanups.push(async () => {
        hostPlugin.close()
        clientPlugin.close()
      })

      // 1. 客户端本地 Tier 3 插件发起出向 OPEN（小初始接收窗口 16 KiB 用于验证 CREDIT 背压）
      const clientStreamId = 1
      const smallWindow = 16 * 1024
      clientPlugin.send({
        type: PluginStreamFrameType.OPEN,
        streamId: clientStreamId,
        payload: encodeOpenPayload({
          hostId: env.knownHost.id,
          channel: 'bulk-file',
          initWindow: smallWindow,
          meta: { filename: 'archive.bin' },
        }),
      })

      // 2. 宿主本地 Tier 3 插件收到入站 OPEN（偶数流 ID）并回复 ACK（窗口 32 KiB）
      const hostOpen = await hostPlugin.nextFrame((f) => f.type === PluginStreamFrameType.OPEN)
      expect(hostOpen.streamId % 2).toBe(0)
      const hostOpenPayload = decodeOpenPayload(hostOpen.payload)!
      expect(hostOpenPayload.channel).toBe('bulk-file')
      expect(hostOpenPayload.meta).toEqual({ filename: 'archive.bin' })
      expect(hostOpenPayload.via).toBe('direct')

      const hostWindow = 32 * 1024
      hostPlugin.send({
        type: PluginStreamFrameType.ACK,
        streamId: hostOpen.streamId,
        payload: encodeAckPayload({ ok: true, initWindow: hostWindow }),
      })

      // 3. 客户端插件收到 ACK，携带远端通告的初始发送信用
      const clientAck = await clientPlugin.nextFrame((f) => f.type === PluginStreamFrameType.ACK)
      expect(clientAck.streamId).toBe(clientStreamId)
      const clientAckPayload = decodeAckPayload(clientAck.payload)!
      expect(clientAckPayload).toEqual({ ok: true, initWindow: hostWindow })

      // 4. 客户端向宿主发送 128 KiB 原始二进制数据（大于 32 KiB 窗口，必须经由 CREDIT 信用背压驱动完成）
      const uploadBytes = randomBytes(128 * 1024)
      const receivedOnHost: Uint8Array[] = []
      let creditsReceivedByClient = 0

      const hostReceiverTask = (async () => {
        for (;;) {
          const frame = await hostPlugin.nextFrame((f) => f.streamId === hostOpen.streamId)
          if (frame.type === PluginStreamFrameType.DATA) {
            receivedOnHost.push(frame.payload)
            // 宿主插件消费后下发 CREDIT，推动远端 Data Lane 信用补充
            hostPlugin.send({
              type: PluginStreamFrameType.CREDIT,
              streamId: hostOpen.streamId,
              payload: encodeCreditPayload(frame.payload.byteLength),
            })
            continue
          }
          if (frame.type === PluginStreamFrameType.END) {
            break
          }
          throw new Error(`Unexpected frame on host: ${frame.type}`)
        }
      })()

      let sendCredit = hostWindow
      const chunkSize = 16 * 1024
      for (let offset = 0; offset < uploadBytes.byteLength; offset += chunkSize) {
        const slice = uploadBytes.subarray(
          offset,
          Math.min(uploadBytes.byteLength, offset + chunkSize),
        )
        while (sendCredit < slice.byteLength) {
          const creditFrame = await clientPlugin.nextFrame(
            (f) => f.streamId === clientStreamId && f.type === PluginStreamFrameType.CREDIT,
          )
          const add = decodeCreditPayload(creditFrame.payload)!
          creditsReceivedByClient += add
          sendCredit += add
        }
        sendCredit -= slice.byteLength
        clientPlugin.send({
          type: PluginStreamFrameType.DATA,
          streamId: clientStreamId,
          payload: slice,
        })
      }

      // 客户端发送半关闭 END，随后宿主仍应能通过相反方向回传二进制响应（全双工半关闭）
      clientPlugin.send({
        type: PluginStreamFrameType.END,
        streamId: clientStreamId,
        payload: new Uint8Array(0),
      })

      await hostReceiverTask
      const uploadedFull = concatBytes(receivedOnHost)
      expect(uploadedFull.byteLength).toBe(uploadBytes.byteLength)
      expect(sha256(uploadedFull)).toBe(sha256(uploadBytes))
      expect(creditsReceivedByClient).toBeGreaterThanOrEqual(uploadBytes.byteLength - hostWindow)

      // 5. 反向流：宿主在收到客户端 END 后继续发回 48 KiB 响应并随后半关闭
      const replyBytes = randomBytes(48 * 1024)
      const receivedOnClient: Uint8Array[] = []
      const clientReceiverTask = (async () => {
        for (;;) {
          const frame = await clientPlugin.nextFrame((f) => f.streamId === clientStreamId)
          if (frame.type === PluginStreamFrameType.CREDIT) continue
          if (frame.type === PluginStreamFrameType.DATA) {
            receivedOnClient.push(frame.payload)
            clientPlugin.send({
              type: PluginStreamFrameType.CREDIT,
              streamId: clientStreamId,
              payload: encodeCreditPayload(frame.payload.byteLength),
            })
            continue
          }
          if (frame.type === PluginStreamFrameType.END) break
          throw new Error(`Unexpected frame on client: ${frame.type}`)
        }
      })()

      let hostSendCredit = smallWindow
      for (let offset = 0; offset < replyBytes.byteLength; offset += 8 * 1024) {
        const slice = replyBytes.subarray(
          offset,
          Math.min(replyBytes.byteLength, offset + 8 * 1024),
        )
        while (hostSendCredit < slice.byteLength) {
          const creditFrame = await hostPlugin.nextFrame(
            (f) => f.streamId === hostOpen.streamId && f.type === PluginStreamFrameType.CREDIT,
          )
          hostSendCredit += decodeCreditPayload(creditFrame.payload)!
        }
        hostSendCredit -= slice.byteLength
        hostPlugin.send({
          type: PluginStreamFrameType.DATA,
          streamId: hostOpen.streamId,
          payload: slice,
        })
      }
      hostPlugin.send({
        type: PluginStreamFrameType.END,
        streamId: hostOpen.streamId,
        payload: new Uint8Array(0),
      })

      await clientReceiverTask
      expect(sha256(concatBytes(receivedOnClient))).toBe(sha256(replyBytes))

      // 6. 验证 CANCEL 传播：再开一条流 3，宿主发送 CANCEL 后客户端立刻收到 CANCEL
      clientPlugin.send({
        type: PluginStreamFrameType.OPEN,
        streamId: 3,
        payload: encodeOpenPayload({ hostId: env.knownHost.id, channel: 'cancel-test' }),
      })
      const open2 = await hostPlugin.nextFrame((f) => f.type === PluginStreamFrameType.OPEN)
      hostPlugin.send({
        type: PluginStreamFrameType.ACK,
        streamId: open2.streamId,
        payload: encodeAckPayload({ ok: true, initWindow: 32 * 1024 }),
      })
      await clientPlugin.nextFrame((f) => f.streamId === 3 && f.type === PluginStreamFrameType.ACK)

      hostPlugin.send({
        type: PluginStreamFrameType.CANCEL,
        streamId: open2.streamId,
        payload: encodeErrorPayload({ code: 'conflict', message: 'Aborted by remote plugin' }),
      })
      const cancelOnClient = await clientPlugin.nextFrame(
        (f) => f.streamId === 3 && f.type === PluginStreamFrameType.CANCEL,
      )
      expect(cancelOnClient.type).toBe(PluginStreamFrameType.CANCEL)
    },
  )
})

describe('严格跨插件命名空间隔离与权限校验', () => {
  it('阻止跨插件访问（forbidden）、缺失权限（forbidden）与无监听器（not_found）', async () => {
    const perms = makePermissions({
      'plugin-a': { enabled: true, permissions: ['remote.stream'] },
      'plugin-b': { enabled: true, permissions: ['remote.stream'] },
      'plugin-no-perm': { enabled: true, permissions: ['remote.hosts'] },
      'plugin-disabled': { enabled: false, permissions: ['remote.stream', 'remote.hosts'] },
    })
    const env = await setupEndToEndPair({ clientPermissions: perms, hostPermissions: perms })

    // 1. 出向显式指定其他 pluginId -> 立即以 forbidden 拒绝
    await expect(
      env.clientBus.openStream('plugin-a', env.knownHost.id, 'ch', {
        targetPluginId: 'plugin-b',
      }),
    ).rejects.toMatchObject({ code: 'forbidden' })

    // 2. Tier 3 绑定到 plugin-a 的本地套接字尝试伪造 pluginId='plugin-b' -> ACK 拒绝 forbidden
    const bindingA = await env.clientBus.bindNativePluginSocket('plugin-a')
    const clientA = await FakeNativePluginSocketClient.connect(bindingA.socketPath, bindingA.token)
    cleanups.push(async () => clientA.close())

    clientA.send({
      type: PluginStreamFrameType.OPEN,
      streamId: 1,
      payload: encodeOpenPayload({
        hostId: env.knownHost.id,
        pluginId: 'plugin-b',
        channel: 'steal',
      }),
    })
    const forgedAck = await clientA.nextFrame((f) => f.type === PluginStreamFrameType.ACK)
    expect(decodeAckPayload(forgedAck.payload)).toMatchObject({
      ok: false,
      error: { code: 'forbidden' },
    })

    // 3. 缺失 remote.stream 权限或插件被禁用 -> 出向开流拒绝 forbidden
    await expect(
      env.clientBus.openStream('plugin-no-perm', env.knownHost.id, 'ch'),
    ).rejects.toMatchObject({ code: 'forbidden' })
    await expect(
      env.clientBus.openStream('plugin-disabled', env.knownHost.id, 'ch'),
    ).rejects.toMatchObject({ code: 'forbidden' })

    // 4. 远端主机侧权限拦截：即使客户端伪造裸 Data Lane 目标为无权限或禁用插件，主机侧路由器必须拒绝 forbidden
    await expect(
      env.client.openDataStream(env.knownHost.id, {
        kind: 'plugin',
        pluginId: 'plugin-no-perm',
        channel: 'ch',
      }),
    ).rejects.toMatchObject({ code: 'forbidden' })
    await expect(
      env.client.openDataStream(env.knownHost.id, {
        kind: 'plugin',
        pluginId: 'plugin-disabled',
        channel: 'ch',
      }),
    ).rejects.toMatchObject({ code: 'forbidden' })

    // 5. 远端插件已启用并有 remote.stream 权限但尚未注册任何监听器 -> 拒绝 not_found
    await expect(
      env.clientBus.openStream('plugin-a', env.knownHost.id, 'unregistered'),
    ).rejects.toMatchObject({ code: 'not_found' })
  })
})
