import { describe, expect, it } from 'vitest'
import { commitGate, countConflicts, describeStageConflicts, operationControls, repoStateBanner } from '../../src/engine/conflicts'
import type { ConflictInfo, FileChange, FileStatus } from '../../src/engine/types'

const file = (path: string, status: FileStatus): FileChange => ({
  path, status, additions: 0, deletions: 0,
})

describe('countConflicts', () => {
  it('只数 conflicted', () => {
    expect(countConflicts([
      file('a.txt', 'conflicted'),
      file('b.txt', 'modified'),
      file('c.txt', 'conflicted'),
    ])).toBe(2)
  })

  it('空列表为 0', () => {
    expect(countConflicts([])).toBe(0)
  })
})

describe('repoStateBanner', () => {
  it('normal 不显示横幅', () => {
    expect(repoStateBanner('normal', 0)).toBeNull()
  })

  it('normal 下即便有冲突标记也不显示（没有进行中的操作可收尾）', () => {
    expect(repoStateBanner('normal', 2)).toBeNull()
  })

  it('进行中且有冲突时带上冲突数', () => {
    expect(repoStateBanner('merge', 3)).toBe('merge in progress · 3 个文件有冲突')
  })

  it('没有冲突时不编造「已处理」——interactive rebase 停在 edit 上本来就没有冲突', () => {
    expect(repoStateBanner('rebase', 0)).toBe('rebase in progress')
  })

  // 第 74 条：冲突都解决了、Staged 又是空的，用户以为没事可做，仓库就一直停在合并中
  it('merge 没有未解决的冲突时提示提交以完成合并', () => {
    expect(repoStateBanner('merge', 0)).toBe('merge in progress · 没有未解决的冲突，提交以完成合并')
  })

  it('cherry-pick / revert 同样提示提交收尾', () => {
    expect(repoStateBanner('cherry-pick', 0)).toBe('cherry-pick in progress · 没有未解决的冲突，提交以完成 cherry-pick')
    expect(repoStateBanner('revert', 0)).toBe('revert in progress · 没有未解决的冲突，提交以完成 revert')
  })

  it('一次挑多个提交时说明还有后续，不说提交以完成', () => {
    expect(repoStateBanner('cherry-pick-sequence', 0)).toBe('cherry-pick in progress（一次处理多个提交）')
    expect(repoStateBanner('revert-sequence', 2)).toBe('revert in progress（一次处理多个提交） · 2 个文件有冲突')
  })
})

describe('commitGate', () => {
  it('平时什么都不改', () => {
    expect(commitGate('normal', 0, 1)).toEqual({ label: 'Commit', blocked: null, note: null })
  })

  it('还没有提交（空仓库、orphan 分支）时勾了 Amend：拦下，git 只会报 nothing to amend', () => {
    expect(commitGate('normal', 0, 1, true, false).blocked).toBe('还没有提交，没有可以 Amend 的提交，取消勾选后再提交')
  })

  it('还没有提交、没勾 Amend：照常可以做首次提交', () => {
    expect(commitGate('normal', 0, 1, false, false)).toEqual({ label: 'Commit', blocked: null, note: null })
  })

  it('有未解决的冲突时拦下并说清还剩几个', () => {
    expect(commitGate('merge', 2, 0).blocked).toBe('还有 2 个冲突文件未解决，解决并暂存之后才能提交')
  })

  it('不在任何操作中间也会有未解决冲突（stash pop 撞车），照样拦', () => {
    expect(commitGate('normal', 1, 0).blocked).toBe('还有 1 个冲突文件未解决，解决并暂存之后才能提交')
  })

  it('merge 中按钮叫「提交合并」', () => {
    expect(commitGate('merge', 0, 3)).toEqual({ label: '提交合并', blocked: null, note: null })
  })

  it('merge 中 Staged 为空也能提交，并说明为什么', () => {
    expect(commitGate('merge', 0, 0)).toEqual({
      label: '提交合并',
      blocked: null,
      note: 'Staged 为空也可以提交：合并提交记下的是「这两条历史已经合到一起」。',
    })
  })

  it('cherry-pick / revert 中 Staged 为空时说明会记一个空提交', () => {
    expect(commitGate('cherry-pick', 0, 0)).toEqual({
      label: '提交 cherry-pick',
      blocked: null,
      note: '结果与当前 HEAD 相同，提交会记一个没有改动的 cherry-pick 提交。',
    })
    expect(commitGate('revert', 0, 0).label).toBe('提交 revert')
  })

  it('rebase 中不改按钮：收尾是 rebase --continue，不是一次普通提交', () => {
    expect(commitGate('rebase', 0, 0)).toEqual({ label: 'Commit', blocked: null, note: null })
  })

  it('一次挑多个提交时不改按钮：提交只了结当前这一个，不是收尾', () => {
    expect(commitGate('cherry-pick-sequence', 0, 0)).toEqual({ label: 'Commit', blocked: null, note: null })
    expect(commitGate('revert-sequence', 0, 0)).toEqual({ label: 'Commit', blocked: null, note: null })
  })

  it('一次挑多个提交时仍然拦未解决的冲突', () => {
    expect(commitGate('cherry-pick-sequence', 1, 0).blocked).toBe('还有 1 个冲突文件未解决，解决并暂存之后才能提交')
  })

  // git 在这些状态下拒绝 --amend，只给英文原文
  it('合并 / cherry-pick / revert 进行中勾了 Amend 时拦下', () => {
    expect(commitGate('merge', 0, 0, true).blocked).toBe('merge 进行中不能 Amend，取消勾选后再提交')
    expect(commitGate('cherry-pick', 0, 1, true).blocked).toBe('cherry-pick 进行中不能 Amend，取消勾选后再提交')
    expect(commitGate('revert-sequence', 0, 1, true).blocked).toBe('revert 进行中不能 Amend，取消勾选后再提交')
  })

  it('rebase 中允许 Amend：停在 edit 上改提交正是 rebase 的用法', () => {
    expect(commitGate('rebase', 0, 0, true).blocked).toBeNull()
  })

  it('平时勾 Amend 不拦', () => {
    expect(commitGate('normal', 0, 0, true).blocked).toBeNull()
  })

  it('冲突优先于 Amend 说', () => {
    expect(commitGate('merge', 2, 0, true).blocked).toBe('还有 2 个冲突文件未解决，解决并暂存之后才能提交')
  })
})

