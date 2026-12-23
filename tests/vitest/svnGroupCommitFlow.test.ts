import { beforeEach, describe, expect, it, vi } from 'vitest'

// 只替换发往后端的四个 invoke 包装；流程本身（先后顺序、占 running、提交后跟进）是被测对象
vi.mock('@/store/repoStore', () => ({
  svnGroupCommit: vi.fn(),
  svnGroupCommitCandidates: vi.fn(),
  svnGroupCommitContinue: vi.fn(),
  svnGroupCommitPreview: vi.fn(),
  svnSetLuajit: vi.fn(),
}))

import * as store from '@/store/repoStore'
import {
  createGroupCommitFlow,
  GROUP_COMMIT_BUSY,
  type GroupCommitFlowDeps,
} from '@/components/svnGroupCommitFlow'
import type { GroupCommitRequest } from '@/components/GroupCommitDialog'
import type { GroupCommitExpect, GroupCommitOutcome } from '@/engine/svnGroupCommit'

const expectArg: GroupCommitExpect = {
  commits: ['c1'],
  head: 'h',
  baselineOid: 'b',
  targetTree: 't',
  files: ['Code/main.lua'],
  message: '[featureA] x',
  acknowledged: [],
}
const committed: GroupCommitOutcome = { kind: 'committed', rev: 1251, files: ['Code/main.lua'], notRestored: [] }

function deps(log: string[], over: Partial<GroupCommitFlowDeps> = {}) {
  const shown: GroupCommitRequest[] = []
  const d: GroupCommitFlowDeps = {
    repoPath: 'C:/wc1',
    running: { current: false },
    guardMerge: async () => {
      log.push('guardMerge')
      return true
    },
    clearError: () => log.push('clearError'),
    reportError: (e) => log.push(`reportError:${(e as { code?: string }).code ?? e}`),
    refreshSvnSyncState: async () => {
      log.push('refreshSyncState')
    },
    refreshSvnSync: async () => {
      log.push('refreshSync')
    },
    fetchSvnLog: async () => {},
    setSyncActionBusy: (b) => log.push(`busy:${b?.label ?? 'null'}`),
    follow: async () => {
      log.push(`follow:running=${d.running.current}`)
    },
    compare: () => null,
    pickFile: async () => null,
    show: (r) => {
      log.push(`show:${r.outcome?.kind ?? 'confirm'}:${r.initialGroup ?? ''}`)
      shown.push(r)
    },
    ...over,
  }
  return { d, shown }
}

beforeEach(() => {
  vi.mocked(store.svnGroupCommit).mockReset()
  vi.mocked(store.svnGroupCommitContinue).mockReset()
  vi.mocked(store.svnGroupCommitPreview).mockReset()
  vi.mocked(store.svnGroupCommitCandidates).mockReset()
})

describe('openGroupCommit', () => {
  it('先过 merge driver 确认，再打开框，预选右键的那一组', async () => {
    const log: string[] = []
    const { d } = deps(log)
    await createGroupCommitFlow(d).openGroupCommit('featureA')
    expect(log).toEqual(['clearError', 'guardMerge', 'show:confirm:featureA'])
  })

  it('merge driver 确认不过：不打开', async () => {
    const log: string[] = []
    const { d } = deps(log, { guardMerge: async () => false })
    await createGroupCommitFlow(d).openGroupCommit()
    expect(log.some((l) => l.startsWith('show'))).toBe(false)
  })

  it('框里的预检与读候选带着这个仓库的路径', async () => {
    const log: string[] = []
    const { d, shown } = deps(log)
    await createGroupCommitFlow(d).openGroupCommit()
    await shown[0].preview(['c1', 'c2'])
    await shown[0].loadCandidates()
    expect(store.svnGroupCommitPreview).toHaveBeenCalledWith('C:/wc1', ['c1', 'c2'])
    expect(store.svnGroupCommitCandidates).toHaveBeenCalledWith('C:/wc1')
  })
})

