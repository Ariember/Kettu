// Local development entry. The stdio pipe is private to this GPUI process.
import process from 'node:process'
import { createRedactor } from '@shared/log/redact'
import { LiveClient } from './live-client'
import type { LiveResponse } from './live-protocol'
import { startLiveService } from './live-service'

// A 1 MiB editable file can expand sixfold when escaped as JSON. Leave room
// for the selected directory, relative path and the versioned envelope.
const MAX_LINE = 7 * 1024 * 1024
const redact = createRedactor()

function encode(frame: LiveResponse): string {
  return (
    JSON.stringify(frame, (_key, value: unknown) =>
      typeof value === 'string' ? redact(value) : value,
    ) + '\n'
  )
}

export async function startLiveHost(): Promise<void> {
  let client: LiveClient | undefined
  let service: Awaited<ReturnType<typeof startLiveService>> | undefined
  let stopped = false
  let failed = false
  function stop(): void {
    stopped = true
    process.stdin.destroy()
  }
  function write(frame: LiveResponse): void {
    if (!stopped) process.stdout.write(encode(frame))
  }
  process.stdout.once('error', () => {
    failed = true
    stop()
  })
  process.stdin.once('end', stop)
  for (const signal of ['SIGTERM', 'SIGINT', 'SIGHUP', 'SIGBREAK'] as const) {
    process.once(signal, stop)
  }

  try {
    const locale = process.argv[2]
    if (locale !== undefined && locale !== 'zh-CN' && locale !== 'en') {
      throw new Error('Unsupported desktop locale')
    }
    service = await startLiveService((event) => client?.receive(event), locale)
    if (stopped) return
    client = new LiveClient(service.port, write, service.runtime)
    await client.start()
    if (stopped) return
    // Serve workspace requests while CLI discovery runs. A failed discovery must
    // still report the startup error, never an empty list of installed agents.
    void client.loadAgents().catch(() => {
      if (stopped) return
      failed = true
      write({ v: 1, op: 'error', error: 'host_start_failed' })
      stop()
    })
    process.stdin.setEncoding('utf8')
    let buffered = ''
    for await (const chunk of process.stdin) {
      if (stopped) break
      buffered += chunk
      let nl = buffered.indexOf('\n')
      while (nl >= 0 && nl <= MAX_LINE) {
        client.processLine(buffered.slice(0, nl))
        buffered = buffered.slice(nl + 1)
        nl = buffered.indexOf('\n')
      }
      if (buffered.length > MAX_LINE) {
        write({ v: 1, op: 'error', error: 'invalid_request' })
        failed = true
        break
      }
    }
  } catch (error) {
    if (!stopped) {
      failed = true
      const busy = error instanceof Error && 'code' in error && error.code === 'profile_busy'
      write({ v: 1, op: 'error', error: busy ? 'profile_busy' : 'host_start_failed' })
    }
  } finally {
    stopped = true
    try {
      await client?.close()
    } catch {
      failed = true
    }
    try {
      await service?.close()
    } catch {
      failed = true
    }
    // Flush the final frame before exiting, including when startup failed.
    if (process.stdout.writable) {
      await new Promise<void>((resolve) => process.stdout.write('', () => resolve()))
    }
    process.exit(failed ? 1 : 0)
  }
}
