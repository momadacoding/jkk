// @vitest-environment jsdom
import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { useRegisterWhileActive } from '@/components/useRegisterWhileActive'

/**
 * 命令面板的条目来自「当前活动的那个仓库标签」：所有标签保持挂载，只有活动的那个能登记，
 * 切标签后旧标签的条目不能残留（计划 2026-12-13-command-palette Review Focus 第 3 条）。
 */
function Tab({ name, active, register }: { name: string; active: boolean; register: (v: string | null) => void }) {
  useRegisterWhileActive(active, register, name)
  return null
}

function Tabs({ activeName, register }: { activeName: string | null; register: (v: string | null) => void }) {
  return (
    <>
      {['A', 'B'].map((n) => (
        <Tab key={n} name={n} active={n === activeName} register={register} />
      ))}
    </>
  )
}

describe('useRegisterWhileActive', () => {
  it('只有活动的那个登记', () => {
    let current: string | null = null
    const register = (v: string | null) => { current = v }
    render(<Tabs activeName="A" register={register} />)
    expect(current).toBe('A')
  })

  it('切标签后登记的是新标签，不残留旧的', () => {
    let current: string | null = null
    const log: (string | null)[] = []
    const register = (v: string | null) => { current = v; log.push(v) }
    const { rerender } = render(<Tabs activeName="A" register={register} />)
    rerender(<Tabs activeName="B" register={register} />)
    expect(current).toBe('B')
    // 旧的先注销、新的再登记；反过来的话旧标签的注销会把刚登记的新标签抹掉
    expect(log).toEqual(['A', null, 'B'])
  })

  it('没有活动标签（全关了）时注销', () => {
    let current: string | null = 'stale'
    const register = (v: string | null) => { current = v }
    const { rerender } = render(<Tabs activeName="A" register={register} />)
    rerender(<Tabs activeName={null} register={register} />)
    expect(current).toBeNull()
  })

  it('活动标签被卸载时注销', () => {
    let current: string | null = null
    const register = (v: string | null) => { current = v }
    const { unmount } = render(<Tabs activeName="A" register={register} />)
    unmount()
    expect(current).toBeNull()
  })
})
