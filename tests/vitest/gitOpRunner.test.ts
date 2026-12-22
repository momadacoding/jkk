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

  it.each(['git_cancelled', 'git_timeout'])('被结束（%s）：报错，照样刷新——仓库可能停在一半', async (code) => {
    const ended = { code, message: 'git pull 已停止' }
    const { d, calls } = deps(async () => { throw ended })
    const refresh = vi.fn(async () => { calls.push('refresh') })

    await runGitOp(d, 'pull', { path: '/repo' }, refresh)

    // pull 可能已经取回、合并了一半，push 可能已经到了远程：不刷新的话图和计数停在旧样子
    expect(calls).toEqual(['invoke', 'reportError:[object Object]', 'refresh'])
    expect(d.reportError).toHaveBeenCalledWith(ended)
    expect(d.clearError).not.toHaveBeenCalled()
  })

  it('被结束后刷新也失败：两个错误都报', async () => {
    const { d, calls } = deps(async () => { throw { code: 'git_timeout', message: 'x' } })
    const refresh = vi.fn(async () => { throw 'refresh broke' })

    await runGitOp(d, 'push', { path: '/repo' }, refresh)

    expect(calls).toEqual(['invoke', 'reportError:[object Object]', 'reportError:refresh broke'])
  })

  it('自己不抛：失败都交给 reportError', async () => {
    const { d } = deps(async () => { throw new Error('boom') })
    await expect(runGitOp(d, 'stash', { path: '/repo' }, async () => undefined)).resolves.toBe(false)
  })

  it('返回命令本身成没成：刷新失败不算命令失败，被结束算失败', async () => {
    // 调用方据此决定给不给「已完成」的提示（计划 2026-12-22-ui-feedback Task 2）
    const ok = deps(async () => undefined)
    expect(await runGitOp(ok.d, 'checkout', { path: '/repo' }, async () => undefined)).toBe(true)
    const refreshBroke = deps(async () => undefined)
    expect(await runGitOp(refreshBroke.d, 'checkout', { path: '/repo' }, async () => { throw 'x' })).toBe(true)
    const failed = deps(async () => { throw 'nope' })
    expect(await runGitOp(failed.d, 'checkout', { path: '/repo' }, async () => undefined)).toBe(false)
    const ended = deps(async () => { throw { code: 'git_cancelled', message: 'x' } })
    expect(await runGitOp(ended.d, 'pull', { path: '/repo' }, async () => undefined)).toBe(false)
  })
})
