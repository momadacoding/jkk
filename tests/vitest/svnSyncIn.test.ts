import { describe, expect, it } from 'vitest'
import {
  describeSyncAction,
  describeSyncInPreview,
  describeUnstaged,
  SYNC_IN_CHECKING,
  describeSyncOutcome,
  expectFromPreview,
  syncActions,
  type SyncInPreview,
} from '@/engine/svnSyncIn'

const preview: SyncInPreview = {
  origBranch: 'work',
  origHead: 'h'.repeat(40),
  baselineOid: 'b'.repeat(40),
  baselineRev: 1,
  targetRev: 3,
  catchUpRev: null,
}

describe('expectFromPreview', () => {
  it('把预览里的事实原样带回去做锁内复核', () => {
    expect(expectFromPreview(preview)).toEqual({
      // 分支名也要带：切到指向同一提交的另一条分支时 OID 不变（PR #49 review 第三轮 #6）
      origBranch: 'work',
      origHead: preview.origHead,
      baselineOid: preview.baselineOid,
    })
  })
})

describe('describeSyncInPreview', () => {
  it('只说从哪个 revision 更新到哪个', () => {
    expect(describeSyncInPreview(preview)).toBe('r1 → r3')
  })

  it('服务器没有新提交时照实说：后端照样走完整流程，不能说成只整理基线', () => {
    const m = describeSyncInPreview({ ...preview, targetRev: 1 })
    expect(m).toContain('没有比 r1 更新的提交')
    expect(m).toContain('仍会')
  })

  it('工作副本被外部更新过：说出会先跟上基线，起点是跟上的那个 revision（计划 A16）', () => {
    const m = describeSyncInPreview({ ...preview, catchUpRev: 2, targetRev: 3 })
    expect(m).toContain('先把基线跟上')
    expect(m).toContain('r2 → r3')
    expect(describeSyncInPreview({ ...preview, catchUpRev: 3, targetRev: 3 })).toContain('没有比 r3 更新的提交')
  })
})

describe('describeUnstaged', () => {
  it('只在做完、且之前有暂存时提示；stageLost 等结局自己会说', () => {
    expect(describeUnstaged({ kind: 'done', newRev: 3 }, ['Code/A.cs'])?.detail).toContain('Code/A.cs')
    expect(describeUnstaged({ kind: 'done', newRev: 3 }, [])).toBeNull()
    expect(describeUnstaged({ kind: 'stageLost', newRev: 3, stashOid: null, files: [] }, ['Code/A.cs'])).toBeNull()
    expect(describeUnstaged(null, ['Code/A.cs'])).toBeNull()
  })
})

