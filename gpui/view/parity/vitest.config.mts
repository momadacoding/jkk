import { defineConfig } from 'vitest/config'

// 不进 pnpm test：要先编出 Rust 的 layout_dump，跑一次约半分钟
export default defineConfig({
  test: { include: ['layout-parity.ts'], root: __dirname, testTimeout: 600_000 },
})
