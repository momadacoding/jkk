// @vitest-environment jsdom
//
// 恢复框的状态与交互（2026-11-30 事故）。布局另由 `pnpm test:layout` 的 sync-recovery-long 量。
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup } from '@testing-library/react'
import SyncRecoveryDialog, { type RecoveryChoice } from '@/components/SyncRecoveryDialog'
import type { UnfinishedSync } from '@/engine/svnJournal'
import type { SvnConflict } from '@/engine/svnConflicts'

const unfinished: UnfinishedSync = {
  flow: 'sync_in',
  phase: 'stashed',
  opid: 'op',
  startedAt: 1,
  origBranch: 'work',
  lastError: { code: 'sync_in_files_in_use', message: '  Audio/a.txt —— Zed (PID 7)', at: 0 },
  wip: { onBaseline: true, commits: 25, stashFiles: 8 },
}

afterEach(cleanup)

const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement

describe('SyncRecoveryDialog', () => {
  it('只有「继续」和「放弃」两颗按钮，没有取消、关闭', () => {
    render(<SyncRecoveryDialog unfinished={unfinished} onChoose={async () => {}} />)
    const names = screen.getAllByRole('button').map((b) => b.textContent)
    expect(names).toEqual(['放弃这次更新，回到 work', '继续'])
  })

  it('写明下一步、改动在哪、上次失败的原话', () => {
    render(<SyncRecoveryDialog unfinished={unfinished} onChoose={async () => {}} />)
    expect(screen.getByText(/关掉下面列出的文件/)).toBeTruthy()
    expect(screen.getByText(/25 个提交在分支 work 上，8 个没提交的文件在 stash 里/)).toBeTruthy()
    expect(screen.getByText(/Zed \(PID 7\)/)).toBeTruthy()
  })

  it('两颗按钮各调对应的那一步', async () => {
    const chosen: RecoveryChoice[] = []
    render(
      <SyncRecoveryDialog
        unfinished={unfinished}
        onChoose={async (c) => {
          chosen.push(c)
        }}
      />,
    )
    fireEvent.click(button('继续'))
    await waitFor(() => expect(chosen).toEqual(['syncContinue']))
    fireEvent.click(button('放弃这次更新，回到 work'))
    await waitFor(() => expect(chosen).toEqual(['syncContinue', 'syncAbort']))
  })

  it('失败：框不关，显示新原因，按钮恢复可点', async () => {
    render(
      <SyncRecoveryDialog
        unfinished={unfinished}
        onChoose={() => Promise.reject(new Error('还被 Zed 占着'))}
      />,
    )
    fireEvent.click(button('继续'))
    await waitFor(() => expect(screen.getByText('还被 Zed 占着')).toBeTruthy())
    expect(button('继续').disabled).toBe(false)
  })

  it('执行中两颗按钮都禁用，Esc 不关框', async () => {
    let release = () => {}
    const onChoose = vi.fn(
      () =>
        new Promise<void>((r) => {
          release = r
        }),
    )
    render(<SyncRecoveryDialog unfinished={unfinished} onChoose={onChoose} />)
    fireEvent.click(button('继续'))
    await waitFor(() => expect(button('继续').disabled).toBe(true))
    expect(button('放弃这次更新，回到 work').disabled).toBe(true)
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })
    expect(screen.getByRole('alertdialog')).toBeTruthy()
    release()
    await waitFor(() => expect(button('继续').disabled).toBe(false))
    expect(onChoose).toHaveBeenCalledTimes(1)
  })

  it('停住期间有程序改了 git 管的文件：标红列出（设计 2026-12-05 §5.5）', () => {
    const { rerender } = render(
      <SyncRecoveryDialog
        unfinished={unfinished}
        onChoose={async () => {}}
        strandedEdits={{ files: ['Code/A.cs'], since: 0 }}
      />,
    )
    const alert = screen.getByRole('alert')
    expect(alert.textContent).toContain('· Code/A.cs')
    expect(alert.className).toContain('dlg-warning')
    rerender(<SyncRecoveryDialog unfinished={unfinished} onChoose={async () => {}} strandedEdits={null} />)
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('不是冲突停住的、也没有冲突：不列，详情展开，「改动没丢」不再是警告样式', async () => {
    const loadConflicts = vi.fn(async () => [])
    render(<SyncRecoveryDialog unfinished={unfinished} onChoose={async () => {}} loadConflicts={loadConflicts} />)
    await waitFor(() => expect(loadConflicts).toHaveBeenCalled())
    expect(screen.queryByRole('list', { name: '要处理的冲突' })).toBeNull()
    expect(screen.getByText(/Zed \(PID 7\)/)).toBeTruthy()
    expect(screen.getByText(/你的改动没丢/).className).not.toContain('dlg-warning')
  })

  it('「继续」失败、框里显示了这次的错误：详情折起来，同一段原文不出现两遍', async () => {
    const { rerender } = render(
      <SyncRecoveryDialog
        unfinished={unfinished}
        onChoose={() => Promise.reject(new Error('Audio/a.txt —— Zed (PID 7) 还开着'))}
      />,
    )
    fireEvent.click(button('继续'))
    await waitFor(() => expect(screen.getByText(/还开着/)).toBeTruthy())
    // 失败之后 RepoTab 刷新，记录里的原因换成这一次的
    rerender(
      <SyncRecoveryDialog
        unfinished={{
          ...unfinished,
          lastError: { code: 'sync_in_files_in_use', message: 'Audio/a.txt —— Zed (PID 7) 还开着', at: 9 },
        }}
        onChoose={async () => {}}
      />,
    )
    expect(screen.getAllByText(/还开着/)).toHaveLength(1)
  })
})

