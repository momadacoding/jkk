import { describe, expect, it } from 'vitest'
import {
  abortLabel,
  continueFailure,
  describeRecovery,
  describeStrandedEdits,
  needsRecovery,
  nextStrandedEdits,
  stoppedOnConflicts,
} from '@/engine/syncRecovery'
import type { SyncState, UnfinishedSync } from '@/engine/svnJournal'
import type { SvnConflict } from '@/engine/svnConflicts'

const base: UnfinishedSync = {
  flow: 'sync_in',
  phase: 'stashed',
  opid: 'op',
  startedAt: 1,
  origBranch: 'work',
  wip: { onBaseline: true, commits: 25, stashFiles: 8 },
}
const state = (u: UnfinishedSync | null): SyncState => ({ locked: false, holder: null, unfinished: u })

describe('needsRecovery', () => {
  it('更新的记录、工作区在 svn/base 上：弹', () => {
    expect(needsRecovery(state(base))).toBe(true)
  })

  it('同步进行中（锁着）也弹：「继续」跑起来时框不能消失', () => {
    expect(needsRecovery({ ...state(base), locked: true })).toBe(true)
  })

  it('还在用户的分支上（stashing、刚压完 stash、rebase 冲突）：不弹，横幅照旧', () => {
    expect(needsRecovery(state({ ...base, phase: 'stashing', wip: { onBaseline: false } }))).toBe(false)
    expect(needsRecovery(state({ ...base, phase: 'rebase', wip: { onBaseline: false } }))).toBe(false)
  })

  it('手动跟进、交付、跟进的记录不弹', () => {
    expect(needsRecovery(state({ ...base, flow: 'follow_manual' }))).toBe(false)
    expect(needsRecovery(state({ ...base, flow: 'sync_out' }))).toBe(false)
    expect(needsRecovery(state({ ...base, flow: 'follow' }))).toBe(false)
  })

  it('旧后端没发 wip、没有记录、读不出来：不弹', () => {
    expect(needsRecovery(state({ ...base, wip: undefined }))).toBe(false)
    expect(needsRecovery(state(null))).toBe(false)
    expect(needsRecovery({ readError: 'x' })).toBe(false)
    expect(needsRecovery(null)).toBe(false)
    expect(needsRecovery(undefined)).toBe(false)
  })
})

describe('describeRecovery', () => {
  it('文件被占：第一句叫人关掉文件再点「继续」，第二句说改动在哪', () => {
    const m = describeRecovery({
      ...base,
      lastError: { code: 'sync_in_files_in_use', message: '  Audio/a.txt —— Zed (PID 1)', at: 0 },
    })
    expect(m.next).toContain('关掉')
    expect(m.next).toContain('「继续」')
    expect(m.wip).toBe(
      '你的改动没丢：25 个提交在分支 work 上，8 个没提交的文件在 stash 里。' +
        '现在工作区是服务器原版，不是你的分支，别在这里改文件。',
    )
    expect(m.lastFailure?.message).toContain('Zed (PID 1)')
    expect(m.lastFailure?.when).toMatch(/^\d\d:\d\d$/)
  })

  it('没有记下原因（旧版本的记录）：只说点「继续」，不编原因', () => {
    const m = describeRecovery(base)
    expect(m.next).toBe('点「继续」把这次更新跑完。')
    expect(m.lastFailure).toBeNull()
  })

  it('其他原因：指向上次失败的说明', () => {
    const m = describeRecovery({ ...base, lastError: { code: 'sync_in_update_failed', message: 'm', at: 0 } })
    expect(m.next).toContain('上次失败的说明')
  })

  it('数字读不出来、没有 stash、没有新提交：不写假的数字', () => {
    expect(describeRecovery({ ...base, wip: { onBaseline: true } }).wip).toContain('提交都在分支 work 上')
    expect(describeRecovery({ ...base, wip: { onBaseline: true, commits: 0 } }).wip).toContain(
      '分支 work 上没有新提交',
    )
    expect(describeRecovery({ ...base, wip: { onBaseline: true, commits: 2 } }).wip).not.toContain('stash')
  })

  it('「放弃」按钮点名回到哪个分支', () => {
    expect(abortLabel(base)).toBe('放弃这次更新，回到 work')
    expect(abortLabel({ ...base, origBranch: undefined })).toBe('放弃这次更新')
  })

  it('不是冲突停住的、冲突还没读到：不列，详情照旧展开（原文就是下一步，比如要关掉的文件）', () => {
    const m = describeRecovery({
      ...base,
      lastError: { code: 'sync_in_files_in_use', message: 'Audio/a.txt', at: 0 },
    })
    expect(m.conflicts).toBeNull()
    expect(m.lastFailure?.open).toBe(true)
    expect(stoppedOnConflicts({ ...base, lastError: { code: 'sync_in_files_in_use', message: '', at: 0 } })).toBe(
      false,
    )
  })
})

