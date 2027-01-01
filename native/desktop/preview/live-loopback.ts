// Only the managed worker reads invitations from the desktop's private pipe.
// A remote workspace and ordinary client requests never enter this path.
import { createConnection, isIP, type Socket } from 'node:net'
import type { BrokerPorts } from '../../../src/agent-host/artifacts/service'
import { writeLog } from '@shared/log/process-log'

const port = (n: unknown): n is number =>
  typeof n === 'number' && Number.isSafeInteger(n) && n > 0 && n <= 65_535
const secret = (s: unknown): s is string => typeof s === 'string' && /^[A-Za-z0-9_-]{43}$/.test(s)

export interface DirectResume {
  port: number
  connections: { port: number; nonce: string; peer: string; local: string }[]
  sharing?: { revision: number; sha256: string }
}

export function validateDirect(value: DirectResume): void {
  if (
    !value ||
    !port(value.port) ||
    value.port < 1024 ||
    (value.sharing !== undefined &&
      (!value.sharing ||
        !Number.isSafeInteger(value.sharing.revision) ||
        value.sharing.revision <= 0 ||
        typeof value.sharing.sha256 !== 'string' ||
        !/^[a-f0-9]{64}$/.test(value.sharing.sha256))) ||
    !Array.isArray(value.connections) ||
    value.connections.length > 64 ||
    value.connections.some(
      (entry) =>
        !entry ||
        !port(entry.port) ||
        !secret(entry.nonce) ||
        !isIP(entry.peer) ||
        !isIP(entry.local),
    )
  ) {
    throw new Error('Invalid desktop remote handoff')
  }
}

export function acceptDirect(
  state: DirectResume,
  accept: (socket: Socket, peer: string, local: string, port: number) => void,
): void {
  validateDirect(state)
  for (const entry of state.connections) {
    rendezvous(entry.port, entry.nonce, (socket) =>
      accept(socket, entry.peer, entry.local, state.port),
    )
  }
}

export function validateLoopback(value: BrokerPorts): void {
  if (!value || !port(value.port) || !secret(value.key)) {
    throw new Error('Invalid desktop bridge')
  }
  const external = value.external
  if (
    external !== undefined &&
    (!external ||
      !port(external.port) ||
      external.port === value.port ||
      (external.configured !== 0 &&
        (external.configured !== external.port || external.configured < 1024)))
  ) {
    throw new Error('Invalid desktop listener')
  }
}

export function acceptLoopback(
  line: string,
  accept: (socket: Socket, external: boolean) => void,
): void {
  const invite = JSON.parse(line) as Record<string, unknown>
  const { nonce, external } = invite
  if (
    invite.op !== 'localSocket' ||
    !port(invite.port) ||
    typeof external !== 'boolean' ||
    !secret(nonce)
  ) {
    throw new Error('Invalid desktop socket')
  }
  rendezvous(invite.port, nonce, (socket) => accept(socket, external))
}

function rendezvous(port: number, nonce: string, accept: (socket: Socket) => void): void {
  const socket = createConnection({ host: '127.0.0.1', port })
  socket.on('error', () => {
    writeLog('warn', 'live-host', 'desktop_socket_failed')
    socket.destroy()
  })
  socket.once('connect', () => {
    socket.write(nonce)
    accept(socket)
  })
}
