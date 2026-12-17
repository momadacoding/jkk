import { describe, expect, it } from 'vitest'
import { incomingBadge, sameOnTab, tabTooltip, type AutoFetchStatus } from '@/engine/autoFetch'
import type { UpstreamInfo } from '@/engine/types'

const up = (behind: number, upstream: string | null = 'origin/main', ahead = 0): UpstreamInfo => ({
  branch: 'main',
  upstream,
  ahead,
  behind,
})

const auto = (over: Partial<AutoFetchStatus> = {}): AutoFetchStatus => ({
  outcome: 'notDue',
  lastSuccess: null,
  lastError: null,
  ...over,
})

describe('incomingBadge：标签上的 ↓N', () => {
  it('落后才显示', () => {
    expect(incomingBadge(up(3))).toBe('↓3')
    expect(incomingBadge(up(0))).toBeNull()
    expect(incomingBadge(up(0, 'origin/main', 5))).toBeNull()
  })

  it('超过 99 显示 99+', () => {
    expect(incomingBadge(up(99))).toBe('↓99')
    expect(incomingBadge(up(100))).toBe('↓99+')
  })

  it('没有上游、还没读到时不显示', () => {
    expect(incomingBadge(up(4, null))).toBeNull()
    expect(incomingBadge(null)).toBeNull()
    expect(incomingBadge(undefined)).toBeNull()
  })
})

describe('tabTooltip：悬停标签', () => {
  const at = new Date(2026, 11, 16, 9, 5).getTime()

  it('只有路径时就是路径（与原来的 title 一样）', () => {
    expect(tabTooltip('C:/r', undefined)).toBe('C:/r')
    expect(tabTooltip('C:/r', { upstream: up(0), autoFetch: null })).toBe('C:/r')
  })

  it('落后时写明分支、上游、精确数字', () => {
    expect(tabTooltip('C:/r', { upstream: up(120), autoFetch: null })).toBe(
      'C:/r\nmain 落后 origin/main 120 个提交',
    )
  })

  it('上次自动 Fetch 成功的时刻', () => {
    expect(tabTooltip('C:/r', { upstream: up(0), autoFetch: auto({ lastSuccess: at }) })).toBe(
      'C:/r\n上次自动 Fetch：09:05',
    )
  })

  it('失败时给原因的第一行，过长截断；失败比成功时刻优先', () => {
    const long = `fatal: ${'x'.repeat(300)}\nsecond line`
    const text = tabTooltip('C:/r', { upstream: null, autoFetch: auto({ lastSuccess: at, lastError: long }) })
    const lines = text.split('\n')
    expect(lines[0]).toBe('C:/r')
    expect(lines[1].startsWith('自动 Fetch 失败：fatal: xxx')).toBe(true)
    expect(lines[1].endsWith('…')).toBe(true)
    expect(lines[1].length).toBeLessThan(220)
    expect(text).not.toContain('second line')
    expect(text).not.toContain('09:05')
  })

  it('错误第一行是空行时跳过空行', () => {
    const text = tabTooltip('C:/r', { upstream: null, autoFetch: auto({ lastError: '\n\n  denied  \nmore' }) })
    expect(text).toBe('C:/r\n自动 Fetch 失败：denied')
  })

  it('关着（off）时不提自动 Fetch', () => {
    expect(
      tabTooltip('C:/r', { upstream: up(2), autoFetch: auto({ outcome: 'off', lastSuccess: at }) }),
    ).toBe('C:/r\nmain 落后 origin/main 2 个提交')
  })

  it('refspec 会改本地分支的仓库说明为什么没有自动 Fetch', () => {
    expect(tabTooltip('C:/r', { upstream: null, autoFetch: auto({ outcome: 'localRefspec' }) })).toBe(
      'C:/r\n没有自动 Fetch：这个远程的 fetch 配置会直接改本地分支或 tag',
    )
  })
})

// 独立 review 第 9 条：每次刷新、每次问后端拿到的都是新对象，按引用比的话所有标签每次都跟着重画
describe('sameOnTab：标签上看得到的有没有变', () => {
  it('内容一样的新对象算没变', () => {
    expect(
      sameOnTab({ upstream: up(3), autoFetch: auto({ lastSuccess: 1 }) }, { upstream: up(3), autoFetch: auto({ lastSuccess: 1 }) }),
    ).toBe(true)
    expect(sameOnTab({ upstream: up(3), autoFetch: auto() }, { upstream: up(3), autoFetch: auto({ outcome: 'busy' }) })).toBe(true)
  })

  it('落后数、分支、上次成功时刻、失败原因、第一次报都算变了', () => {
    const base = { upstream: up(3), autoFetch: auto({ lastSuccess: 1 }) }
    expect(sameOnTab(undefined, base)).toBe(false)
    expect(sameOnTab(base, { ...base, upstream: up(4) })).toBe(false)
    expect(sameOnTab({ ...base, upstream: up(100) }, { ...base, upstream: up(101) })).toBe(false)
    expect(sameOnTab(base, { ...base, upstream: { ...up(3), branch: 'dev' } })).toBe(false)
    expect(sameOnTab(base, { ...base, autoFetch: auto({ lastSuccess: 600_000 }) })).toBe(false)
    expect(sameOnTab(base, { ...base, autoFetch: auto({ lastError: 'x' }) })).toBe(false)
  })
})
