// @vitest-environment jsdom
//
// 恢复框的状态与交互（2026-11-30 事故）。布局另由 `pnpm test:layout` 的 sync-recovery-long 量。
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup } from '@testing-library/react'
import SyncRecoveryDialog, { type RecoveryChoice } from '@/components/SyncRecoveryDialog'
import type { UnfinishedSync } from '@/engine/svnJournal'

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
})
