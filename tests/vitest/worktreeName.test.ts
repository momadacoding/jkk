import { describe, expect, it } from 'vitest'
import { defaultWorktreeName, worktreeNameProblem } from '@/engine/worktreeName'

describe('worktreeNameProblem', () => {
  it.each(['wt-1766400000000', 'feature-x', 'fix_登录超时', 'v1.2'])('合法：%s', (n) => {
    expect(worktreeNameProblem(n)).toBeNull()
  })

  it('首尾空白不算', () => {
    expect(worktreeNameProblem('  wt  ')).toBeNull()
  })

  it.each([
    ['', '为空'],
    ['   ', '为空'],
    ['a/b', '/'],
    ['a\\b', '/'],
    ['..', '开头'],
    ['.hidden', '开头'],
    ['-x', '开头'],
    ['a b', '空格'],
    ['a:b', '空格'],
    ['a*b', '空格'],
    ['a~1', '空格'],
    ['a..b', '..'],
    ['a@{1}', '@{'],
    ['x.', '结尾'],
    ['x.lock', '结尾'],
    ['x.LOCK', '结尾'],
  ])('不合法：%j', (n, hint) => {
    expect(worktreeNameProblem(n)).toContain(hint)
  })

  it('太长', () => {
    expect(worktreeNameProblem('a'.repeat(101))).toContain('太长')
  })

  it('与已有的同名（不分大小写）', () => {
    expect(worktreeNameProblem('Feature', ['feature'])).toContain('已经有')
    expect(worktreeNameProblem('other', ['feature'])).toBeNull()
  })

  it('Windows 保留名（带不带扩展名、不分大小写）', () => {
    for (const n of ['con', 'NUL', 'com1', 'lpt9', 'aux.txt']) expect(worktreeNameProblem(n)).toContain('保留')
    expect(worktreeNameProblem('console')).toBeNull()
  })

  it('与已有分支同名：git 会检出那条分支而不是新建，拦下', () => {
    expect(worktreeNameProblem('feature', [], ['master', 'Feature'])).toContain('分支')
    expect(worktreeNameProblem('feature-2', [], ['feature'])).toBeNull()
  })

  it('@ 和 HEAD 不能当分支名', () => {
    expect(worktreeNameProblem('@')).toContain('分支名')
    expect(worktreeNameProblem('head')).toContain('分支名')
    expect(worktreeNameProblem('header')).toBeNull()
  })

  it('预填名字本身合法', () => {
    expect(worktreeNameProblem(defaultWorktreeName(1766400000000))).toBeNull()
  })
})
