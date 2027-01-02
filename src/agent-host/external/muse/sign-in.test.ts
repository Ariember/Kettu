import type { ChildProcess } from 'node:child_process'
import { EventEmitter } from 'node:events'
import { PassThrough } from 'node:stream'
import { describe, expect, it } from 'vitest'
import { ExternalError } from '../types'
import { NoBrowserError, signInToMuse } from './sign-in'

describe('Muse browser sign-in', () => {
  it.each([
    { stdout: '{"error":"browser not found, private details"}', stderr: '', error: NoBrowserError },
    { stdout: '', stderr: 'login failed, private details', error: ExternalError },
    { stdout: '{"message":"login failed, private details"}', stderr: '', error: ExternalError },
  ])(
    'classifies $error.name without returning helper output',
    async ({ stdout, stderr, error }) => {
      const child = Object.assign(new EventEmitter(), {
        stdout: new PassThrough(),
        stderr: new PassThrough(),
      })
      const login = signInToMuse({
        program: 'mused.exe',
        folder: 'test',
        env: {},
        browser: null,
        signal: new AbortController().signal,
        spawn: () => child as unknown as ChildProcess,
      })
      child.stdout.end(stdout)
      child.stderr.end(stderr)
      child.emit('close', 1)
      await expect(login).rejects.toBeInstanceOf(error)
      await expect(login).rejects.not.toThrow('private details')
    },
  )
})
