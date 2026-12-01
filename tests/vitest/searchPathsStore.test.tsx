// @vitest-environment jsdom
//
// 搜索时按需读改动路径的 hook：分批、先本地后服务器、失败只说一次、切仓库丢弃旧结果。
import { act, renderHook, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { CommitNode } from '@/engine/types'

const api = vi.hoisted(() => ({
  readCommitPaths: vi.fn(),
  svnReadLogPaths: vi.fn(),
  svnFetchLogPaths: vi.fn(),
}))
vi.mock('@/store/repoStore', () => api)

import { useSearchPaths } from '@/store/searchPathsStore'

function commit(id: string, extra: Partial<CommitNode> = {}): CommitNode {
  return { id, parents: [], author: 'A', time: 0, message: 'm', ...extra }
}

const gitRows = (oids: string[]) => oids.map((oid) => ({ oid, paths: [`${oid}.txt`], truncated: false }))
const svnRows = (revs: number[]) => revs.map((rev) => ({ rev, paths: [`r${rev}.lua`], truncated: rev === 3 }))

beforeEach(() => {
  api.readCommitPaths.mockReset().mockImplementation(async (_p: string, oids: string[]) => gitRows(oids))
  api.svnReadLogPaths.mockReset().mockImplementation(async (_p: string, revs: number[]) =>
    svnRows(revs.filter((r) => r === 9)))
  api.svnFetchLogPaths.mockReset().mockImplementation(async (_p: string, revs: number[]) => svnRows(revs))
})

describe('useSearchPaths', () => {
  it('不在搜时什么都不读', () => {
    renderHook(() => useSearchPaths('C:/repo', [commit('g1')], false, true))
    expect(api.readCommitPaths).not.toHaveBeenCalled()
    expect(api.svnReadLogPaths).not.toHaveBeenCalled()
  })

  it('git 每批 200 个；SVN 先读本地，本地没有的再从服务器补', async () => {
    const many = Array.from({ length: 450 }, (_, i) => commit(`g${i}`))
    const svn = [9, 7, 3].map((r) => commit(`svn:${r}`, { vcs: 'svn', svnRev: r }))
    const { result } = renderHook(() => useSearchPaths('C:/repo', [...svn, ...many], true, true))
    await waitFor(() => expect(result.current.lookup.svn.size).toBe(3))
    expect(api.readCommitPaths.mock.calls.map((c) => c[1].length)).toEqual([200, 200, 50])
    expect(api.svnReadLogPaths).toHaveBeenCalledWith('C:/repo', [9, 7, 3])
    expect(api.svnFetchLogPaths).toHaveBeenCalledWith('C:/repo', [7, 3])
    expect(result.current.lookup.git.get('g449')).toEqual(['g449.txt'])
    expect(result.current.lookup.svn.get(9)).toEqual(['r9.lua'])
    await waitFor(() => expect(result.current.status.truncated).toBe(1))
    expect(result.current.status.svnFetching).toBe(0)
    expect(result.current.status.loadingGit).toBe(false)
  })

  it('纯 git 仓库不发 SVN 的 invoke', async () => {
    const { result } = renderHook(() => useSearchPaths('C:/repo', [commit('g1')], true, false))
    await waitFor(() => expect(result.current.lookup.git.size).toBe(1))
    expect(api.svnReadLogPaths).not.toHaveBeenCalled()
    expect(api.svnFetchLogPaths).not.toHaveBeenCalled()
  })

  it('补拉失败：记一行错误，之后图上多出的行不再联网；读过的不再读', async () => {
    api.svnFetchLogPaths.mockRejectedValue('连不上服务器')
    let list = [commit('svn:7', { vcs: 'svn', svnRev: 7 })]
    const { result, rerender } = renderHook(() => useSearchPaths('C:/repo', list, true, true))
    await waitFor(() => expect(result.current.status.svnError).toBe('连不上服务器'))
    list = [...list, commit('svn:5', { vcs: 'svn', svnRev: 5 }), commit('g1')]
    rerender()
    await waitFor(() => expect(result.current.lookup.git.size).toBe(1))
    expect(api.svnFetchLogPaths).toHaveBeenCalledTimes(1)
    // 本地照样读新行
    expect(api.svnReadLogPaths).toHaveBeenLastCalledWith('C:/repo', [5])
  })

  it('读的时候切了仓库：旧仓库那一轮的失败不挂到新仓库上', async () => {
    // 旧仓库 C:/a 的那一批拖到切换之后才失败；少了守卫的话，它的 gitError 会写进新仓库的状态
    let fail: (e: unknown) => void = () => {}
    api.readCommitPaths.mockImplementationOnce(
      () => new Promise((_r, j) => { fail = j }),
    )
    let path = 'C:/a'
    const { result, rerender } = renderHook(() => useSearchPaths(path, [commit('g1')], true, false))
    path = 'C:/b'
    rerender()
    await waitFor(() => expect(api.readCommitPaths).toHaveBeenCalledWith('C:/b', ['g1']))
    await act(async () => { fail('旧仓库的错') })
    await waitFor(() => expect(result.current.lookup.git.get('g1')).toEqual(['g1.txt']))
    expect(result.current.status.gitError).toBeNull()
  })

  it('补拉失败后清空再搜：重新联网、错误提示消失', async () => {
    api.svnFetchLogPaths.mockRejectedValueOnce('连不上服务器')
    const list = [commit('svn:7', { vcs: 'svn', svnRev: 7 })]
    let searching = true
    const { result, rerender } = renderHook(() => useSearchPaths('C:/repo', list, searching, true))
    await waitFor(() => expect(result.current.status.svnError).toBe('连不上服务器'))
    searching = false
    rerender()
    searching = true
    rerender()
    await waitFor(() => expect(result.current.lookup.svn.get(7)).toEqual(['r7.lua']))
    expect(api.svnFetchLogPaths).toHaveBeenCalledTimes(2)
    expect(result.current.status.svnError).toBeNull()
  })

  it('标签关掉后，跑到一半的那一轮不再发请求', async () => {
    let release: () => void = () => {}
    api.readCommitPaths.mockImplementationOnce(
      (_p: string, oids: string[]) => new Promise((r) => { release = () => r(gitRows(oids)) }),
    )
    const many = Array.from({ length: 450 }, (_, i) => commit(`g${i}`))
    const { unmount } = renderHook(() => useSearchPaths('C:/repo', many, true, false))
    await waitFor(() => expect(api.readCommitPaths).toHaveBeenCalledTimes(1))
    unmount()
    await act(async () => { release() })
    expect(api.readCommitPaths).toHaveBeenCalledTimes(1)
  })
})
