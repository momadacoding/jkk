// @vitest-environment jsdom
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { CommandPalette, type CommandPaletteProps } from '@/components/CommandPalette'
import type { PaletteEntry } from '@/engine/commandPalette'
import type { TreeListing } from '@/engine/types'

function cmd(label: string, extra: Partial<PaletteEntry> = {}): PaletteEntry {
  return {
    id: `cmd:${label}`,
    group: 'command',
    label,
    disabledReason: null,
    action: { kind: 'run', run: vi.fn() },
    ...extra,
  }
}

const HISTORY = cmd('文件历史…', { id: 'cmd:file-history', keywords: 'file history log', action: { kind: 'pick-file', tab: 'history' } })
const BLAME = cmd('Blame…', { id: 'cmd:blame', action: { kind: 'pick-file', tab: 'blame' } })

function mount(extra: Partial<CommandPaletteProps> = {}) {
  const props: CommandPaletteProps = {
    entries: [cmd('Pull'), cmd('Push'), cmd('Fetch'), HISTORY, BLAME],
    recent: [],
    listFiles: vi.fn(async (): Promise<TreeListing> => ({
      paths: ['README.md', 'src/auth/login.ts', 'src/auth/loginForm.tsx'],
      truncated: false,
    })),
    onPickFile: vi.fn(),
    onDone: vi.fn(),
    onClose: vi.fn(),
    ...extra,
  }
  render(<CommandPalette {...props} />)
  return props
}

const input = () => screen.getByRole('combobox') as HTMLInputElement
const type = (text: string) => fireEvent.change(input(), { target: { value: text } })
const press = (key: string, extra: Record<string, unknown> = {}) => fireEvent.keyDown(input(), { key, ...extra })
const active = () => document.querySelector('[aria-selected="true"]')?.getAttribute('data-id')

function runOf(e: PaletteEntry) {
  if (e.action.kind !== 'run') throw new Error('不是 run 条目')
  return e.action.run as ReturnType<typeof vi.fn>
}

describe('CommandPalette：第一步', () => {
  it('打开时输入框有焦点', () => {
    mount()
    expect(document.activeElement).toBe(input())
  })

  it('输入 pull 后高亮的第一条是 Pull', () => {
    mount()
    type('pull')
    expect(active()).toBe('cmd:Pull')
  })

  it('↓ / ↑ 移动高亮，首尾不循环', () => {
    mount()
    type('pu') // Pull、Push
    expect(active()).toBe('cmd:Pull')
    press('ArrowUp')
    expect(active()).toBe('cmd:Pull')
    press('ArrowDown')
    expect(active()).toBe('cmd:Push')
    press('ArrowDown')
    expect(active()).toBe('cmd:Push')
  })

  it('Enter 执行高亮条目，并以它的 id 通知 onDone', async () => {
    const props = mount()
    type('push')
    press('Enter')
    expect(props.onDone).toHaveBeenCalledWith('cmd:Push')
    await waitFor(() => expect(runOf(props.entries[1])).toHaveBeenCalled())
  })

  it('点击条目也执行', async () => {
    const props = mount()
    fireEvent.click(screen.getByText('Fetch'))
    await waitFor(() => expect(runOf(props.entries[2])).toHaveBeenCalled())
    expect(props.onDone).toHaveBeenCalledWith('cmd:Fetch')
  })

  it('置灰条目显示原因，Enter 和点击都不执行', async () => {
    const busy = cmd('Fetch', { disabledReason: '正在执行' })
    const props = mount({ entries: [busy] })
    expect(screen.getByText('正在执行')).toBeTruthy()
    press('Enter')
    fireEvent.click(screen.getByText('Fetch'))
    await new Promise((r) => setTimeout(r, 10))
    expect(runOf(busy)).not.toHaveBeenCalled()
    expect(props.onDone).not.toHaveBeenCalled()
  })

  it('输入法组词时的 Enter 不执行', async () => {
    const props = mount()
    type('pull')
    press('Enter', { isComposing: true })
    await new Promise((r) => setTimeout(r, 10))
    expect(props.onDone).not.toHaveBeenCalled()
  })

  it('没有命中时提示没有结果', () => {
    mount()
    type('zzzz')
    expect(screen.getByText('没有匹配的结果')).toBeTruthy()
  })

  it('Esc 关闭', () => {
    const props = mount()
    press('Escape')
    expect(props.onClose).toHaveBeenCalled()
  })

  it('点背景不关，所以给鼠标留一个「关闭」按钮', () => {
    const props = mount()
    fireEvent.click(screen.getByRole('button', { name: '关闭' }))
    expect(props.onClose).toHaveBeenCalled()
  })
})

