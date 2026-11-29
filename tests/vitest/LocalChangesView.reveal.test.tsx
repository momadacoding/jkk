// @vitest-environment jsdom
//
// 第 50 条：点顶部冲突横幅后，选中的冲突文件要看得见、键盘能接着操作。
import { fireEvent, render, screen } from '@testing-library/react'
import { useState } from 'react'
import { beforeAll, describe, expect, it, vi } from 'vitest'
import { LocalChangesView } from '@/components/LocalChangesView'
import { emptyFileSelection, firstConflictSelection, type FileSelection } from '@/engine/fileSelection'
import type { FileChange, FileStatus, StatusData } from '@/engine/types'

beforeAll(() => {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  })
})

const ch = (path: string, status: FileStatus = 'modified'): FileChange =>
  ({ path, status, additions: 1, deletions: 0 })

/** 照 RepoTab 的形状：选中由外面持有，「点横幅」= 换选中 + revealSeq 加一。 */
function Harness({ status }: { status: StatusData }) {
  const [selection, setSelection] = useState<FileSelection>(emptyFileSelection)
  const [revealSeq, setRevealSeq] = useState(0)
  return (
    <>
      <button
        type="button"
        onClick={() => {
          const next = firstConflictSelection(status)
          if (!next) return
          setSelection(next)
          setRevealSeq((n) => n + 1)
        }}
      >
        横幅
      </button>
      <LocalChangesView
        status={status}
        diff={{ files: [] }}
        selection={selection}
        onSelectionChange={setSelection}
        revealSeq={revealSeq}
        onStage={vi.fn()}
        onUnstage={vi.fn()}
        onDiscard={vi.fn()}
        onCommit={vi.fn()}
        svnMode={false}
        onBaselineBranch={false}
      />
    </>
  )
}

function toggleDir(name: string) {
  const el = screen.getByText(name).closest('.changes-dir')?.querySelector('.changes-dir-toggle')
  if (!(el instanceof HTMLElement)) throw new Error(`目录 ${name} 没有展开箭头`)
  fireEvent.click(el)
}

describe('LocalChangesView 的 revealSeq（第 50 条）', () => {
  it('冲突文件所在的文件夹被收起了：点横幅后展开它，选中的行看得见、是 active', () => {
    render(<Harness status={{ unstaged: [ch('src/sub/b.ts', 'conflicted'), ch('a.txt')], staged: [] }} />)
    toggleDir('src')
    expect(screen.queryByText('b.ts')).toBeNull()

    fireEvent.click(screen.getByRole('button', { name: '横幅' }))

    const row = screen.getByText('b.ts').closest('.changes-file')
    expect(row?.classList.contains('active')).toBe(true)
    expect(row?.classList.contains('selected')).toBe(true)
  })

  it('点横幅后焦点落在文件列表上：方向键、Delete 接着就能用', () => {
    render(<Harness status={{ unstaged: [ch('b.ts', 'conflicted'), ch('a.txt')], staged: [] }} />)
    fireEvent.click(screen.getByRole('button', { name: '横幅' }))
    const list = screen.getByText('b.ts').closest('.changes-section-files')
    expect(document.activeElement).toBe(list)
  })

  it('只展开通往冲突文件的那一支：别的收起的文件夹保持收起', () => {
    render(<Harness status={{ unstaged: [ch('src/b.ts', 'conflicted'), ch('lib/x.ts')], staged: [] }} />)
    toggleDir('lib')
    toggleDir('src')
    fireEvent.click(screen.getByRole('button', { name: '横幅' }))
    expect(screen.getByText('b.ts')).toBeTruthy()
    expect(screen.queryByText('x.ts')).toBeNull()
  })

  it('revealSeq 不变时不动焦点（挂载时为 0）', () => {
    render(<Harness status={{ unstaged: [ch('b.ts', 'conflicted')], staged: [] }} />)
    expect(document.activeElement).toBe(document.body)
  })
})
