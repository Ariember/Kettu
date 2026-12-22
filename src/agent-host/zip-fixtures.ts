import { crc32, deflateRawSync } from 'node:zlib'
import { vi } from 'vitest'
import { hostKernel } from './native-kernel'

export interface RawZipEntry {
  name: string
  data: Buffer
  /** Declared uncompressed size override for testing forged headers. */
  size?: number
  /** Declared CRC-32 override for testing checksum failures. */
  crc?: number
}

/** Builds a raw deflated ZIP buffer whose declared sizes and CRCs can be overridden. */
export function rawZip(entries: RawZipEntry[]): Buffer {
  const locals: Buffer[] = []
  const centrals: Buffer[] = []
  let offset = 0
  for (const entry of entries) {
    const name = Buffer.from(entry.name)
    const packed = deflateRawSync(entry.data)
    const crc = entry.crc ?? crc32(entry.data)
    const size = entry.size ?? entry.data.byteLength
    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt16LE(8, 8)
    local.writeUInt32LE(crc >>> 0, 14)
    local.writeUInt32LE(packed.byteLength, 18)
    local.writeUInt32LE(size, 22)
    local.writeUInt16LE(name.byteLength, 26)
    const central = Buffer.alloc(46)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE((3 << 8) | 20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt16LE(8, 10)
    central.writeUInt32LE(crc >>> 0, 16)
    central.writeUInt32LE(packed.byteLength, 20)
    central.writeUInt32LE(size, 24)
    central.writeUInt16LE(name.byteLength, 28)
    central.writeUInt32LE((0o100644 << 16) >>> 0, 38)
    central.writeUInt32LE(offset, 42)
    locals.push(local, name, packed)
    centrals.push(central, name)
    offset += local.byteLength + name.byteLength + packed.byteLength
  }
  const directory = Buffer.concat(centrals)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(entries.length, 8)
  end.writeUInt16LE(entries.length, 10)
  end.writeUInt32LE(directory.byteLength, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...locals, directory, end])
}

/** Builds an MCPB trailing signature block: marks around a uint32le length and signature bytes. */
export function mcpbSignatureBlock(signature: Buffer): Buffer {
  const length = Buffer.alloc(4)
  length.writeUInt32LE(signature.byteLength)
  return Buffer.concat([Buffer.from('MCPB_SIG_V1'), length, signature, Buffer.from('MCPB_SIG_END')])
}

export interface ZipBufferSpy {
  openEntryCalls: number
  readChunkCalls: number
  lastEntryReadChunkCalls: number
  closeCalls: number
}

/** Spies on `hostKernel().openZipBuffer` and returns live call counters for the opened reader. */
export function spyZipBufferReader(): ZipBufferSpy {
  const kernel = hostKernel()
  const original = kernel.openZipBuffer.bind(kernel)
  const counts: ZipBufferSpy = {
    openEntryCalls: 0,
    readChunkCalls: 0,
    lastEntryReadChunkCalls: 0,
    closeCalls: 0,
  }
  vi.spyOn(kernel, 'openZipBuffer').mockImplementation(async (data, options) => {
    const reader = await original(data, options)
    return {
      entries: (start) => reader.entries(start),
      openEntry: (index, maxBytes) => {
        counts.openEntryCalls++
        counts.lastEntryReadChunkCalls = 0
        return reader.openEntry(index, maxBytes)
      },
      readChunk: (maxBytes) => {
        counts.readChunkCalls++
        counts.lastEntryReadChunkCalls++
        return reader.readChunk(maxBytes)
      },
      close: () => {
        counts.closeCalls++
        return reader.close()
      },
    }
  })
  return counts
}
