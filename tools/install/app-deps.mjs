// node-pty builds itself during installation on systems without a prebuilt
// addon. Its macOS prebuild ships spawn-helper without execute permission
// (microsoft/node-pty#919). Both local and packaged terminals need it.
import { chmod } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { dirname, join } from 'node:path'

if (process.platform === 'darwin') {
  const require = createRequire(import.meta.url)
  const root = dirname(require.resolve('node-pty/package.json'))
  const helper = join(root, 'prebuilds', 'darwin-' + process.arch, 'spawn-helper')
  try {
    await chmod(helper, 0o755)
  } catch (error) {
    if (!(error instanceof Error && 'code' in error && error.code === 'ENOENT')) throw error
    await chmod(join(root, 'build', 'Release', 'spawn-helper'), 0o755)
  }
}
