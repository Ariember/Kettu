import type { Patch } from '@shared/thread'
import type { SessionTimings } from './deps'

/** 判断补丁是否属于可按低频合批的纯流式文本/输出增量。 */
export function isStreamOnlyPatch(patch: Patch): boolean {
  return patch.op === 'entry.appendText' || patch.op === 'entry.appendOutput'
}

/** 计算待发队列的推送节流模式与间隔：纯流式增量对齐前端 32ms 步进，其余变更维持 `flushMs` 即时响应。 */
export function patchFlushPolicy(
  patches: readonly Patch[],
  timings: Pick<SessionTimings, 'flushMs' | 'streamFlushMs'>,
  streamPrefix = 0,
): { mode: 'normal' | 'stream'; intervalMs: number } {
  if (timings.streamFlushMs > timings.flushMs && patches.length > 0) {
    for (let i = streamPrefix; i < patches.length; i++) {
      if (!isStreamOnlyPatch(patches[i]!)) return { mode: 'normal', intervalMs: timings.flushMs }
    }
    return { mode: 'stream', intervalMs: timings.streamFlushMs }
  }
  return { mode: 'normal', intervalMs: timings.flushMs }
}
