// Type definitions for the native Rust send-deduplication ledger exposed on HostKernel.

export interface NativeSentRecord {
  scope: string
  id: string
  answer: string | null
  at: number
}

export interface NativeSendClaim {
  kind: 'completed' | 'in_flight' | 'claimed'
  answer?: string | null
  flightId?: number
}

export interface NativeSendStatus {
  kind: 'completed' | 'in_flight' | 'missing'
  flightId?: number
}

export interface NativeSendCompleted {
  found: boolean
  answer?: string | null
}

export interface NativeSendLedgerHandle {
  restore(records: NativeSentRecord[], now: number): number
  claim(scope: string, id: string, now: number): NativeSendClaim
  complete(flightId: number, answer: string | null, now: number): boolean
  fail(flightId: number): boolean
  status(scope: string, id: string, now: number): NativeSendStatus
  getCompleted(scope: string, id: string, now: number): NativeSendCompleted
  deleteCompleted(scope: string, id: string): boolean
  forgetScope(scope: string): boolean
  exportJson(): string
}

export interface SendLedgerKernel {
  NativeSendLedger: new (keptMs?: number, keptMax?: number) => NativeSendLedgerHandle
}
