// Debug mode: one run of Kettu, or of the daemon, with debugging ports open on 127.0.0.1 only.
// The ports have no authentication, so a run never opens one without saying so.

/** The only address a debugging port listens on. */
export const DEBUG_HOST = '127.0.0.1'

/** The file in the log folder that lists a debug run's ports, for scripts and agents. */
export const DEBUG_PORTS_FILE = 'debug-ports.json'

/** A debug run's ports, as Settings › Advanced and the ports file list them. */
export interface DebugStatus {
  on: boolean
  /**
   * The renderer's Chrome DevTools Protocol port: 'pipe' when it is a pipe, 'failed' when Chromium
   * never said it listens, as when the port is taken, and null until known.
   */
  cdp: number | 'pipe' | 'failed' | null
  /** Each process's Node.js inspector, by process name: main, agent-host and so on. */
  inspectors: { name: string; url: string }[]
  /** The ports file, or null outside a debug run. */
  file: string | null
}

export const DEBUG_OFF: DebugStatus = { on: false, cdp: null, inspectors: [], file: null }