describe('describeStageConflicts', () => {
  const STAGE = { oid: 'a'.repeat(40), mode: 0o100644 }
  const info = (path: string, over: Partial<ConflictInfo> = {}): ConflictInfo => ({
    path, code: 'UU', base: STAGE, ours: STAGE, theirs: STAGE,
    case: 'markers', reason: null, driver: null, sameAsHead: false, ...over,
  })
  const unstaged = [
    file('c.txt', 'conflicted'),
    file('clean.txt', 'conflicted'),
    file('img.png', 'conflicted'),
    file('du.txt', 'conflicted'),
    file('a.txt', 'modified'),
  ]
  const infos = [
    info('c.txt'),
    info('clean.txt', { case: 'noMarkers' }),
    info('img.png', { case: 'notTextMerged', reason: 'binaryContent' }),
    info('du.txt', { case: 'deleteModify', code: 'DU', ours: null }),
  ]

  it('普通文件不拦', () => {
    expect(describeStageConflicts(['a.txt'], unstaged, infos)).toBeNull()
  })

  it('没有冲突标记、二进制冲突、一边删一边改都不拦', () => {
    expect(describeStageConflicts(['clean.txt', 'img.png', 'du.txt', 'a.txt'], unstaged, infos)).toBeNull()
  })

  it('有冲突标记的文件要确认，默认按钮是取消，文件名写进标题', () => {
    const req = describeStageConflicts(['c.txt'], unstaged, infos)
    expect(req).not.toBeNull()
    expect(req?.title).toContain('c.txt')
    expect(req?.focusCancel).toBe(true)
  })

  it('混着普通文件：清单只列有标记的那个，并说明取消后整批都不暂存', () => {
    const req = describeStageConflicts(['a.txt', 'c.txt', 'clean.txt'], unstaged, infos)
    expect(req?.message).toContain('c.txt')
    expect(req?.message).not.toContain('clean.txt')
    expect(req?.message).toMatch(/3 个文件都不暂存/)
  })

  it('冲突信息还没读到（null）：冲突文件一律拦，不当成「没有标记」', () => {
    const req = describeStageConflicts(['clean.txt'], unstaged, null)
    expect(req?.message).toContain('clean.txt')
    expect(req?.message).toMatch(/还没读到/)
  })

  it('读到的冲突信息里没有这个文件（status 比冲突信息新）：同样按没读到拦', () => {
    const req = describeStageConflicts(['clean.txt'], unstaged, [])
    expect(req?.message).toContain('clean.txt')
    expect(req?.message).toMatch(/还没读到/)
  })

  it('冲突信息没读到，但要暂存的都是普通文件：不拦', () => {
    expect(describeStageConflicts(['a.txt'], unstaged, null)).toBeNull()
  })

  it('空路径列表不拦', () => {
    expect(describeStageConflicts([], unstaged, null)).toBeNull()
  })

  it('多个文件有标记：标题写个数，清单逐个列出', () => {
    const more = [...unstaged, file('d.txt', 'conflicted')]
    const req = describeStageConflicts(['c.txt', 'd.txt'], more, [...infos, info('d.txt')])
    expect(req?.title).toContain('2 个文件')
    expect(req?.message).toContain('c.txt')
    expect(req?.message).toContain('d.txt')
  })

  it('有标记的和没读到的同时存在：两组分开列', () => {
    const more = [...unstaged, file('e.txt', 'conflicted')]
    const req = describeStageConflicts(['c.txt', 'e.txt'], more, infos)
    expect(req?.message).toMatch(/还有冲突标记[^]*c\.txt/)
    expect(req?.message).toMatch(/还没读到[^]*e\.txt/)
  })
})

