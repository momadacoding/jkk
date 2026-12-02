import { describe, expect, it } from 'vitest'
import { branchOfWorktree, worktreeOfBranch } from '@/engine/sidebarLink'
import type { RefPointer, Worktree } from '@/engine/types'

const ref = (name: string, hash: string, kind: RefPointer['kind'] = 'branch'): RefPointer => ({
  name, hash, kind, ahead: null, behind: null, goneUpstream: null,
})

const wt = (name: string, branch: string, head: string, isMain = false): Worktree => ({
  name, path: `C:\\repo\\.worktrees\\${name}`, head, branch, isMain,
})

const refs = [
  ref('refs/heads/master', 'aaa'),
  ref('refs/heads/feat/x', 'bbb'),
  ref('refs/heads/lonely', 'ccc'),
  ref('refs/remotes/origin/feat/x', 'ddd', 'remote'),
]
const worktrees = [
  wt('repo', 'master', 'aaa', true),
  wt('wt-x', 'feat/x', 'bbb'),
  wt('wt-detached', 'detached', 'eee'),
]

describe('worktreeOfBranch', () => {
  it('本地分支被某个 worktree 检出时返回该 worktree', () => {
    expect(worktreeOfBranch(worktrees, refs, 'feat/x', 'bbb')?.name).toBe('wt-x')
    expect(worktreeOfBranch(worktrees, refs, 'master', 'aaa')?.name).toBe('repo')
  })

  it('没有 worktree 检出该分支时返回 null', () => {
    expect(worktreeOfBranch(worktrees, refs, 'lonely', 'ccc')).toBeNull()
  })

  it('远程分支不联动：origin/feat/x 不是本地分支', () => {
    expect(worktreeOfBranch(worktrees, refs, 'origin/feat/x', 'ddd')).toBeNull()
  })

  it('worktree 列表比 refs 旧（HEAD 已前移）时仍按分支名匹配', () => {
    expect(worktreeOfBranch(worktrees, [ref('refs/heads/feat/x', 'fff')], 'feat/x', 'fff')?.name).toBe('wt-x')
  })

  it('真有一个叫 detached 的分支时，不误配游离 HEAD 的 worktree', () => {
    const withDetached = [...refs, ref('refs/heads/detached', '999')]
    expect(worktreeOfBranch(worktrees, withDetached, 'detached', '999')).toBeNull()
  })

  it('不同位置的同名目录：返回检出该分支的那一个，靠路径区分', () => {
    const same = [
      { ...wt('app', 'master', 'aaa', true), path: 'C:\\x\\app' },
      { ...wt('app', 'feat/x', 'bbb'), path: 'C:\\y\\app' },
    ]
    expect(worktreeOfBranch(same, refs, 'feat/x', 'bbb')?.path).toBe('C:\\y\\app')
    expect(worktreeOfBranch(same, refs, 'master', 'aaa')?.path).toBe('C:\\x\\app')
  })

  it('空列表安全', () => {
    expect(worktreeOfBranch([], refs, 'master', 'aaa')).toBeNull()
    expect(worktreeOfBranch(worktrees, [], 'master', 'aaa')).toBeNull()
  })
})

describe('branchOfWorktree', () => {
  it('worktree 在本地分支上时返回分支名', () => {
    expect(branchOfWorktree(refs, worktrees[1])).toBe('feat/x')
  })

  it('游离 HEAD 的 worktree 返回 null', () => {
    expect(branchOfWorktree(refs, worktrees[2])).toBeNull()
  })

  it('游离 HEAD 不选中恰好叫 detached 的分支', () => {
    expect(branchOfWorktree([...refs, ref('refs/heads/detached', '999')], worktrees[2])).toBeNull()
  })

  it('分支已不在 refs 里（刚被删）时返回 null', () => {
    expect(branchOfWorktree(refs, wt('wt-gone', 'gone', '123'))).toBeNull()
  })

  it('branch 为空串时返回 null', () => {
    expect(branchOfWorktree(refs, wt('wt-empty', '', '123'))).toBeNull()
  })
})