describe('框里的提交', () => {
  async function commitVia(d: GroupCommitFlowDeps, shown: GroupCommitRequest[]) {
    await createGroupCommitFlow(d).openGroupCommit()
    return shown[0].commit(expectArg)
  }

  it('提交时占住 running，刷新之后放开，再跟进（跟进看到的 running 是放开的）', async () => {
    const log: string[] = []
    const { d, shown } = deps(log)
    vi.mocked(store.svnGroupCommit).mockImplementation(async () => {
      log.push(`commit:running=${d.running.current}`)
      return committed
    })
    expect(await commitVia(d, shown)).toEqual(committed)
    await Promise.resolve()
    expect(log.slice(log.indexOf('commit:running=true'))).toEqual([
      'commit:running=true',
      'refreshSyncState',
      'refreshSync',
      'follow:running=false',
    ])
    expect(store.svnGroupCommit).toHaveBeenCalledWith('C:/wc1', expectArg)
  })

  it.each([
    { kind: 'rejected', message: 'E165001', notRestored: [] },
    { kind: 'unknown', message: 'E170013', notRestored: [] },
  ] as GroupCommitOutcome[])('结局 $kind：不跟进', async (outcome) => {
    const log: string[] = []
    const { d, shown } = deps(log)
    vi.mocked(store.svnGroupCommit).mockResolvedValue(outcome)
    await commitVia(d, shown)
    await Promise.resolve()
    expect(log.some((l) => l.startsWith('follow'))).toBe(false)
  })

  it('提交了但有写不回去的文件：记录还在，跟进会被它挡回来，先不跟进', async () => {
    const log: string[] = []
    const { d, shown } = deps(log)
    vi.mocked(store.svnGroupCommit).mockResolvedValue({
      ...committed,
      notRestored: [{ path: 'Code/main.lua', headBlob: 'h', reason: 'r', retry: true }],
    } as GroupCommitOutcome)
    await commitVia(d, shown)
    await Promise.resolve()
    expect(log.some((l) => l.startsWith('follow'))).toBe(false)
  })

  it('后端报错：放开 running、照样刷新（记录可能留下了），错误抛回给框，不跟进', async () => {
    const log: string[] = []
    const { d, shown } = deps(log)
    vi.mocked(store.svnGroupCommit).mockRejectedValue({ code: 'svn_group_state_changed', message: 'x' })
    await expect(commitVia(d, shown)).rejects.toMatchObject({ code: 'svn_group_state_changed' })
    expect(d.running.current).toBe(false)
    expect(log).toContain('refreshSyncState')
    expect(log.some((l) => l.startsWith('follow'))).toBe(false)
  })

  it('别的同步正在走：不发命令，直接拒绝', async () => {
    const log: string[] = []
    const { d, shown } = deps(log)
    await createGroupCommitFlow(d).openGroupCommit()
    d.running.current = true
    await expect(shown[0].commit(expectArg)).rejects.toThrow(GROUP_COMMIT_BUSY)
    expect(store.svnGroupCommit).not.toHaveBeenCalled()
    expect(d.running.current).toBe(true)
  })
})

describe('handleGroupCommitContinue（横幅「恢复」）', () => {
  it('进度在按钮上；结局交给框的结果视图；提交成了接着跟进', async () => {
    const log: string[] = []
    const { d } = deps(log)
    vi.mocked(store.svnGroupCommitContinue).mockResolvedValue(committed)
    await createGroupCommitFlow(d).handleGroupCommitContinue()
    expect(log).toEqual([
      'clearError',
      'busy:正在恢复…',
      'refreshSyncState',
      'refreshSync',
      'busy:null',
      'show:committed:',
      'follow:running=false',
    ])
  })

  it('恢复后仍有写不回去的文件：显示结果，不跟进', async () => {
    const log: string[] = []
    const { d } = deps(log)
    vi.mocked(store.svnGroupCommitContinue).mockResolvedValue({
      ...committed,
      notRestored: [{ path: 'Code/main.lua', headBlob: 'h', reason: 'r', retry: true }],
    } as GroupCommitOutcome)
    await createGroupCommitFlow(d).handleGroupCommitContinue()
    expect(log).toContain('show:committed:')
    expect(log.some((l) => l.startsWith('follow'))).toBe(false)
  })

  it('恢复时工作副本还锁着（服务器上已有这次提交）：显示结果，不跟进', async () => {
    const log: string[] = []
    const { d } = deps(log)
    vi.mocked(store.svnGroupCommitContinue).mockResolvedValue({
      kind: 'waiting',
      rev: 1251,
      notRestored: [],
    })
    await createGroupCommitFlow(d).handleGroupCommitContinue()
    expect(log.some((l) => l.startsWith('show:waiting'))).toBe(true)
    expect(log.some((l) => l.startsWith('follow'))).toBe(false)
  })

  it('恢复失败：进错误条，不开框，不跟进', async () => {
    const log: string[] = []
    const { d } = deps(log)
    vi.mocked(store.svnGroupCommitContinue).mockRejectedValue({ code: 'svn_group_read_failed' })
    await createGroupCommitFlow(d).handleGroupCommitContinue()
    expect(log).toContain('reportError:svn_group_read_failed')
    expect(log.some((l) => l.startsWith('show') || l.startsWith('follow'))).toBe(false)
  })

  it('别的流程在走：什么都不做', async () => {
    const log: string[] = []
    const { d } = deps(log)
    d.running.current = true
    await createGroupCommitFlow(d).handleGroupCommitContinue()
    expect(store.svnGroupCommitContinue).not.toHaveBeenCalled()
    expect(log).toEqual([])
  })
})
