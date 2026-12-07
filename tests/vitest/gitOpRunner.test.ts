import { describe, expect, it, vi } from 'vitest'
import { runGitOp, type GitOpDeps } from '@/components/gitOpRunner'

function deps(invokeImpl: () => Promise<unknown>) {
  const calls: string[] = []
  const d: GitOpDeps = {
    invoke: vi.fn(async () => {
      calls.push('invoke')
      return invokeImpl()
    }),
    clearError: vi.fn(() => { calls.push('clearError') }),
    reportError: vi.fn((err: unknown) => { calls.push(`reportError:${String(err)}`) }),
  }
  return { d, calls }
}

describe('runGitOp', () => {
  it('命令成功：先清掉旧的错误条，再刷新', async () => {
    const { d, calls } = deps(async () => undefined)
    const refresh = vi.fn(async () => { calls.push('refresh') })

    await runGitOp(d, 'fetch', { path: '/repo' }, refresh)

    expect(d.invoke).toHaveBeenCalledWith('fetch', { path: '/repo' })
    expect(calls).toEqual(['invoke', 'clearError', 'refresh'])
    expect(d.reportError).not.toHaveBeenCalled()
  })

  it('命令失败：报新错误，不清、不刷新', async () => {
    const { d, calls } = deps(async () => { throw 'ssh: Could not resolve hostname' })
    const refresh = vi.fn(async () => undefined)

    await runGitOp(d, 'push', { path: '/repo' }, refresh)

    expect(calls).toEqual(['invoke', 'reportError:ssh: Could not resolve hostname'])
    expect(d.clearError).not.toHaveBeenCalled()
    expect(refresh).not.toHaveBeenCalled()
  })

  it('命令成功但刷新失败：刷新的错误要留下，不被清掉', async () => {
    const { d, calls } = deps(async () => undefined)
    const refresh = vi.fn(async () => { throw 'refresh broke' })

    await runGitOp(d, 'pull', { path: '/repo' }, refresh)

    // 清在刷新之前，刷新报的错是最后一个，横幅上看得到
    expect(calls).toEqual(['invoke', 'clearError', 'reportError:refresh broke'])
  })

  it('自己不抛：失败都交给 reportError', async () => {
    const { d } = deps(async () => { throw new Error('boom') })
    await expect(runGitOp(d, 'stash', { path: '/repo' }, async () => undefined)).resolves.toBeUndefined()
  })
})
