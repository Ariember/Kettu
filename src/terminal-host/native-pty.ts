import { StringDecoder } from 'node:string_decoder'
import { hostKernel } from '../agent-host/native-kernel'
import type { PtySpawn } from './terminals'

// Let the host report a missing or incompatible addon at warm-up.
export async function loadNativePty(): Promise<PtySpawn> {
  hostKernel()
  return spawnNativePty
}

// The manager attaches both listeners in the same microtask, before the first
// native callback. Decode a split UTF-8 scalar only after its last byte arrives.
const spawnNativePty: PtySpawn = async (file, args, { cwd, env, cols, rows }) => {
  const handle = await hostKernel().spawnPty(file, args, cwd, env, cols, rows)
  const decoder = new StringDecoder('utf8')
  const output = new Set<(data: string) => void>()
  const exits = new Set<(event: { exitCode: number }) => void>()
  handle.listen((event) => {
    const data = typeof event === 'number' ? decoder.end() : decoder.write(event)
    if (data) for (const listener of output) listener(data)
    if (typeof event === 'number') {
      for (const listener of exits) listener({ exitCode: event })
      exits.clear()
      output.clear()
    }
  })
  return {
    pid: handle.pid,
    ptsName: handle.ptsName ?? undefined,
    get process() {
      return handle.process ?? file
    },
    onData(listener) {
      output.add(listener)
      return { dispose: () => output.delete(listener) }
    },
    onExit(listener) {
      exits.add(listener)
      return { dispose: () => exits.delete(listener) }
    },
    write: (text) => handle.write(text),
    resize: (width, height) => handle.resize(width, height),
    pause: () => handle.pause(),
    resume: () => handle.resume(),
    kill: () => handle.kill(),
  }
}
