export function rustNotices(
  packages: Iterable<{
    name: string
    version: string
    source: string | null
    manifest_path: string
    license: string | null
    license_file: string | null
  }>,
): Promise<string>
export function buildHostKernel(destination: string, options?: { notices?: boolean }): Promise<void>
export function publishHostKernel(file: string, directory: string): Promise<string>
export function testKernelDefines(): Promise<{ __KETTU_KERNEL_FILE__: string }>