describe('CommandPalette：第二步选文件', () => {
  it('选「文件历史…」进入选文件：标题变、输入清空、读一次文件列表', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    expect(screen.getByText('文件历史 ─ 选文件')).toBeTruthy()
    expect(input().value).toBe('')
    expect(props.listFiles).toHaveBeenCalledTimes(1)
    expect(props.onDone).not.toHaveBeenCalled()
  })

  it('读取期间显示「正在读取文件列表…」', async () => {
    let resolve: (l: TreeListing) => void = () => {}
    mount({ listFiles: () => new Promise<TreeListing>((r) => { resolve = r }) })
    type('hist')
    press('Enter')
    expect(screen.getByText('正在读取文件列表…')).toBeTruthy()
    await act(async () => resolve({ paths: ['a.ts'], truncated: false }))
    expect(screen.queryByText('正在读取文件列表…')).toBeNull()
  })

  it('读完后搜 login，Enter 打开那个文件的历史', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    type('login')
    await waitFor(() => expect(active()).toBe('src/auth/login.ts'))
    press('Enter')
    expect(props.onPickFile).toHaveBeenCalledWith('src/auth/login.ts', 'history')
    expect(props.onDone).toHaveBeenCalledWith('cmd:file-history')
  })

  it('打完字立刻回车（防抖还没到）也打开刚输入的那个文件，不是旧列表的第一条', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    type('login.ts')
    press('Enter') // 不等防抖：键盘快的人就是这么按的
    expect(props.onPickFile).toHaveBeenCalledWith('src/auth/login.ts', 'history')
  })

  it('打完字立刻回车且什么都没命中时不执行', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    type('zzzz')
    press('Enter')
    expect(props.onPickFile).not.toHaveBeenCalled()
    expect(props.onDone).not.toHaveBeenCalled()
  })

  it('从 Blame… 进来的打开 Blame', async () => {
    const props = mount()
    type('blame')
    press('Enter')
    expect(screen.getByText('Blame ─ 选文件')).toBeTruthy()
    await screen.findByText('README.md')
    fireEvent.click(screen.getByText('README.md'))
    expect(props.onPickFile).toHaveBeenCalledWith('README.md', 'blame')
    expect(props.onDone).toHaveBeenCalledWith('cmd:blame')
  })

  it('第二步 Esc 回第一步并恢复原来的输入；再 Esc 关闭', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    press('Escape')
    expect(input().value).toBe('hist')
    expect(props.onClose).not.toHaveBeenCalled()
    press('Escape')
    expect(props.onClose).toHaveBeenCalled()
  })

  it('第二步的按钮是「返回」，点了回第一步', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    fireEvent.click(screen.getByRole('button', { name: '返回' }))
    expect(input().value).toBe('hist')
    expect(props.onClose).not.toHaveBeenCalled()
  })

  it('同一次打开里再次进入第二步不再读文件列表', async () => {
    const props = mount()
    type('hist')
    press('Enter')
    await screen.findByText('README.md')
    press('Escape')
    type('blame')
    press('Enter')
    await screen.findByText('README.md')
    expect(props.listFiles).toHaveBeenCalledTimes(1)
  })

  it('列表被截断时底部注明', async () => {
    mount({ listFiles: async () => ({ paths: ['a.ts', 'b.ts'], truncated: true }) })
    type('hist')
    press('Enter')
    expect(await screen.findByText('文件太多，只列出了前 2 个')).toBeTruthy()
  })

  it('读取失败时在列表区显示错误，不抛出', async () => {
    mount({ listFiles: async () => { throw new Error('读不到 HEAD') } })
    type('hist')
    press('Enter')
    expect(await screen.findByText(/读不到 HEAD/)).toBeTruthy()
  })
})
