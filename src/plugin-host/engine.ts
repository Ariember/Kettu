// The script engine: QuickJS compiled to WebAssembly. The module is compiled once per process and
// instantiated once per plugin, so each plugin has a linear memory of its own.

import variant from '@jitl/quickjs-wasmfile-release-sync'
import {
  newQuickJSWASMModuleFromVariant,
  newVariant,
  type EmscriptenModuleLoaderOptions,
  type QuickJSWASMModule,
} from 'quickjs-emscripten-core'

type WasmMemory = NonNullable<EmscriptenModuleLoaderOptions['wasmMemory']>

// Node's types name no WebAssembly global.
declare const WebAssembly: {
  compile(bytes: Uint8Array<ArrayBuffer>): Promise<object>
  Memory: new (descriptor: { initial: number; maximum?: number }) => WasmMemory
}

const WASM_PAGE_BYTES = 65_536
// Emscripten's INITIAL_MEMORY default (16 MiB) covers WASM static data, C stack and allocator metadata.
const INITIAL_WASM_BYTES = 16 * 1024 * 1024
const MAX_WASM_PAGES = 32_768

export interface Engine {
  /** A fresh instance of the engine, sharing nothing with any other. */
  instantiate(memoryBytes?: number): Promise<QuickJSWASMModule>
}

/** Compiles the engine from the bytes of its WebAssembly file. */
export async function loadEngine(wasm: Uint8Array<ArrayBuffer>): Promise<Engine> {
  const wasmModule = await WebAssembly.compile(wasm)
  const compiled = newVariant(variant, { wasmModule })
  return {
    instantiate: (memoryBytes) => {
      if (memoryBytes === undefined || !Number.isFinite(memoryBytes) || memoryBytes <= 0) {
        return newQuickJSWASMModuleFromVariant(compiled)
      }
      const initial = INITIAL_WASM_BYTES / WASM_PAGE_BYTES
      const maximum = Math.min(
        MAX_WASM_PAGES,
        Math.max(initial, Math.ceil((INITIAL_WASM_BYTES + memoryBytes) / WASM_PAGE_BYTES)),
      )
      const wasmMemory = new WebAssembly.Memory({ initial, maximum })
      return newQuickJSWASMModuleFromVariant(
        newVariant(variant, { wasmModule, emscriptenModule: { wasmMemory } }),
      )
    },
  }
}
