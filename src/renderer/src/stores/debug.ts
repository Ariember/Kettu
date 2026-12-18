import { create } from 'zustand'
import { DEBUG_OFF, type DebugStatus } from '@shared/debug'

/** The connected host's debug status, updated with its diagnostics. */
export const useDebugStore = create<{ status: DebugStatus }>()(() => ({ status: DEBUG_OFF }))
