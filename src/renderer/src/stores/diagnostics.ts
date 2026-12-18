import { create } from 'zustand'
import { DEBUG_OFF } from '@shared/debug'
import type { DiagnosticsStatus } from '@shared/remote/host-admin'
import { useDebugStore } from './debug'
import { useReportStore } from './report'

export interface DiagnosticsStore {
  /** Current diagnostics state of this scope's host; null until loaded or on older hosts. */
  status: DiagnosticsStatus | null
}

export const useLocalDiagnosticsStore = create<DiagnosticsStore>()(() => ({ status: null }))

/** Updates the web client's diagnostics, debug marker and recording pill together. */
export function receiveWebDiagnostics(status: DiagnosticsStatus | null): void {
  useLocalDiagnosticsStore.setState({ status })
  useDebugStore.setState({ status: status?.debug ?? DEBUG_OFF })
  useReportStore.setState({ recording: status?.recording ?? null })
}