describe('describeRecovery：停在冲突上（设计 2026-12-05 §5.4）', () => {
  const stuck: UnfinishedSync = {
    ...base,
    lastError: { code: 'sync_in_update_conflict', message: 'svn update 产生了本应用不能放行的冲突……', at: 0 },
  }
  const conflict = (path: string, over: Partial<SvnConflict> = {}): SvnConflict => ({
    path,
    text: false,
    props: false,
    tree: true,
    dir: false,
    gitManaged: false,
    resolvable: false,
    stopsUpdate: true,
    mergeable: false,
    treeDetail: { operation: 'update', action: 'delete', reason: 'edit', kind: 'file' },
    ...over,
  })

  it('判定按错误码', () => {
    expect(stoppedOnConflicts(stuck)).toBe(true)
    expect(stoppedOnConflicts(base)).toBe(false)
  })

  it('详情默认折叠：冲突已经列在最上面，原文只是同一件事的长版本', () => {
    expect(describeRecovery(stuck, [conflict('Code/Old')]).lastFailure?.open).toBe(false)
  })

  it('只列卡住更新的冲突，每行带 A2 的说明；下一步写清有几处', () => {
    const m = describeRecovery(stuck, [
      conflict('Code/Gone.cs'),
      // jkk 里能解决的：更新走完后照常弹冲突列表，这里不列
      conflict('Art/x.psd', { tree: false, text: true, resolvable: true, stopsUpdate: false, treeDetail: null }),
      conflict('Code/A.cs', { tree: false, text: true, gitManaged: true, treeDetail: null }),
    ])
    expect(m.conflicts?.map((c) => c.path)).toEqual(['Code/Gone.cs', 'Code/A.cs'])
    expect(m.conflicts?.[0].note).toContain('服务器删了（或移走了）这个文件')
    expect(m.conflicts?.[1].note).toContain('git 管的文件')
    expect(m.next).toContain('2 处冲突')
    expect(m.next).toContain('TortoiseSVN')
    expect(m.next).toContain('「继续」')
  })

  it('都处理好了：下一步改成点「继续」跑完', () => {
    const m = describeRecovery(stuck, [
      conflict('Art/x.psd', { tree: false, text: true, resolvable: true, stopsUpdate: false, treeDetail: null }),
    ])
    expect(m.conflicts).toEqual([])
    expect(m.next).toBe('冲突都处理好了，点「继续」把这次更新跑完。')
  })

  it('还没读到：沿用原来那句，不列、不展开', () => {
    const m = describeRecovery(stuck)
    expect(m.conflicts).toBeNull()
    expect(m.next).toContain('TortoiseSVN')
    expect(m.lastFailure?.open).toBe(false)
  })

  it('原因换成了别的（上次「继续」因为文件被改失败），冲突还在：照样列出，下一步补一句', () => {
    const m = describeRecovery(
      { ...base, lastError: { code: 'sync_in_edited_while_stranded', message: 'm', at: 0 } },
      [conflict('Code/Gone.cs')],
    )
    expect(m.conflicts?.map((c) => c.path)).toEqual(['Code/Gone.cs'])
    expect(m.next).toContain('上次失败的说明')
    expect(m.next).toContain('1 处冲突也要先在 TortoiseSVN 里处理')
    expect(m.lastFailure?.open).toBe(true)
  })

  it('读失败：清单只在原文里，详情展开，下一步指过去', () => {
    const m = describeRecovery(stuck, 'failed')
    expect(m.conflicts).toBeNull()
    expect(m.lastFailure?.open).toBe(true)
    expect(m.next).toContain('详情')
  })
})

describe('停住期间被改过的文件（设计 2026-12-05 §5.5）', () => {
  it('第一次发现记下时刻，之后清单变了也沿用', () => {
    const first = nextStrandedEdits(null, ['Code/A.cs'], 1000)
    expect(first).toEqual({ files: ['Code/A.cs'], since: 1000 })
    expect(nextStrandedEdits(first, ['Code/A.cs', 'Code/B.cs'], 5000)).toEqual({
      files: ['Code/A.cs', 'Code/B.cs'],
      since: 1000,
    })
  })

  it('清单空了（Revert 了）就收起，再出现时重新计时', () => {
    const first = nextStrandedEdits(null, ['Code/A.cs'], 1000)
    expect(nextStrandedEdits(first, [], 2000)).toBeNull()
    expect(nextStrandedEdits(null, ['Code/A.cs'], 3000)?.since).toBe(3000)
  })

  it('文案：几点几分几秒发现的、哪些文件、先让那个程序停下', () => {
    const text = describeStrandedEdits({ files: ['Code/A.cs'], since: new Date(2026, 11, 5, 10, 41, 35).getTime() })
    // 说「发现」不说「起」：时刻是 jkk 看到的时刻，不是文件被改的时刻
    expect(text).toContain('jkk 在 10:41:35 发现')
    expect(text).toContain('· Code/A.cs')
    expect(text).toContain('先让那个程序停下')
    expect(text).toContain('Claude')
  })

  it('文件很多时只列前 20 个', () => {
    const files = Array.from({ length: 25 }, (_, i) => `Code/F${i}.cs`)
    const text = describeStrandedEdits({ files, since: 0 })
    expect(text).toContain('· Code/F19.cs')
    expect(text).not.toContain('· Code/F20.cs')
    expect(text).toContain('还有 5 个')
  })
})

describe('continueFailure：「继续」又因为冲突失败（设计 §5.4）', () => {
  const err = { code: 'sync_in_update_conflict', message: '很长的一段原文' }
  const stopping = { stopsUpdate: true } as SvnConflict

  it('不贴原文，只说还有几处', () => {
    expect(continueFailure(err, [stopping, stopping])).toBe('还有 2 处冲突没处理。')
  })

  it('别的错误、冲突读不到、读到 0 处：原文照旧（与原来一样经 toErrorMessage）', () => {
    expect(continueFailure({ code: 'sync_in_files_in_use', message: 'm' }, [stopping])).toBe(
      '[sync_in_files_in_use] m',
    )
    expect(continueFailure(err, 'failed')).toBe('[sync_in_update_conflict] 很长的一段原文')
    expect(continueFailure(err, [])).toBe('[sync_in_update_conflict] 很长的一段原文')
  })
})