describe('SyncRecoveryDialog：停在冲突上（设计 2026-12-05 §5.4）', () => {
  const stuck: UnfinishedSync = {
    ...unfinished,
    lastError: { code: 'sync_in_update_conflict', message: 'svn update 产生了本应用不能放行的冲突（原文）', at: 0 },
  }
  const tree = (path: string): SvnConflict => ({
    path,
    text: false,
    props: false,
    tree: true,
    dir: false,
    gitManaged: false,
    resolvable: false,
    stopsUpdate: true,
    mergeable: false,
    treeDetail: { operation: 'update', action: 'delete', reason: 'edit', kind: 'file' },
  })
  const resolvable: SvnConflict = {
    ...tree('Art/x.psd'),
    tree: false,
    text: true,
    resolvable: true,
    stopsUpdate: false,
    treeDetail: null,
  }

  it('列出卡住更新的冲突和说明；能在 jkk 里解决的不列；详情折叠，点开才有原文', async () => {
    render(
      <SyncRecoveryDialog
        unfinished={stuck}
        onChoose={async () => {}}
        loadConflicts={async () => [tree('Code/Gone.cs'), resolvable]}
      />,
    )
    await waitFor(() => expect(screen.getByText('Code/Gone.cs')).toBeTruthy())
    expect(screen.queryByText('Art/x.psd')).toBeNull()
    expect(screen.getByText(/服务器删了（或移走了）这个文件/)).toBeTruthy()
    expect(screen.getByText(/处理下面 1 处冲突/)).toBeTruthy()
    expect(screen.queryByText(/原文/)).toBeNull()
    fireEvent.click(screen.getByText(/^详情（上次失败/))
    expect(screen.getByText(/原文/)).toBeTruthy()
  })

  it('窗口获焦时重读：在 TortoiseSVN 里处理完，列表清空、下一步改成点「继续」', async () => {
    const loadConflicts = vi
      .fn<() => Promise<SvnConflict[]>>()
      .mockResolvedValueOnce([tree('Code/Gone.cs')])
      .mockResolvedValueOnce([])
    render(<SyncRecoveryDialog unfinished={stuck} onChoose={async () => {}} loadConflicts={loadConflicts} />)
    await waitFor(() => expect(screen.getByText('Code/Gone.cs')).toBeTruthy())
    fireEvent.focus(window)
    await waitFor(() => expect(screen.getByText('冲突都处理好了，点「继续」把这次更新跑完。')).toBeTruthy())
    expect(screen.queryByText('Code/Gone.cs')).toBeNull()
  })

  it('同一时间只读一次：读着的时候连着获焦两次，只补跑一轮', async () => {
    let release = () => {}
    const loadConflicts = vi.fn(
      () =>
        new Promise<SvnConflict[]>((r) => {
          release = () => r([tree('Code/Gone.cs')])
        }),
    )
    render(<SyncRecoveryDialog unfinished={stuck} onChoose={async () => {}} loadConflicts={loadConflicts} />)
    expect(loadConflicts).toHaveBeenCalledTimes(1)
    fireEvent.focus(window)
    fireEvent.focus(window)
    expect(loadConflicts).toHaveBeenCalledTimes(1)
    act(() => release())
    await waitFor(() => expect(loadConflicts).toHaveBeenCalledTimes(2))
    act(() => release())
    await waitFor(() => expect(screen.getByText('Code/Gone.cs')).toBeTruthy())
    expect(loadConflicts).toHaveBeenCalledTimes(2)
  })

  it('「继续」又因为冲突失败：重读，错误只说还有几处', async () => {
    const loadConflicts = vi
      .fn<() => Promise<SvnConflict[]>>()
      .mockResolvedValueOnce([tree('Code/A'), tree('Code/B')])
      .mockResolvedValueOnce([tree('Code/B')])
    render(
      <SyncRecoveryDialog
        unfinished={stuck}
        onChoose={() => Promise.reject({ code: 'sync_in_update_conflict', message: '很长的原文' })}
        loadConflicts={loadConflicts}
      />,
    )
    await waitFor(() => expect(screen.getByText('Code/A')).toBeTruthy())
    fireEvent.click(button('继续'))
    await waitFor(() => expect(screen.getByText('还有 1 处冲突没处理。')).toBeTruthy())
    expect(screen.queryByText('Code/A')).toBeNull()
    expect(screen.queryByText(/很长的原文/)).toBeNull()
  })

  it('上次「继续」因为别的原因失败（错误码变了），冲突还在：照样列出（2026-12-06 真实窗口验证）', async () => {
    render(
      <SyncRecoveryDialog
        unfinished={{
          ...stuck,
          lastError: { code: 'sync_in_edited_while_stranded', message: 'Code/A.cs 被改过', at: 5 },
        }}
        onChoose={async () => {}}
        loadConflicts={async () => [tree('Code/Gone.cs')]}
      />,
    )
    await waitFor(() => expect(screen.getByText('Code/Gone.cs')).toBeTruthy())
    expect(screen.getByText(/1 处冲突也要先在 TortoiseSVN 里处理/)).toBeTruthy()
  })

  it('「还有 N 处冲突没处理」之后去 TortoiseSVN 处理完、切回来：错误收起，不和「都处理好了」打架', async () => {
    let left: SvnConflict[] = [tree('Code/Gone.cs')]
    render(
      <SyncRecoveryDialog
        unfinished={stuck}
        onChoose={() => Promise.reject({ code: 'sync_in_update_conflict', message: '原文' })}
        loadConflicts={async () => left}
      />,
    )
    await waitFor(() => expect(screen.getByText('Code/Gone.cs')).toBeTruthy())
    fireEvent.click(button('继续'))
    await waitFor(() => expect(screen.getByText('还有 1 处冲突没处理。')).toBeTruthy())

    left = []
    fireEvent(window, new Event('focus'))
    await waitFor(() => expect(screen.getByText(/冲突都处理好了/)).toBeTruthy())
    expect(screen.queryByText('还有 1 处冲突没处理。')).toBeNull()
  })

  it('冲突读不到：详情展开给原文，按钮照样能点', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    render(
      <SyncRecoveryDialog
        unfinished={stuck}
        onChoose={async () => {}}
        loadConflicts={() => Promise.reject(new Error('svn 不在'))}
      />,
    )
    await waitFor(() => expect(screen.getByText(/原文/)).toBeTruthy())
    expect(screen.getByText(/写在下面「详情」的原话里/)).toBeTruthy()
    expect(button('继续').disabled).toBe(false)
    warn.mockRestore()
  })
})
