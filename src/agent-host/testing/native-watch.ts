import type {
  NativeWatchEvent,
  NativeWatchFilter,
  NativeWatchHandle,
  NativeWatchKernel,
  NativeWatchOptions,
  NativeWatchTarget,
} from '../native-watch'

interface FakeNativeHandle {
  options: NativeWatchOptions
  targetUpdates: NativeWatchTarget[][]
  filterUpdates: Array<NativeWatchFilter | null | undefined>
  closed: boolean
  emit(event: NativeWatchEvent): void
}

export function createFakeNativeKernel(
  onOpen?: (call: number, options: NativeWatchOptions) => Promise<void> | void,
) {
  const handles: FakeNativeHandle[] = []
  let calls = 0
  const kernel: NativeWatchKernel = {
    async openWatch(options) {
      const index = ++calls
      if (onOpen) await onOpen(index, options)
      let listener: ((event: NativeWatchEvent) => void) | null = null
      const state: FakeNativeHandle = {
        options,
        targetUpdates: [],
        filterUpdates: [],
        closed: false,
        emit(event) {
          listener?.(event)
        },
      }
      handles.push(state)
      const handle: NativeWatchHandle = {
        listen(cb) {
          listener = cb
        },
        async updateTargets(targets) {
          state.targetUpdates.push(targets)
        },
        updateFilter(filter) {
          state.filterUpdates.push(filter)
        },
        async close() {
          state.closed = true
        },
      }
      return handle
    },
  }
  return { kernel, handles }
}
