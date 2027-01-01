// End-to-end WebRTC P2P integration tests using real `node-datachannel` on localhost:
// - Single `RTCPeerConnection` dual-channel sharing (`kettu` + `kettu-data`).

import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  P2P_DATA_LABEL,
  P2P_LABEL,
  PeerAnswers,
  PeerOffer,
  type P2pChannelLabel,
  type P2pMessage,
  type PeerSystem,
  type RtcPeerConnection,
} from '@shared/remote/p2p'
import type { Transport } from '@shared/remote/transport'
import { loadPeers } from './peers'

const log = (): void => {}
const cleanups: (() => Promise<void> | void)[] = []

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup()
})

async function localPeerSystem(): Promise<PeerSystem & { peers: RtcPeerConnection[] }> {
  const create = await loadPeers(log)
  if (!create) throw new Error('node-datachannel failed to load on this host')
  const peers: RtcPeerConnection[] = []
  cleanups.push(() => {
    for (const pc of peers) {
      try {
        pc.close()
      } catch {
        // Ignore already-closed peer connections.
      }
    }
  })
  return {
    peers,
    stun: () => [],
    create: (config) => {
      const pc = create(config)
      peers.push(pc)
      return pc
    },
  }
}

describe('Real WebRTC P2P DataChannel integration (node-datachannel)', () => {
  it('opens kettu and kettu-data channels over a single RTCPeerConnection', async () => {
    const [deviceSide, hostSide] = await Promise.all([localPeerSystem(), localPeerSystem()])
    let offer!: PeerOffer
    const accepted: Array<{ transport: Transport; label: P2pChannelLabel }> = []
    const firstAccepted = new Promise<Transport>((resolve) => {
      const answers = new PeerAnswers({
        system: hostSide,
        send: (msg) => queueMicrotask(() => offer.signal(msg)),
        accept: (transport, label) => {
          accepted.push({ transport, label })
          if (accepted.length === 1) resolve(transport)
        },
      })
      cleanups.push(() => answers.close())
      offer = new PeerOffer({
        system: deviceSide,
        label: P2P_LABEL,
        send: (msg: P2pMessage) => queueMicrotask(() => answers.signal(msg)),
      })
    })

    const [deviceCtrl, hostCtrl] = await Promise.all([offer.opened, firstAccepted])
    cleanups.push(() => {
      deviceCtrl.close()
      hostCtrl.close()
    })
    expect(accepted[0]!.label).toBe(P2P_LABEL)
    expect(offer.isReusable).toBe(true)

    // Open a second ordered DataChannel (`kettu-data`) on the EXACT same RTCPeerConnection!
    const deviceData = await offer.openChannel(P2P_DATA_LABEL)
    await vi.waitFor(() => expect(accepted).toHaveLength(2), { timeout: 10_000 })
    const hostData = accepted[1]!.transport
    cleanups.push(() => {
      deviceData.close()
      hostData.close()
    })
    expect(accepted[1]!.label).toBe(P2P_DATA_LABEL)
    expect(deviceSide.peers).toHaveLength(1)
    expect(hostSide.peers).toHaveLength(1)

    const got = new Promise<Uint8Array>((resolve) => {
      hostData.onMessage((bytes) => resolve(bytes))
    })
    deviceData.send(Uint8Array.of(9, 8, 7, 6))
    expect(Array.from(await got)).toEqual([9, 8, 7, 6])
  }, 15_000)
})
