// @vitest-environment jsdom
//
// 每个标签每分钟问一次后端要不要自动 Fetch（2026-12-16 后台自动 Fetch）。
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('@/store/autoFetchStore', () => ({
  checkAutoFetch: vi.fn(),
}))

import { checkAutoFetch } from '@/store/autoFetchStore'
import { useAutoFetch } from '@/components/useAutoFetch'
import { AUTO_FETCH_BUSY_RETRY_MS, AUTO_FETCH_TICK_MS, type AutoFetchStatus } from '@/engine/autoFetch'

const ok: AutoFetchStatus = { outcome: 'fetched', lastSuccess: 1, lastError: null }
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(AUTO_FETCH_TICK_MS) })

beforeEach(() => {
  vi.useFakeTimers()
  vi.mocked(checkAutoFetch).mockReset()
  vi.mocked(checkAutoFetch).mockResolvedValue(ok)
})
afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

describe('useAutoFetch', () => {
  it('挂上时不问，一分钟后问一次，之后每分钟一次', async () => {
    const { result } = renderHook(() => useAutoFetch('C:/r', true, false))
    expect(checkAutoFetch).not.toHaveBeenCalled()
    expect(result.current).toBeNull()
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(1)
    expect(checkAutoFetch).toHaveBeenCalledWith('C:/r')
    expect(result.current).toEqual(ok)
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(2)
  })

  it('不是 git 仓库、还没打开完时不问', async () => {
    renderHook(() => useAutoFetch('C:/svn', false, false))
    renderHook(() => useAutoFetch(null, true, false))
    await tick()
    await tick()
    expect(checkAutoFetch).not.toHaveBeenCalled()
  })

  it('工具栏操作在跑时这一分钟跳过，结束后下一分钟照常', async () => {
    const { rerender } = renderHook(({ busy }) => useAutoFetch('C:/r', true, busy), {
      initialProps: { busy: true },
    })
    await tick()
    expect(checkAutoFetch).not.toHaveBeenCalled()
    rerender({ busy: false })
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(1)
  })

  it('上一次还没回来（后端正在 fetch）时不叠着再问', async () => {
    let finish: (s: AutoFetchStatus) => void = () => undefined
    vi.mocked(checkAutoFetch).mockImplementationOnce(() => new Promise((r) => { finish = r }))
    renderHook(() => useAutoFetch('C:/r', true, false))
    await tick()
    await tick()
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(1)
    await act(async () => { finish(ok) })
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(2)
  })

  // 一排标签同一秒来问、一次只跑一个：都等满一分钟的话，第 10 个标签要等 10 分钟（实窗实测一分钟一个）
  it('轮不到（busy）时几秒后就再问，轮到之后回到每分钟一次', async () => {
    vi.mocked(checkAutoFetch)
      .mockResolvedValueOnce({ ...ok, outcome: 'busy' })
      .mockResolvedValueOnce({ ...ok, outcome: 'busy' })
    const retry = () => act(async () => { await vi.advanceTimersByTimeAsync(AUTO_FETCH_BUSY_RETRY_MS) })
    renderHook(() => useAutoFetch('C:/r', true, false))
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(1)
    await retry()
    expect(checkAutoFetch).toHaveBeenCalledTimes(2)
    await retry()
    expect(checkAutoFetch).toHaveBeenCalledTimes(3)
    await retry()
    expect(checkAutoFetch).toHaveBeenCalledTimes(3)
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(4)
  })

  it('答的内容没变时状态还是同一个对象，不引起重画', async () => {
    vi.mocked(checkAutoFetch).mockImplementation(async () => ({ ...ok }))
    const { result } = renderHook(() => useAutoFetch('C:/r', true, false))
    await tick()
    const first = result.current
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(2)
    expect(result.current).toBe(first)
  })

  it('问失败（命令报错）不抛、不改上次的状态，下一分钟再问', async () => {
    const { result } = renderHook(() => useAutoFetch('C:/r', true, false))
    await tick()
    vi.mocked(checkAutoFetch).mockRejectedValueOnce(new Error('boom'))
    await tick()
    expect(result.current).toEqual(ok)
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(3)
  })

  it('换仓库时清掉旧状态、重新计时；卸载后不再问', async () => {
    const { result, rerender, unmount } = renderHook(({ path }) => useAutoFetch(path, true, false), {
      initialProps: { path: 'C:/a' },
    })
    await tick()
    expect(result.current).toEqual(ok)
    rerender({ path: 'C:/b' })
    expect(result.current).toBeNull()
    await tick()
    expect(checkAutoFetch).toHaveBeenLastCalledWith('C:/b')
    unmount()
    await tick()
    expect(checkAutoFetch).toHaveBeenCalledTimes(2)
  })

  it('换仓库之前发出去的那次回来得晚，不写进新仓库的状态', async () => {
    let finish: (s: AutoFetchStatus) => void = () => undefined
    vi.mocked(checkAutoFetch).mockImplementationOnce(() => new Promise((r) => { finish = r }))
    const { result, rerender } = renderHook(({ path }) => useAutoFetch(path, true, false), {
      initialProps: { path: 'C:/a' },
    })
    await tick()
    rerender({ path: 'C:/b' })
    await act(async () => { finish({ ...ok, lastError: 'from a' }) })
    expect(result.current).toBeNull()
  })
})
