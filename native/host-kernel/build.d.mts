export function buildHostKernel(destination: string): Promise<void>
export function publishHostKernel(file: string, directory: string): Promise<string>
export function testKernelDefines(): Promise<{ __KETTU_KERNEL_FILE__: string }>
