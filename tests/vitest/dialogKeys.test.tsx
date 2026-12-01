// @vitest-environment jsdom
//
// RepoTab 把几个弹框 hook 的 dialog 并排放在同一层（RepoTab.tsx 根 div 末尾）。
// 每个 hook 的编号各自从 1 数，key 只写编号时两个框会撞 key：React 每渲染一次就多留一层
// 报告框，旧的删不掉、关不掉（2026-12-01 jkk 0.10.6 现场：「知道了」与 Esc 都没反应，框外全黑）。
import { act, fireEvent, render, screen } from '@testing-library/react'
import { useState, type ReactElement } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { useConfirm, type ConfirmRequest } from '@/components/ConfirmDialog'
import { useDeliverDialog } from '@/components/DeliverDialog'
import { useFollowConflictDialog, type FollowConflictRequest } from '@/components/FollowConflictDialog'
import { useFollowReportDialog, type FollowReportRequest } from '@/components/FollowReportDialog'
import { useSvnConflictsDialog, type SvnConflictsRequest } from '@/components/SvnConflictsDialog'
import type { DeliverRequest } from '@/components/svnSyncOutFlow'
import type { FollowReport } from '@/engine/svnFollow'

const report: FollowReport = {
  newFloor: 7,
  verified: true,
  changes: [{ path: 'Code/A.cs', rev: 7, author: 'zhang' }],
  removed: [],
  dropped: [],
  rewritten: [],
  stage: { decisions: {}, uncertain: [], lost: [], discarded: [] },
  movedBranches: [],
  behindBranches: [],
  leaks: [],
  pinnedRef: null,
}

describe('RepoTab 并排的弹框 hook 不撞 key', () => {
  it('报告框与确认框同为第 1 个、同时开着：重渲染不多留报告框，「知道了」关得掉', async () => {
    const readUser = vi.fn(async () => ({ configured: 'zhang', detected: null }))
    let showReport!: (r: FollowReportRequest) => Promise<void>
    let confirm!: (r: ConfirmRequest) => Promise<boolean>
    let bump!: () => void
    function Tab() {
      const [n, setN] = useState(0)
      bump = () => setN((x) => x + 1)
      const { showFollowReport, dialog: followReportDialog } = useFollowReportDialog()
      const { confirm: c, dialog: confirmDialog } = useConfirm()
      showReport = showFollowReport
      confirm = c
      return (
        <div>
          {/* 空槽位：RepoTab 里 stateBanner 为 false、state.error 为 null 时就是这样，React 因此改走按 key 匹配 */}
          {null}
          <span>{n}</span>
          {followReportDialog}
          {confirmDialog}
        </div>
      )
    }
    render(<Tab />)

    let closed!: Promise<void>
    act(() => {
      closed = showReport({ report, readUser, saveUser: async () => {} })
    })
    await screen.findByText('跟进完成')
    act(() => {
      void confirm({ title: '更新', message: '确定更新？' })
    })
    for (let i = 0; i < 5; i++) act(() => bump())

    expect(document.querySelectorAll('.follow-dialog')).toHaveLength(1)
    expect(readUser).toHaveBeenCalledTimes(1)

    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
    act(() => bump())
    expect(document.querySelectorAll('.follow-dialog')).toHaveLength(1)

    fireEvent.click(screen.getByRole('button', { name: '知道了' }))
    await closed
    expect(document.querySelectorAll('.follow-dialog')).toHaveLength(0)
  })

  it('五个 hook 第 1 个框的 key 两两不同', () => {
    const keys: (string | null)[] = []
    function Probe() {
      const hooks = [
        useConfirm(),
        useDeliverDialog(),
        useFollowReportDialog(),
        useFollowConflictDialog(),
        useSvnConflictsDialog(),
      ]
      const [opened, setOpened] = useState(false)
      if (!opened) {
        // 只取 key、不渲染，请求内容用不上
        setOpened(true)
        void hooks[0].confirm({} as ConfirmRequest)
        void (hooks[1] as ReturnType<typeof useDeliverDialog>).deliver({} as DeliverRequest)
        void (hooks[2] as ReturnType<typeof useFollowReportDialog>).showFollowReport({} as FollowReportRequest)
        void (hooks[3] as ReturnType<typeof useFollowConflictDialog>).showFollowConflict({} as FollowConflictRequest)
        void (hooks[4] as ReturnType<typeof useSvnConflictsDialog>).showSvnConflicts({} as SvnConflictsRequest)
      }
      keys.length = 0
      for (const h of hooks) keys.push((h.dialog as ReactElement | null)?.key ?? null)
      return null
    }
    render(<Probe />)
    expect(keys.every((k) => k !== null)).toBe(true)
    expect(new Set(keys).size).toBe(5)
  })
})
