import { onTestFinished, vi } from 'vitest'
import * as atomic from '../../host-services/atomic-write'

// Windows ignores directory write bits. Fail only the requested file's rename so that
// the real temporary write, cleanup, queue and recovery still run on every platform.
export function denyAtomicWrite(file: string): () => void {
  const replace = atomic.replaceFile
  const deny = async () => {
    throw Object.assign(new Error('EACCES: permission denied, rename'), {
      code: 'EACCES',
      syscall: 'rename',
      dest: file,
    })
  }
  const spy = vi
    .spyOn(atomic, 'replaceFile')
    .mockImplementation((target, contents, rename, mode) =>
      replace(target, contents, target === file ? deny : rename, mode),
    )
  const restore = () => spy.mockRestore()
  onTestFinished(restore)
  return restore
}