describe('describeSyncOutcome', () => {
  it('成功不打扰', () => {
    expect(describeSyncOutcome({ kind: 'done', newRev: 3 })).toBeNull()
  })

  it('tone：还要用户动手的是 attention，只是告知的是 ok（提示框按它选图标）', () => {
    const stash = 's'.repeat(40)
    const tone = (o: Parameters<typeof describeSyncOutcome>[0]) => describeSyncOutcome(o)!.tone
    expect(tone({ kind: 'aborted' })).toBe('ok')
    expect(tone({ kind: 'settled', stashOid: stash, rolledBack: false })).toBe('ok')
    expect(tone({ kind: 'settled', stashOid: stash, rolledBack: true })).toBe('ok')
    expect(tone({ kind: 'rebaseConflict', files: ['a'] })).toBe('attention')
    expect(tone({ kind: 'stashConflict', files: ['a'], stashOid: stash })).toBe('attention')
    expect(tone({ kind: 'stashBlocked', collisions: ['a'], stashOid: stash })).toBe('attention')
    // 「没有自动放回」：文件里可能留着冲突标记，要用户自己处理
    expect(tone({ kind: 'released', stashOid: stash, rolledBack: false })).toBe('attention')
  })

  it('rebase 冲突：列出文件，并指向横幅上的继续 / 放弃', () => {
    const n = describeSyncOutcome({ kind: 'rebaseConflict', files: ['Code/A.cs'] })!
    expect(n.detail).toContain('Code/A.cs')
    expect(n.detail).toContain('继续')
    expect(n.detail).toContain('放弃')
  })

  it('撞名：列出文件并说明一个字节都没放回、备份在哪', () => {
    const n = describeSyncOutcome({
      kind: 'stashBlocked',
      collisions: ['Code/N.cs'],
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
    })!
    expect(n.detail).toContain('Code/N.cs')
    expect(n.detail).toContain('f2208125aa')
  })

  it('在放回改动那一步放弃：不能说「已放回」，要说备份在 stash 里、分支已在新基线上（2c review I1）', () => {
    const n = describeSyncOutcome({
      kind: 'released',
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
      rolledBack: false,
    })!
    expect(n.detail).not.toContain('已放回')
    expect(n.detail).toContain('f2208125aa')
    expect(n.detail).toContain('stash')
    expect(n.detail).toContain('新基线')
  })

  it('冲突之后继续收尾：要说备份还在 stash 里，不能暗示已清理（PR #49 review 第四轮 P1-2）', () => {
    const fwd = describeSyncOutcome({
      kind: 'settled',
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
      rolledBack: false,
    })!
    expect(fwd.detail).toContain('f2208125aa')
    expect(fwd.detail).toContain('stash')
    expect(fwd.title).toContain('更新')
    const back = describeSyncOutcome({
      kind: 'settled',
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
      rolledBack: true,
    })!
    expect(back.detail).toContain('更新前')
    expect(back.detail).not.toContain('新基线')
  })

  it('放回改动那一步的「继续」确认框不能说会清理备份', () => {
    const m = describeSyncAction('syncContinue', 'applying-stash').message
    expect(m).not.toContain('清理')
    expect(m).toContain('stash')
  })

  it('回退途中放弃放回：分支在更新前的位置，不能说在新基线上（PR #49 review #3）', () => {
    const n = describeSyncOutcome({
      kind: 'released',
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
      rolledBack: true,
    })!
    expect(n.detail).not.toContain('新基线')
    expect(n.detail).toContain('更新前')
    expect(n.detail).not.toContain('已放回')
    expect(n.detail).toContain('f2208125aa')
  })

  it('stash 冲突给出备份 OID', () => {
    const n = describeSyncOutcome({
      kind: 'stashConflict',
      files: ['Code/A.cs'],
      stashOid: 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be',
    })!
    expect(n.detail).toContain('Code/A.cs')
    expect(n.detail).toContain('f2208125aa')
  })

  it('暂存与磁盘不同（Review 3 第 1 条）：点名文件，说清暂存的那一份在 stash 里、怎么取回', () => {
    const oid = 'f2208125aad7d35d63ee9495ad0a6cc3c1ce21be'
    const n = describeSyncOutcome({ kind: 'stageLost', newRev: 2, stashOid: oid, files: ['Code/B.cs'] })!
    expect(n.tone).toBe('attention')
    expect(n.title).toContain('更新完成')
    expect(n.detail).toContain('Code/B.cs')
    expect(n.detail).toContain('没有丢')
    expect(n.detail).toContain(`git show ${oid}^2:`)
    expect(n.detail).toContain(`git restore --source=${oid}^2 --staged`)
    expect(n.detail).not.toContain('需要的话重新暂存一次')

    const back = describeSyncOutcome({ kind: 'stageLost', newRev: null, stashOid: oid, files: ['Code/B.cs'] })!
    expect(back.title).toContain('放弃')
    expect(back.detail).toContain('更新前')
  })

  it('stash 已经不在了（崩溃恢复）：不提备份，只让用户重新暂存', () => {
    const n = describeSyncOutcome({ kind: 'stageLost', newRev: 2, stashOid: null, files: [] })!
    expect(n.detail).toContain('重新暂存')
    expect(n.detail).not.toContain('stash')
  })
})

