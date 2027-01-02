import { describe, expect, it } from 'vitest'

// @ts-expect-error 打包脚本是无类型的 .mjs，这里只测它导出的纯函数
import { collectRust } from '../../scripts/gen-notices.mjs'

type Dep = { to: string; kinds?: (string | null)[] }

/** 拼一份 `cargo metadata` 的输出。`source: null` 是 path 依赖，也就是自己的代码。 */
function metadata(pkgs: Record<string, { own?: boolean; deps?: Dep[] }>) {
  const names = Object.keys(pkgs)
  return {
    packages: names.map((name) => ({
      id: `id:${name}`,
      name,
      version: '1.0.0',
      license: pkgs[name].own ? null : 'MIT',
      source: pkgs[name].own ? null : 'registry+https://github.com/rust-lang/crates.io-index',
      manifest_path: `/crates/${name}/Cargo.toml`,
    })),
    resolve: {
      // 虚拟 workspace（gpui/Cargo.toml）没有根包
      root: null,
      nodes: names.map((name) => ({
        id: `id:${name}`,
        deps: (pkgs[name].deps ?? []).map((d) => ({
          pkg: `id:${d.to}`,
          dep_kinds: (d.kinds ?? [null]).map((kind) => ({ kind })),
        })),
      })),
    },
  }
}

const names = (meta: unknown, root = 'app') =>
  (collectRust(meta, root) as { name: string }[]).map((p) => p.name).sort()

describe('collectRust', () => {
  it('从指定的程序出发，收集传递依赖', () => {
    const meta = metadata({
      view: { own: true, deps: [{ to: 'other' }] },
      app: { own: true, deps: [{ to: 'a' }] },
      a: { deps: [{ to: 'b' }] },
      b: {},
      other: {},
    })
    expect(names(meta)).toEqual(['a', 'b'])
  })

  it('自己的 crate 不列出来，但它的依赖要列：jkk-core 在 workspace 之外，以 path 引入', () => {
    const meta = metadata({
      app: { own: true, deps: [{ to: 'jkk-core' }] },
      'jkk-core': { own: true, deps: [{ to: 'libgit2-sys' }] },
      'libgit2-sys': {},
    })
    expect(names(meta)).toEqual(['libgit2-sys'])
  })

  it('只在测试和构建期用的不收；同时也是普通依赖的要收', () => {
    const meta = metadata({
      app: {
        own: true,
        deps: [
          { to: 'dev-only', kinds: ['dev'] },
          { to: 'build-only', kinds: ['build'] },
          { to: 'both', kinds: ['dev', null] },
        ],
      },
      'dev-only': {},
      'build-only': {},
      both: {},
    })
    expect(names(meta)).toEqual(['both'])
  })

  it('依赖成环也能结束，每个只收一次', () => {
    const meta = metadata({
      app: { own: true, deps: [{ to: 'a' }, { to: 'b' }] },
      a: { deps: [{ to: 'b' }] },
      b: { deps: [{ to: 'a' }] },
    })
    expect(names(meta)).toEqual(['a', 'b'])
  })

  it('找不到要分发的程序时报错，不能生成一份空清单', () => {
    expect(() => collectRust(metadata({ app: { own: true } }), 'jkk-gpui')).toThrow('jkk-gpui')
  })
})
