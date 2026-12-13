import { describe, expect, it } from 'vitest'
import {
  fuzzyMatch,
  paletteKey,
  rankEntries,
  rankFiles,
  touchRecent,
  type PaletteEntry,
  type PaletteGroup,
} from '@/engine/commandPalette'
import type { SearchKeyEvent } from '@/engine/commitSearch'

function entry(group: PaletteGroup, label: string, extra: Partial<PaletteEntry> = {}): PaletteEntry {
  return {
    id: `${group}:${label}`,
    group,
    label,
    disabledReason: null,
    action: { kind: 'run', run: () => {} },
    ...extra,
  }
}

function key(k: string, extra: Partial<SearchKeyEvent> = {}): SearchKeyEvent {
  return { key: k, ctrlKey: true, metaKey: false, shiftKey: false, altKey: false, ...extra }
}

describe('fuzzyMatch', () => {
  it('按顺序出现的字符算命中，顺序反了不算', () => {
    expect(fuzzyMatch('fl', 'feat/login')).not.toBeNull()
    expect(fuzzyMatch('lf', 'feat/login')).toBeNull()
  })

  it('大小写不敏感', () => {
    expect(fuzzyMatch('PULL', 'Pull')).not.toBeNull()
    expect(fuzzyMatch('pull', 'PULL')).not.toBeNull()
  })

  it('空查询命中一切，分数为 0', () => {
    expect(fuzzyMatch('', 'anything')).toEqual({ score: 0, positions: [] })
  })

  it('positions 是命中字符在原文里的下标', () => {
    expect(fuzzyMatch('fl', 'feat/login')!.positions).toEqual([0, 5])
  })

  it('命中单词开头（/ - _ . 空格之后）比命中词中间分高', () => {
    expect(fuzzyMatch('fl', 'feat/login')!.score).toBeGreaterThan(fuzzyMatch('fl', 'afxlx')!.score)
  })

  it('命中驼峰大写处比命中普通小写分高', () => {
    expect(fuzzyMatch('lf', 'loginForm')!.score).toBeGreaterThan(fuzzyMatch('lf', 'alfa')!.score)
  })

  it('连续命中比分散命中分高', () => {
    expect(fuzzyMatch('log', 'login')!.score).toBeGreaterThan(fuzzyMatch('log', 'lxoxg')!.score)
  })
})

describe('rankEntries', () => {
  const pull = entry('command', 'Pull')
  const push = entry('command', 'Push')
  const branch = entry('branch', 'feat/login')
  const repo = entry('repo', 'login-service')

  it('按 label 搜：pull 排第一的是 Pull', () => {
    const ranked = rankEntries([push, branch, pull, repo], 'pull', [])
    expect(ranked[0].entry).toBe(pull)
  })

  it('不命中的不出现', () => {
    const ranked = rankEntries([push, branch, pull, repo], 'pull', [])
    expect(ranked.map((r) => r.entry)).not.toContain(branch)
  })

  it('带上组名可以缩到那一组：「分支 log」命中分支 feat/login，不命中仓库 login-service', () => {
    const ranked = rankEntries([branch, repo], '分支 log', []).map((r) => r.entry)
    expect(ranked).toContain(branch)
    expect(ranked).not.toContain(repo)
  })

  it('label 是中文的条目可以按英文关键词搜到：hist 命中「文件历史…」', () => {
    const history = entry('command', '文件历史…', { keywords: 'file history log' })
    const ranked = rankEntries([history, pull], 'hist', []).map((r) => r.entry)
    expect(ranked).toEqual([history])
  })

  it('按关键词命中排在按 label 命中之后', () => {
    const viaKeyword = entry('command', '设置', { keywords: 'settings' })
    const viaLabel = entry('branch', 'settings-page')
    const ranked = rankEntries([viaKeyword, viaLabel], 'settings', []).map((r) => r.entry)
    expect(ranked).toEqual([viaLabel, viaKeyword])
  })

  it('同分时最近用过的靠前', () => {
    const a = entry('branch', 'alpha')
    const b = entry('branch', 'alpha', { id: 'branch:alpha-2' })
    const ranked = rankEntries([a, b], 'alpha', ['branch:alpha-2'])
    expect(ranked[0].entry).toBe(b)
  })

  it('同分且都没用过时按组的固定顺序：仓库 → 分支 → worktree → 命令', () => {
    const c = entry('command', 'main')
    const w = entry('worktree', 'main')
    const b = entry('branch', 'main')
    const r = entry('repo', 'main')
    const ranked = rankEntries([c, w, b, r], 'main', []).map((x) => x.entry)
    expect(ranked).toEqual([r, b, w, c])
  })

  it('空查询：每组最多 perGroupWhenEmpty 条，最近用过的优先', () => {
    const branches = ['a', 'b', 'c', 'd'].map((n) => entry('branch', n))
    const ranked = rankEntries([...branches, pull], '', ['branch:d'], { perGroupWhenEmpty: 2 })
    const shownBranches = ranked.filter((r) => r.entry.group === 'branch').map((r) => r.entry.label)
    expect(shownBranches).toHaveLength(2)
    expect(shownBranches[0]).toBe('d')
    expect(ranked.map((r) => r.entry)).toContain(pull)
  })

  it('置灰条目照样出现', () => {
    const disabled = entry('command', 'Fetch', { disabledReason: '正在执行' })
    expect(rankEntries([disabled], 'fetch', []).map((r) => r.entry)).toEqual([disabled])
  })

  it('结果不超过 limit', () => {
    const many = Array.from({ length: 100 }, (_, i) => entry('branch', `b${i}`))
    expect(rankEntries(many, 'b', [], { limit: 10 })).toHaveLength(10)
  })
})

