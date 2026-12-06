// @vitest-environment jsdom
//
// 恢复框开着时查「停住期间被别的程序改过的文件」（设计 2026-12-05 §5.5）。
import { act, cleanup, renderHook, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

type Handler = (e: { payload: string }) => void
const handlers: Handler[] = []
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (_name: string, h: Handler) => {
    handlers.push(h)
    return () => {
      handlers.splice(handlers.indexOf(h), 1)
    }
  }),
}))
vi.mock('@/store/repoStore', () => ({
  svnSyncStrandedEdits: vi.fn(),
}))

import { svnSyncStrandedEdits } from '@/store/repoStore'
import { useStrandedEdits } from '@/components/useStrandedEdits'

const fire = (payload: string) => act(() => handlers.forEach((h) => h({ payload })))

beforeEach(() => {
  handlers.length = 0
  vi.mocked(svnSyncStrandedEdits).mockReset()
})
afterEach(cleanup)

describe('useStrandedEdits', () => {
  it('没有恢复框（path 为 null）：不查', () => {
    const { result } = renderHook(() => useStrandedEdits(null))
    expect(result.current).toBeNull()
    expect(svnSyncStrandedEdits).not.toHaveBeenCalled()
  })

  it('框一打开查一次；没人改：没有提醒', async () => {
    vi.mocked(svnSyncStrandedEdits).mockResolvedValue([])
    const { result } = renderHook(() => useStrandedEdits('C:/wc1'))
    await waitFor(() => expect(svnSyncStrandedEdits).toHaveBeenCalledWith('C:/wc1'))
    expect(result.current).toBeNull()
  })

  it('收到本仓库的 repo-changed 再查：有改动就给出清单，Revert 之后收起', async () => {
    vi.mocked(svnSyncStrandedEdits)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(['Code/A.cs'])
      .mockResolvedValueOnce([])
    const { result } = renderHook(() => useStrandedEdits('C:/wc1'))
    await waitFor(() => expect(handlers).toHaveLength(1))
    await waitFor(() => expect(svnSyncStrandedEdits).toHaveBeenCalledTimes(1))

    fire('C:\\wc1')
    await waitFor(() => expect(result.current?.files).toEqual(['Code/A.cs']))

    fire('C:/wc1')
    await waitFor(() => expect(result.current).toBeNull())
  })

  it('别的仓库的 repo-changed：不查', async () => {
    vi.mocked(svnSyncStrandedEdits).mockResolvedValue([])
    renderHook(() => useStrandedEdits('C:/wc1'))
    await waitFor(() => expect(handlers).toHaveLength(1))
    await waitFor(() => expect(svnSyncStrandedEdits).toHaveBeenCalledTimes(1))
    fire('C:/other')
    expect(svnSyncStrandedEdits).toHaveBeenCalledTimes(1)
  })

  it('命令失败：只记日志，上一次的提醒留着', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    vi.mocked(svnSyncStrandedEdits)
      .mockResolvedValueOnce(['Code/A.cs'])
      .mockRejectedValueOnce({ code: 'svn_failed', message: 'locked' })
    const { result } = renderHook(() => useStrandedEdits('C:/wc1'))
    await waitFor(() => expect(result.current?.files).toEqual(['Code/A.cs']))
    await waitFor(() => expect(handlers).toHaveLength(1))

    fire('C:/wc1')
    await waitFor(() => expect(warn).toHaveBeenCalled())
    expect(result.current?.files).toEqual(['Code/A.cs'])
    warn.mockRestore()
  })

  it('框撤掉：停止监听、清掉提醒', async () => {
    vi.mocked(svnSyncStrandedEdits).mockResolvedValue(['Code/A.cs'])
    const { result, rerender } = renderHook(({ p }) => useStrandedEdits(p), {
      initialProps: { p: 'C:/wc1' as string | null },
    })
    await waitFor(() => expect(result.current).not.toBeNull())
    await waitFor(() => expect(handlers).toHaveLength(1))
    rerender({ p: null })
    expect(result.current).toBeNull()
    expect(handlers).toHaveLength(0)
  })
})