describe('syncActions', () => {
  it('start 只有「清除记录」：它的定义就是还没动任何东西（计划 A10）', () => {
    const a = syncActions('start')
    expect(a.map((x) => x.id)).toEqual(['syncAbort'])
    expect(a[0].label).toContain('清除')
  })

  it('中间 phase 都有继续与放弃', () => {
    for (const p of ['stashing', 'stashed', 'capturing-baseline', 'publishing-baseline', 'baseline-ready', 'rebase', 'applying-stash']) {
      expect(syncActions(p).map((x) => x.id), p).toEqual(['syncContinue', 'syncAbort'])
    }
  })

  it('认不出的 phase 不给按钮（多半是 sync_out，Phase 3 才有）', () => {
    expect(syncActions('svn-staged')).toEqual([])
  })
})

describe('describeSyncAction', () => {
  it('rebase 阶段放弃要说清：基线保持新的，分支会落后于它', () => {
    const m = describeSyncAction('syncAbort', 'rebase')
    expect(m.message).toContain('基线')
    expect(m.danger).toBe(true)
  })

  it('applying-stash 阶段放弃要说清备份留在 stash 列表里', () => {
    expect(describeSyncAction('syncAbort', 'applying-stash').message).toContain('stash')
  })

  it('S5 之后放弃要说清 SVN 侧不退回、可能要重建基线（计划 A5）', () => {
    const m = describeSyncAction('syncAbort', 'capturing-baseline')
    expect(m.message).toContain('重建基线')
  })

  it('S5 之后放弃要说清已换成新版的文件保留服务器内容、碰过的只能继续（2026-11-28 修订 A5）', () => {
    const m = describeSyncAction('syncAbort', 'stashed')
    expect(m.message).toContain('保留服务器上的内容')
    expect(m.message).toContain('不能放弃')
    expect(m.message).toContain('「继续」')
  })

  it('update 还没跑或基线已发布时，放弃不提保留服务器内容（那时不会发生）', () => {
    for (const phase of ['stashing', 'baseline-ready']) {
      const m = describeSyncAction('syncAbort', phase)
      expect(m.message).toContain('重建基线')
      expect(m.message).not.toContain('不能放弃')
    }
  })

  it('继续不是危险操作', () => {
    expect(describeSyncAction('syncContinue', 'rebase').danger).toBeFalsy()
  })
})

describe('文案按纯文本渲染', () => {
  it('任何一段都不能带 Markdown 记号（2b 第二轮 review R4 的教训）', () => {
    const texts: string[] = []
    const push = (m: { title: string; message: string; warning?: string }) =>
      texts.push(m.title, m.message, m.warning ?? '')
    push(SYNC_IN_CHECKING)
    texts.push(
      describeSyncInPreview(preview),
      describeSyncInPreview({ ...preview, targetRev: 1 }),
      describeSyncInPreview({ ...preview, catchUpRev: 2 }),
      describeUnstaged({ kind: 'done', newRev: 3 }, ['A'])!.detail,
    )
    for (const p of ['start', 'stashed', 'capturing-baseline', 'rebase', 'applying-stash']) {
      push(describeSyncAction('syncContinue', p))
      push(describeSyncAction('syncAbort', p))
    }
    for (const o of [
      { kind: 'aborted' as const },
      { kind: 'rebaseConflict' as const, files: ['A'] },
      { kind: 'stashConflict' as const, files: ['A'], stashOid: 'x'.repeat(40) },
      { kind: 'stashBlocked' as const, collisions: ['N'], stashOid: 'x'.repeat(40) },
      { kind: 'released' as const, stashOid: 'x'.repeat(40), rolledBack: false },
      { kind: 'released' as const, stashOid: 'x'.repeat(40), rolledBack: true },
      { kind: 'settled' as const, stashOid: 'x'.repeat(40), rolledBack: false },
      { kind: 'settled' as const, stashOid: 'x'.repeat(40), rolledBack: true },
      { kind: 'stageLost' as const, newRev: 2, stashOid: 'x'.repeat(40), files: ['B'] },
      { kind: 'stageLost' as const, newRev: 2, stashOid: 'x'.repeat(40), files: [] },
      { kind: 'stageLost' as const, newRev: null, stashOid: null, files: [] },
    ]) {
      const n = describeSyncOutcome(o)!
      texts.push(n.title, n.detail)
    }
    for (const t of texts) expect(t).not.toContain('**')
  })
})
