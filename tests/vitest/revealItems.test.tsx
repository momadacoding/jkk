// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { CommitDetailView } from '@/components/CommitDetailView'
import { LocalChangesView } from '@/components/LocalChangesView'
import { REVEAL_LABEL } from '@/components/revealItems'
import type { CommitNode, StatusData } from '@/engine/types'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => ({ paths: ['src/a.txt'], truncated: false })) }))

// 分栏（react-resizable-panels）要 ResizeObserver，jsdom 没有。这里只点菜单，不量尺寸
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
}

afterEach(cleanup)

const status: StatusData = {
  unstaged: [
    { path: 'src/a.txt', status: 'modified' },
    { path: 'src/b.txt', status: 'deleted' },
    { path: 'src/c.txt', status: 'conflicted' },
  ],
  staged: [{ path: 's.txt', status: 'modified' }],
} as StatusData

function mountChanges(onReveal?: (file: string) => void) {
  render(
    <LocalChangesView
      status={status}
      diff={{ files: [] }}
      onStage={vi.fn()}
      onUnstage={vi.fn()}
      onDiscard={vi.fn()}
      onCommit={vi.fn()}
      svnMode={false}
      onBaselineBranch={false}
      onReveal={onReveal}
    />,
  )
}

describe('LocalChangesView：在文件管理器中打开', () => {
  it.each([
    ['修改的文件', 'a.txt', 'src/a.txt'],
    ['已删除的文件', 'b.txt', 'src/b.txt'],
    ['冲突文件', 'c.txt', 'src/c.txt'],
    ['Staged 文件', 's.txt', 's.txt'],
    ['文件夹（传真实路径，不是行 key）', 'src', 'src'],
  ])('%s', async (_name, text, path) => {
    const onReveal = vi.fn()
    mountChanges(onReveal)
    fireEvent.contextMenu(screen.getByText(text))
    fireEvent.click(screen.getByText(REVEAL_LABEL))
    await waitFor(() => expect(onReveal).toHaveBeenCalledWith(path))
    expect(onReveal).toHaveBeenCalledTimes(1)
  })

  it('不传 onReveal 时没有这一项', () => {
    mountChanges()
    fireEvent.contextMenu(screen.getByText('a.txt'))
    expect(screen.queryByText(REVEAL_LABEL)).toBeNull()
  })
})

describe('CommitDetailView：在文件管理器中打开', () => {
  const commit = {
    id: 'abc', message: 'm', author: 'alice', date: 1, parents: [], refs: [],
  } as unknown as CommitNode

  function mount(onReveal: (file: string) => void) {
    render(
      <CommitDetailView
        commit={commit}
        diff={{ files: [{ path: 'src/a.txt', status: 'modified', hunks: [] }] }}
        repoPath="C:/r"
        onSelectCommit={vi.fn()}
        onReveal={onReveal}
      />,
    )
  }

  it('Changes 标签页的文件', async () => {
    const onReveal = vi.fn()
    mount(onReveal)
    fireEvent.click(screen.getByRole('button', { name: /Changes/ }))
    fireEvent.contextMenu(screen.getByText('a.txt'))
    fireEvent.click(screen.getByText(REVEAL_LABEL))
    await waitFor(() => expect(onReveal).toHaveBeenCalledWith('src/a.txt'))
  })

  it('File Tree 标签页的文件', async () => {
    const onReveal = vi.fn()
    mount(onReveal)
    fireEvent.click(screen.getByRole('button', { name: /File Tree/ }))
    fireEvent.click(await screen.findByText('src'))
    fireEvent.contextMenu(screen.getByText('a.txt'))
    fireEvent.click(screen.getByText(REVEAL_LABEL))
    await waitFor(() => expect(onReveal).toHaveBeenCalledWith('src/a.txt'))
  })
})
