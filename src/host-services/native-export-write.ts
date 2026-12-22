// Native host-kernel bridge for atomic export file writes, copies, and chunked streams.
// All staging, mode preservation, fsync, Windows rename retries, and rollback cleanup run
// on the Rust host kernel worker pool without a duplicate JS filesystem implementation.

import { hostKernel } from '../agent-host/native-kernel'

export interface NativeExportStreamHandle {
  writeChunk(chunk: Buffer): Promise<void>
  commit(): Promise<void>
  abort(): Promise<void>
  cancel(): void
  readonly bytesWritten: number
}

export interface NativeExportWriteCancel {
  cancel(): void
  writeFile(targetPath: string, data: Buffer): Promise<void>
  copyFile(sourcePath: string, targetPath: string): Promise<void>
  openStream(targetPath: string): Promise<NativeExportStreamHandle>
}

export interface NativeExportWriteKernel {
  createExportWriteCancel(): NativeExportWriteCancel
  writeExportFileAtomic(targetPath: string, data: Buffer): Promise<void>
  copyExportFileAtomic(sourcePath: string, targetPath: string): Promise<void>
  openExportStream(targetPath: string): Promise<NativeExportStreamHandle>
}

export function createExportWriteCancel(): NativeExportWriteCancel {
  return hostKernel().createExportWriteCancel()
}

export function nativeWriteExportFileAtomic(targetPath: string, data: Buffer): Promise<void> {
  return hostKernel().writeExportFileAtomic(targetPath, data)
}

export function nativeCopyExportFileAtomic(sourcePath: string, targetPath: string): Promise<void> {
  return hostKernel().copyExportFileAtomic(sourcePath, targetPath)
}

export function nativeOpenExportStream(targetPath: string): Promise<NativeExportStreamHandle> {
  return hostKernel().openExportStream(targetPath)
}