describe('rankFiles', () => {
  it('文件名部分命中优先：login 时 src/auth/login.ts 排在 login/readme.md 前面', () => {
    const ranked = rankFiles(['login/readme.md', 'src/auth/login.ts'], 'login', 10)
    expect(ranked[0].path).toBe('src/auth/login.ts')
  })

  it('不命中的不出现，结果不超过 limit', () => {
    const paths = Array.from({ length: 30 }, (_, i) => `src/f${i}.ts`)
    expect(rankFiles([...paths, 'README.md'], 'src', 5)).toHaveLength(5)
    expect(rankFiles(['README.md'], 'zzz', 5)).toEqual([])
  })

  it('20 万个文件时一次筛选不会退化（宽松阈值）', () => {
    const paths = Array.from({ length: 200_000 }, (_, i) => `dir${i % 500}/sub${i % 37}/file${i}.ts`)
    const start = performance.now()
    const ranked = rankFiles(paths, 'file123', 50)
    const elapsed = performance.now() - start
    expect(ranked.length).toBeGreaterThan(0)
    expect(elapsed).toBeLessThan(300)
  })
})

describe('touchRecent', () => {
  it('移到最前并去重', () => {
    expect(touchRecent(['a', 'b', 'c'], 'b')).toEqual(['b', 'a', 'c'])
  })

  it('截到 max', () => {
    expect(touchRecent(['a', 'b', 'c'], 'd', 2)).toEqual(['d', 'a'])
  })

  it('默认最多 20 条', () => {
    const many = Array.from({ length: 25 }, (_, i) => `x${i}`)
    expect(touchRecent(many, 'new')).toHaveLength(20)
  })
})

describe('paletteKey', () => {
  it('Ctrl+P、Ctrl+Shift 以外的大写 P、Cmd+P 都算', () => {
    expect(paletteKey(key('p'))).toBe(true)
    expect(paletteKey(key('P'))).toBe(true)
    expect(paletteKey(key('p', { ctrlKey: false, metaKey: true }))).toBe(true)
  })

  it('不带 Ctrl / Cmd 不算', () => {
    expect(paletteKey(key('p', { ctrlKey: false }))).toBe(false)
  })

  it('带 Shift 或 Alt 不算（留给以后）', () => {
    expect(paletteKey(key('P', { shiftKey: true }))).toBe(false)
    expect(paletteKey(key('p', { altKey: true }))).toBe(false)
  })

  it('输入法组词时不算', () => {
    expect(paletteKey(key('p', { isComposing: true }))).toBe(false)
  })

  it('俄文布局按物理键位认：key 是 з、code 是 KeyP', () => {
    expect(paletteKey(key('з', { code: 'KeyP' }))).toBe(true)
  })

  it('拉丁字母布局只看 key：AZERTY 上 KeyP 那个键打出别的字母时不算', () => {
    expect(paletteKey(key('a', { code: 'KeyP' }))).toBe(false)
  })
})
