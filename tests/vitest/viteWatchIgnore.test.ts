/**
 * vite 开发服务器不能监视 Rust 目录。
 *
 * `src-tauri/target` 编译后有几万个文件，vite 默认全部监视，首个模块要一分多钟才返回：
 * 布局测试的 `page.goto` 超时，`pnpm tauri dev` 白屏。这里用真实的 `vite.config.ts` 在临时目录起
 * 一个 vite，看监视器实际收了哪些目录，而不是比对配置里的字符串。
 */
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative } from 'node:path'
import { createServer, type UserConfig } from 'vite'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import viteConfig from '../../vite.config'

const FILES = [
  'index.html',
  'src/components/App.tsx',
  'src-tauri/src/lib.rs',
  'src-tauri/target/debug/deps/a.d',
  'gpui/view/src/lib.rs',
  'gpui/target/debug/deps/b.d',
  // 从主工作区启动时，别的 worktree 的编译产物也在 root 之下
  '.claude/worktrees/other/src-tauri/target/debug/deps/c.d',
]

let base: string

beforeEach(() => {
  base = realpathSync.native(mkdtempSync(join(tmpdir(), 'jkk-vite-watch-')))
})

afterEach(() => {
  rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
})

/** 在 `root` 下铺好文件、起 vite，返回监视器收下的目录（相对 `root`，正斜杠）。 */
async function watchedDirs(root: string): Promise<string[]> {
  for (const file of FILES) {
    mkdirSync(dirname(join(root, file)), { recursive: true })
    writeFileSync(join(root, file), '')
  }
  const { server } = viteConfig as UserConfig
  const vite = await createServer({
    configFile: false,
    root,
    logLevel: 'silent',
    optimizeDeps: { noDiscovery: true },
    // 不监听端口：只关心监视器
    server: { ...server, middlewareMode: true, ws: false },
  })
  try {
    const watched = () =>
      Object.keys(vite.watcher.getWatched()).map((dir) => relative(root, dir).replaceAll('\\', '/'))
    // 扫描是异步的：等到监视的目录不再增加
    let previous = -1
    await expect
      .poll(
        () => {
          const count = watched().length
          const settled = count === previous && watched().includes('src/components')
          previous = count
          return settled
        },
        { timeout: 8000, interval: 300 },
      )
      .toBe(true)
    return watched()
  } finally {
    await vite.close()
  }
}

function rustDirs(dirs: string[]): string[] {
  return dirs.filter((dir) => /(^|\/)(src-tauri|gpui)(\/|$)/.test(dir))
}

describe('vite 监视范围', () => {
  it('监视 src，不监视 src-tauri 和 gpui（含其他 worktree 里的）', async () => {
    const dirs = await watchedDirs(base)
    expect(dirs).toContain('src/components')
    expect(rustDirs(dirs)).toEqual([])
  }, 15_000)

  it('仓库本身在 .claude/worktrees 下时，src 照常监视', async () => {
    const dirs = await watchedDirs(join(base, '.claude', 'worktrees', 'task'))
    expect(dirs).toContain('src/components')
    expect(rustDirs(dirs)).toEqual([])
  }, 15_000)
})