describe('operationControls（第 51 条）', () => {
  it('没有进行中的操作：没有按钮', () => {
    expect(operationControls('normal', 0, null)).toBeNull()
    // 后端不会报别的值；报了也不猜它的收尾命令
    expect(operationControls('bisect', 0, null)).toBeNull()
  })

  it('还有冲突时 Continue 不可用并说明原因，Abort 仍可用', () => {
    const c = operationControls('merge', 2, null)!
    expect(c.continueBlocked).toBe('还有 2 个冲突文件未解决，解决并暂存之后才能继续')
    expect(c.abortBlocked).toBeNull()
  })

  it('按钮名字跟着操作走', () => {
    const merge = operationControls('merge', 0, null)!
    expect(merge.continueLabel).toBe('继续合并')
    expect(merge.abortLabel).toBe('放弃合并')
    expect(merge.continueBlocked).toBeNull()
    expect(operationControls('rebase', 0, null)!.continueLabel).toBe('继续 rebase')
    expect(operationControls('cherry-pick', 0, null)!.abortLabel).toBe('放弃 cherry-pick')
    expect(operationControls('revert-sequence', 0, null)!.continueLabel).toBe('继续 revert')
  })

  it('merge 的 Continue 用 git 生成的说明：提示要自己写说明就用提交框', () => {
    expect(operationControls('merge', 0, null)!.continueTitle).toContain('提交合并')
  })

  it('Abort 一律二次确认，默认按钮是取消，说明会丢掉已解决的部分', () => {
    for (const state of ['merge', 'rebase', 'cherry-pick', 'revert', 'cherry-pick-sequence', 'revert-sequence']) {
      const m = operationControls(state, 0, null)!.abortConfirm
      expect(m.danger).toBe(true)
      expect(m.focusCancel).toBe(true)
      expect(m.message).toContain('解决过的冲突')
      expect(m.message).toContain('--abort')
    }
  })

  it('一次处理多个提交：放弃会连已经处理完的一起撤掉，要写出来', () => {
    expect(operationControls('cherry-pick-sequence', 0, null)!.abortConfirm.message).toContain('已经挑过来的提交')
    expect(operationControls('revert-sequence', 0, null)!.abortConfirm.message).toContain('已经撤销的提交')
    expect(operationControls('rebase', 0, null)!.abortConfirm.message).toContain('已经重放的提交')
  })

  it('git am 停下：按钮与确认框说 am，不说 rebase（review 第 5 条）', () => {
    const c = operationControls('am', 0, null)!
    expect(c.continueLabel).toBe('继续 am')
    expect(c.continueTitle).toContain('git am --continue')
    expect(c.abortConfirm.message).toContain('git am --abort')
    expect(c.abortConfirm.message).not.toContain('rebase')
    expect(c.replaysMore).toBe(false)
  })

  it('merge 开始前就有未提交改动时 git 不保证还原，确认框里说清楚', () => {
    expect(operationControls('merge', 0, null)!.abortConfirm.message).toContain('不保证')
  })

  it('SVN 流程没收尾时两个按钮都让位给 SVN 横幅', () => {
    const c = operationControls('rebase', 0, '上次更新没有收尾，先用上方横幅里的按钮处理')!
    expect(c.continueBlocked).toBe('上次更新没有收尾，先用上方横幅里的按钮处理')
    expect(c.abortBlocked).toBe('上次更新没有收尾，先用上方横幅里的按钮处理')
  })

  it('有冲突又有 SVN 原因时先说 SVN：处理冲突也解决不了它', () => {
    expect(operationControls('rebase', 3, '有一次同步正在进行，等它结束')!.continueBlocked)
      .toBe('有一次同步正在进行，等它结束')
  })

  it('rebase 与一次处理多个提交的 Continue 会接着合并后面的提交，要过 merge driver 检查', () => {
    expect(operationControls('rebase', 0, null)!.replaysMore).toBe(true)
    expect(operationControls('cherry-pick-sequence', 0, null)!.replaysMore).toBe(true)
    expect(operationControls('revert-sequence', 0, null)!.replaysMore).toBe(true)
    expect(operationControls('merge', 0, null)!.replaysMore).toBe(false)
    expect(operationControls('cherry-pick', 0, null)!.replaysMore).toBe(false)
  })
})
