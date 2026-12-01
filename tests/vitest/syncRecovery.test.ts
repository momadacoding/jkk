import { describe, expect, it } from 'vitest'
import { abortLabel, describeRecovery, needsRecovery } from '@/engine/syncRecovery'
import type { SyncState, UnfinishedSync } from '@/engine/svnJournal'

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
})
