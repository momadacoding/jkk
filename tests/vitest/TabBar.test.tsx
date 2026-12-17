// @vitest-environment jsdom
//
// 标签上的 ↓N 与悬停说明（2026-12-16 后台自动 Fetch）。
import { cleanup, render } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { TabBar } from '@/components/TabBar'
import type { TabStatus } from '@/engine/autoFetch'

afterEach(cleanup)

const noop = () => undefined
const tabs = [
  { id: 'a', path: 'C:/work/alpha' },
  { id: 'b', path: 'C:/work/beta' },
]

function mount(statuses?: Record<string, TabStatus>) {
  return render(
    <TabBar
      tabs={tabs}
      activeId="a"
      onActivate={noop}
      onClose={noop}
      onCloseAll={noop}
      onCloseOthers={noop}
      onOpenRepo={noop}
      statuses={statuses}
    />,
  )
}

const tabEl = (i: number) => document.querySelectorAll('.tab')[i] as HTMLElement
const badge = (i: number) => tabEl(i).querySelector('.tab-incoming')

describe('标签上的 ↓N', () => {
  it('落后的标签显示 ↓N，含没显示的标签；不落后的没有', () => {
    mount({
      'C:/work/alpha': { upstream: { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 0 }, autoFetch: null },
      'C:/work/beta': { upstream: { branch: 'dev', upstream: 'origin/dev', ahead: 1, behind: 7 }, autoFetch: null },
    })
    expect(badge(0)).toBeNull()
    expect(badge(1)?.textContent).toBe('↓7')
    expect(tabEl(1).title).toBe('C:/work/beta\ndev 落后 origin/dev 7 个提交')
  })

  it('没有状态时与原来一样：只有标题，title 是路径', () => {
    mount()
    expect(badge(0)).toBeNull()
    expect(tabEl(0).title).toBe('C:/work/alpha')
    expect(tabEl(0).querySelector('.tab-title')?.textContent).toBe('alpha')
  })

  it('徽章在标题和关闭按钮之间', () => {
    mount({
      'C:/work/alpha': { upstream: { branch: 'main', upstream: 'origin/main', ahead: 0, behind: 150 }, autoFetch: null },
    })
    const kids = Array.from(tabEl(0).children).map((c) => c.className)
    expect(kids).toEqual(['tab-title', 'tab-incoming', 'tab-close'])
    expect(badge(0)?.textContent).toBe('↓99+')
  })
})
