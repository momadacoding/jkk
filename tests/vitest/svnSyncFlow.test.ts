import { beforeEach, describe, expect, it, vi } from 'vitest'

// 只替换发往后端的四个 invoke 包装；流程本身（先后顺序、清错、弹框）是被测对象
vi.mock('@/store/repoStore', () => ({
  svnSyncInPreview: vi.fn(),
  svnSyncIn: vi.fn(),
  svnSyncContinue: vi.fn(),
  svnSyncAbort: vi.fn(),
  svnSyncState: vi.fn(),
  svnFollow: vi.fn(),
  svnFollowAuto: vi.fn(),
  svnFollowContinue: vi.fn(),
  svnFollowManual: vi.fn(),
  svnFollowWithDisk: vi.fn(),
}))

import * as store from '@/store/repoStore'
import { createSvnSyncFlow, type SvnSyncFlowDeps } from '@/components/svnSyncFlow'
import type { ConfirmRequest } from '@/components/ConfirmDialog'
import { autoFollowKey, heldBackScene, type SyncAfterFollow } from '@/engine/svnFollow'
import type { SyncInPreview } from '@/engine/svnSyncIn'

const preview: SyncInPreview = {
  origBranch: 'work',
  origHead: 'h'.repeat(40),
  baselineOid: 'b'.repeat(40),
  baselineRev: 1,
  targetRev: 2,
  catchUpRev: null,
}

/** 记下每一步的先后，断言「先清旧错误、再做事」。 */
function deps(log: string[], confirm?: (r: ConfirmRequest) => Promise<boolean>): SvnSyncFlowDeps {
  const ask =
    confirm ??
    (async (r: ConfirmRequest) => {
      log.push(`confirm:${r.title}`)
      await r.action?.(() => {})
      return true
    })
  return {
    repoPath: 'C:/wc1',
    running: { current: false },
    syncState: () => null,
    guardMerge: async () => {
      log.push('guardMerge')
      return true
    },
    confirm: ask,
    // 冲突框在这里当成一个确认框：确认就是点「手动跟进」，取消就是 Cancel。磁盘按钮的用例自己接
    showFollowConflict: async (model, run) => {
      await ask({
        title: model.title,
        message: [model.intro, ...model.files.map((f) => f.path)].join('\n'),
        confirmLabel: '手动跟进',
        action: () => run('manual'),
      })
    },
    clearError: () => log.push('clearError'),
    reportError: (err) => log.push(`reportError:${(err as { code?: string }).code ?? String(err)}`),
    refreshSvnSyncState: async () => {
      log.push('refreshSvnSyncState')
    },
    refreshSvnSync: async () => {
      log.push('refreshSvnSync')
    },
    svnSyncMark: () => 0,
    applyFollowedSync: () => {
      log.push('applyFollowedSync')
      return true
    },
    fetchSvnLog: async () => {
      log.push('fetchSvnLog')
    },
    setFollowing: (busy) => log.push(`following:${busy}`),
    // 不记日志：只有 rebase 阶段的「继续」用它，那几个用例自己接
    setSyncActionBusy: () => {},
    refreshAfterFollow: async () => {
      log.push('refreshAfterFollow')
    },
    // 不记日志：按顺序断言的用例不该因为它变；要看它的用例自己接
    refreshHooksHealth: () => {},
    showFollowReport: async () => {
      log.push('showFollowReport')
    },
    checkoutBranch: async (name) => {
      log.push(`checkout:${name}`)
    },
    mergeRiskForAuto: async () => {
      log.push('mergeRiskForAuto')
      return null
    },
    autoFollowEnabled: async () => true,
    autoTried: { current: null },
    autoRetry: { current: null },
    sceneAfterFollow: async () => {
      log.push('sceneAfterFollow')
      return { sync: null, head: null }
    },
    // 不记日志，理由同 `clearAutoFollowed`
    nudgeAutoFollow: () => {},
    wait: async (ms) => {
      log.push(`wait:${ms}`)
    },
    setAutoFollowSkip: (s) => log.push(`autoSkip:${s ? `${s.key}|${s.message}` : 'null'}`),
    showAutoFollowed: () => log.push('showAutoFollowed'),
    // 不记日志：上面那些按顺序断言的用例不该因为它变；要看它的用例自己覆盖
    clearAutoFollowed: () => {},
    // 不记日志，理由同上
    setHeldBack: () => {},
    // 不记日志，理由同上；要看它的用例在「冲突列表」那一组里自己接
    offerSvnConflicts: () => {},
    stagedPaths: () => [],
  }
}

/** 记下「清掉旧的已自动跟进提示」发生在哪一步之前。 */
function tracked(log: string[], confirm?: (r: ConfirmRequest) => Promise<boolean>) {
  return { ...deps(log, confirm), clearAutoFollowed: () => log.push('clearAutoFollowed') }
}

const report = {
  newFloor: 1,
  verified: true,
  changes: [],
  removed: [],
  dropped: [],
  rewritten: [],
  stage: { decisions: {}, uncertain: [], lost: [], discarded: [] },
  movedBranches: [],
  behindBranches: [],
  leaks: [],
  pinnedRef: null,
}

/** 跟进带回的发布之后的判定（后端 `SyncAfterFollow`）。 */
const carried: SyncAfterFollow = {
  status: {
    baselineRev: 2,
    nodeRevs: [2],
    verdict: { kind: 'inSync' },
    base: { floor: 2, newer: 0, gone: 0 },
    headBehindBase: false,
    behindPaths: [],
  },
  head: { path: 'C:/wc1', head: 'work', headHash: 'd'.repeat(40), headParents: ['b'.repeat(40)] },
}

const conflict = {
  kind: 'needsManual' as const,
  at: 'c'.repeat(40),
  files: ['Code/A.cs'],
  baselinePublished: true,
  leaks: [],
  staleDisk: false,
}

beforeEach(() => {
  vi.mocked(store.svnSyncInPreview).mockReset()
  vi.mocked(store.svnSyncIn).mockReset()
  vi.mocked(store.svnSyncContinue).mockReset()
  vi.mocked(store.svnSyncAbort).mockReset()
  vi.mocked(store.svnSyncState).mockReset()
  vi.mocked(store.svnFollow).mockReset()
  vi.mocked(store.svnFollowAuto).mockReset()
  vi.mocked(store.svnFollowContinue).mockReset()
  vi.mocked(store.svnFollowManual).mockReset()
  vi.mocked(store.svnFollowWithDisk).mockReset()
})

describe('handleAutoFollow（事故分析 6.12）', () => {
  /** 自动跟进在后台跑完：等到按钮复位再断言。 */
  const settled = (log: string[]) => vi.waitFor(() => expect(log).toContain('following:false'))

  it('钩子状态等跟进后的刷新全部落定再读：不与判定的全量 svn status 并行抢磁盘', async () => {
    const log: string[] = []
    let releaseSync: () => void = () => {}
    const d: SvnSyncFlowDeps = {
      ...deps(log),
      refreshSvnSync: () =>
        new Promise<void>((resolve) => {
          log.push('refreshSvnSync')
          releaseSync = resolve
        }),
      refreshHooksHealth: () => log.push('refreshHooksHealth'),
    }
    vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'done', report })

    expect(createSvnSyncFlow(d).handleAutoFollow('k1')).toBe(true)
    await vi.waitFor(() => expect(log).toContain('refreshSvnSync'))
    await new Promise((r) => setTimeout(r, 0))
    expect(log).toContain('refreshAfterFollow')
    expect(log).not.toContain('refreshHooksHealth')

    releaseSync()
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
    expect(log.filter((l) => l === 'refreshHooksHealth')).toHaveLength(1)
  })

  it('完成：不清错误条、不弹 merge driver 确认框，刷新之后挂提示，不弹报告框', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockImplementation(async () => {
      log.push('svnFollowAuto')
      return { kind: 'done', report }
    })

    expect(createSvnSyncFlow(deps(log)).handleAutoFollow('k1')).toBe(true)
    await settled(log)
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

    expect(store.svnFollowAuto).toHaveBeenCalledWith('C:/wc1')
    expect(log).toEqual([
      'mergeRiskForAuto',
      'following:true',
      'svnFollowAuto',
      'refreshAfterFollow',
      'refreshSvnSyncState',
      'refreshSvnSync',
      'fetchSvnLog',
      'following:false',
      'autoSkip:null',
      'showAutoFollowed',
    ])
  })

  it('带回了发布之后的判定：直接写回，跟进之后的刷新不再复查（分析方案 4）', async () => {
    const log: string[] = []
    const applied: [SyncAfterFollow, number][] = []
    // 号在命令发起之前取：命令跑的这几秒里写回的检测要能被认出来
    let writes = 3
    const d: SvnSyncFlowDeps = {
      ...deps(log),
      svnSyncMark: () => writes,
      applyFollowedSync: (path, sync, since) => {
        log.push(`applyFollowedSync:${path}`)
        applied.push([sync, since])
        return true
      },
    }
    vi.mocked(store.svnFollowAuto).mockImplementation(async () => {
      writes = 4
      return { kind: 'done', report, sync: carried }
    })

    expect(createSvnSyncFlow(d).handleAutoFollow('k1')).toBe(true)
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

    expect(applied).toEqual([[carried, 3]])
    expect(log).toEqual([
      'mergeRiskForAuto',
      'following:true',
      // 写回在刷新之前、命令返回的同一拍里：赶在补发的 repo-changed 读到新 HEAD 之前记下它
      'applyFollowedSync:C:/wc1',
      'refreshAfterFollow',
      'refreshSvnSyncState',
      'fetchSvnLog',
      'following:false',
      'autoSkip:null',
      'showAutoFollowed',
    ])
  })

  it('暂时性原因重试过：号按成功的那一次命令发起前取', async () => {
    const since: number[] = []
    let writes = 1
    const d: SvnSyncFlowDeps = {
      ...deps([]),
      svnSyncMark: () => writes,
      applyFollowedSync: (_path, _sync, s) => {
        since.push(s)
        return true
      },
      wait: async () => {
        writes = 2
      },
    }
    vi.mocked(store.svnFollowAuto)
      .mockResolvedValueOnce({ kind: 'skipped', code: 'svn_index_busy', message: '锁着' })
      .mockResolvedValueOnce({ kind: 'done', report, sync: carried })

    expect(createSvnSyncFlow(d).handleAutoFollow('k1')).toBe(true)
    await vi.waitFor(() => expect(since).toHaveLength(1))

    expect(since).toEqual([2])
  })

  it('带回的判定写不回去（仓库已切走、期间有检测写回过……）：照原来复查', async () => {
    const log: string[] = []
    const d: SvnSyncFlowDeps = { ...deps(log), applyFollowedSync: () => false }
    vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'done', report, sync: carried })

    expect(createSvnSyncFlow(d).handleAutoFollow('k1')).toBe(true)
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

    expect(log).toContain('refreshSvnSync')
  })

  it('完成的提示带上这次命令的用时；重试过的话只算成功的那一次', async () => {
    const shown: { elapsedMs?: number }[] = []
    vi.mocked(store.svnFollowAuto)
      .mockResolvedValueOnce({ kind: 'skipped', code: 'svn_index_busy', message: '索引被占' })
      .mockResolvedValueOnce({ kind: 'done', report })
    const log: string[] = []
    const d = {
      ...deps(log),
      showAutoFollowed: (r: { elapsedMs?: number }) => {
        shown.push(r)
      },
    }

    createSvnSyncFlow(d).handleAutoFollow('k1')
    await settled(log)
    await vi.waitFor(() => expect(shown).toHaveLength(1))

    expect(shown[0]).toMatchObject(report)
    expect(shown[0].elapsedMs).toBeGreaterThanOrEqual(0)
  })

  it('不自动：原因按现场记给横幅，什么都不刷新、不挂提示', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'svn_auto_follow_conflict',
      message: '有冲突',
    })

    createSvnSyncFlow(deps(log)).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('autoSkip:k1|有冲突'))

    expect(log).not.toContain('refreshAfterFollow')
    expect(log).not.toContain('showAutoFollowed')
    expect(log).not.toContain('clearError')
  })

  it('被重放冲突拦下：冲突清单跟原因一起交给横幅', async () => {
    const conflict = {
      files: [{ path: 'Code/A.cs', rev: 2, author: 'li', svnRemoved: false }],
      lagging: true,
    }
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'svn_auto_follow_conflict',
      message: '有冲突',
      conflict,
    })
    const skips: unknown[] = []
    const d = { ...deps([]), setAutoFollowSkip: (s: unknown) => skips.push(s) }

    createSvnSyncFlow(d).handleAutoFollow('k1')
    await vi.waitFor(() => expect(skips.length).toBeGreaterThan(0))

    expect(skips.at(-1)).toEqual({ key: 'k1', message: '有冲突', conflict })
  })

  it('设置里关掉了：不写原因，横幅照旧', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'svn_auto_follow_off',
      message: '设置里关掉了自动跟进。',
    })

    createSvnSyncFlow(deps(log)).handleAutoFollow('k1')
    await settled(log)
    await vi.waitFor(() => expect(log).toContain('autoSkip:null'))
    expect(log.filter((l) => l.startsWith('autoSkip:k1'))).toEqual([])
  })

  it('开关关着时先返回：不查 merge driver，也不写原因（review 中-2）', async () => {
    const log: string[] = []
    createSvnSyncFlow({
      ...deps(log),
      autoFollowEnabled: async () => false,
      mergeRiskForAuto: async () => {
        log.push('mergeRiskForAuto')
        return '没配 merge driver'
      },
    }).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('autoSkip:null'))

    expect(log).toEqual(['autoSkip:null'])
    expect(store.svnFollowAuto).not.toHaveBeenCalled()
  })

  it('暂时性原因（索引锁被占）等一下再试一次，成了就照常完成（review 中-1）', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto)
      .mockResolvedValueOnce({ kind: 'skipped', code: 'svn_index_busy', message: '锁着' })
      .mockResolvedValueOnce({ kind: 'done', report })

    createSvnSyncFlow(deps(log)).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

    expect(store.svnFollowAuto).toHaveBeenCalledTimes(2)
    expect(log).toContain('wait:2000')
    expect(log.filter((l) => l.startsWith('autoSkip:k1'))).toEqual([])
  })

  it('暂时性原因只重试一次，还不行就写进横幅；别的原因不重试', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'sync_in_progress',
      message: '在同步',
    })
    createSvnSyncFlow(deps(log)).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('autoSkip:k1|在同步'))
    expect(store.svnFollowAuto).toHaveBeenCalledTimes(2)

    vi.mocked(store.svnFollowAuto).mockClear()
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'svn_auto_follow_conflict',
      message: '冲突',
    })
    const other: string[] = []
    createSvnSyncFlow(deps(other)).handleAutoFollow('k2')
    await vi.waitFor(() => expect(other).toContain('autoSkip:k2|冲突'))
    expect(store.svnFollowAuto).toHaveBeenCalledTimes(1)
    expect(other.some((l) => l.startsWith('wait:'))).toBe(false)
  })

  it('merge driver 有风险：不发命令、不问人，原因写进横幅', async () => {
    const log: string[] = []
    createSvnSyncFlow({
      ...deps(log),
      mergeRiskForAuto: async () => '没配 merge driver',
    }).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('autoSkip:k1|没配 merge driver'))

    expect(store.svnFollowAuto).not.toHaveBeenCalled()
    expect(log).not.toContain('guardMerge')
    expect(log).not.toContain('following:true')
  })

  it('有流程在走时不发起、返回 false；自动跟进在跑时横幅的「跟进」也不重入', async () => {
    const busy = deps([])
    busy.running.current = true
    expect(createSvnSyncFlow(busy).handleAutoFollow('k1')).toBe(false)
    expect(store.svnFollowAuto).not.toHaveBeenCalled()

    const log: string[] = []
    let release!: () => void
    vi.mocked(store.svnFollowAuto).mockImplementation(
      () =>
        new Promise((resolve) => {
          release = () => resolve({ kind: 'skipped', code: 'x', message: 'm' })
        }),
    )
    const d = deps(log)
    const flow = createSvnSyncFlow(d)
    flow.handleAutoFollow('k1')
    await vi.waitFor(() => expect(store.svnFollowAuto).toHaveBeenCalled())
    await flow.handleFollow()
    expect(store.svnFollow).not.toHaveBeenCalled()
    expect(flow.handleAutoFollow('k2')).toBe(false)
    release()
    await vi.waitFor(() => expect(d.running.current).toBe(false))
  })

  it('动过 ref 之后才失败：照常进错误条，不挂提示', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockRejectedValue({ code: 'svn_follow_index_rename_failed' })

    createSvnSyncFlow(deps(log)).handleAutoFollow('k1')
    await settled(log)

    expect(log).toContain('reportError:svn_follow_index_rename_failed')
    expect(log).not.toContain('showAutoFollowed')
  })

  describe('部分跟进之后剩下的现场不再自动试一次', () => {
    // 再试要重录基线、走服务器体检、重放，结论一定还是被同样的文件拦下
    const held = [{ path: 'Code/A.cs', reason: '有冲突。' }]
    const left = {
      verdict: {
        kind: 'externallyAdvanced' as const,
        changed: [{ path: 'Code/A.cs', rev: 4, author: 'zhang' }],
        added: [],
        removed: [],
      },
    }
    /** 发起一次，并像 `RepoTab` 那样在返回 true 时记下现场。 */
    const start = (d: SvnSyncFlowDeps) => {
      if (createSvnSyncFlow(d).handleAutoFollow('k1')) d.autoTried.current = 'k1'
    }

    it('刷新之后只剩留下的文件：把新现场记成试过，原因写进横幅', async () => {
      const log: string[] = []
      vi.mocked(store.svnFollowAuto).mockResolvedValue({
        kind: 'done',
        report: { ...report, heldBack: held },
      })
      const d: SvnSyncFlowDeps = {
        ...deps(log),
        sceneAfterFollow: async () => {
          log.push('sceneAfterFollow')
          return { sync: left, head: 'h2' }
        },
      }
      start(d)
      await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

      const scene = heldBackScene(held, left, 'h2')
      expect(scene).not.toBeNull()
      expect(d.autoTried.current).toBe(scene?.key)
      expect(log).toContain(`autoSkip:${scene?.key}|${scene?.message}`)
      expect(log).not.toContain('autoSkip:null')
      // 读的是刷新之后的判定
      expect(log.indexOf('sceneAfterFollow')).toBeGreaterThan(log.indexOf('refreshSvnSync'))
    })

    it('刷新之后 SVN 侧还有别的新内容：不记成试过，也不写留下的原因（再试一次见下面接线的用例）', async () => {
      const log: string[] = []
      vi.mocked(store.svnFollowAuto).mockResolvedValue({
        kind: 'done',
        report: { ...report, heldBack: held },
      })
      const more = {
        verdict: {
          ...left.verdict,
          added: [{ path: 'Code/N.cs', rev: 5, author: 'zhang' }],
        },
      }
      const d: SvnSyncFlowDeps = {
        ...deps(log),
        sceneAfterFollow: async () => ({ sync: more, head: 'h2' }),
      }
      start(d)
      await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

      expect(d.autoTried.current).toBe('k1')
      expect(log).toContain('autoSkip:null')
    })

    it('读不出刷新之后的现场：照原样收尾，不进错误条', async () => {
      const log: string[] = []
      const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
      vi.mocked(store.svnFollowAuto).mockResolvedValue({
        kind: 'done',
        report: { ...report, heldBack: held },
      })
      const d: SvnSyncFlowDeps = {
        ...deps(log),
        sceneAfterFollow: async () => {
          throw new Error('读不到')
        },
      }
      start(d)
      await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

      expect(d.autoTried.current).toBe('k1')
      expect(log).toContain('autoSkip:null')
      expect(log.some((l) => l.startsWith('reportError'))).toBe(false)
      expect(warn).toHaveBeenCalledTimes(1)
      warn.mockRestore()
    })

    describe('留下的文件交给横幅一直列着（使用报告 2026-11-23）', () => {
      /** 只看 `setHeldBack` 的那几次调用。 */
      const pins = (d: SvnSyncFlowDeps) => {
        const got: unknown[] = []
        return { d: { ...d, setHeldBack: (p: unknown) => got.push(p) } as SvnSyncFlowDeps, got }
      }

      it('只剩留下的文件：钉在刷新之后的 revision 与 HEAD 上', async () => {
        const log: string[] = []
        vi.mocked(store.svnFollowAuto).mockResolvedValue({
          kind: 'done',
          report: { ...report, heldBack: held },
        })
        const { d, got } = pins({ ...deps(log), sceneAfterFollow: async () => ({ sync: left, head: 'h2' }) })
        start(d)
        await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
        expect(got).toEqual([
          { head: 'h2', files: [{ path: 'Code/A.cs', reason: '有冲突。', rev: 4 }] },
        ])
      })

      it('刷新之后又有新内容：照样钉住（这时横幅上没有原因行，只剩这一组说明为什么留下）', async () => {
        const log: string[] = []
        vi.mocked(store.svnFollowAuto).mockResolvedValue({
          kind: 'done',
          report: { ...report, heldBack: held },
        })
        const more = {
          verdict: { ...left.verdict, added: [{ path: 'Code/N.cs', rev: 5, author: 'zhang' }] },
        }
        const { d, got } = pins({ ...deps(log), sceneAfterFollow: async () => ({ sync: more, head: 'h2' }) })
        start(d)
        await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
        expect(got).toEqual([
          { head: 'h2', files: [{ path: 'Code/A.cs', reason: '有冲突。', rev: 4 }] },
        ])
      })

      it('读不出刷新之后的现场：照样记下，不按 revision 与 HEAD 比', async () => {
        const log: string[] = []
        const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
        vi.mocked(store.svnFollowAuto).mockResolvedValue({
          kind: 'done',
          report: { ...report, heldBack: held },
        })
        const { d, got } = pins({
          ...deps(log),
          sceneAfterFollow: async () => {
            throw new Error('读不到')
          },
        })
        start(d)
        await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
        expect(got).toEqual([{ head: null, files: [{ path: 'Code/A.cs', reason: '有冲突。', rev: null }] }])
        warn.mockRestore()
      })

      it('整次跟进完、没留下文件：撤掉上一次留下的', async () => {
        const log: string[] = []
        vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'done', report })
        const { d, got } = pins(deps(log))
        start(d)
        await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
        expect(got).toEqual([null])
      })

      it('这一次没跟进（被拦下、开关关着）：上一次留下的照旧列着', async () => {
        const log: string[] = []
        vi.mocked(store.svnFollowAuto).mockResolvedValue({
          kind: 'skipped',
          code: 'svn_auto_follow_overlap',
          message: '拦',
        })
        const { d, got } = pins(deps(log))
        start(d)
        await vi.waitFor(() => expect(log.some((l) => l.startsWith('autoSkip:'))).toBe(true))
        const off = pins({ ...deps(log), autoFollowEnabled: async () => false })
        start(off.d)
        await vi.waitFor(() => expect(log).toContain('autoSkip:null'))
        expect(got).toEqual([])
        expect(off.got).toEqual([])
      })
    })

    describe('和 RepoTab 的 effect 接在一起（独立 review 中 1）', () => {
      // 流程在走时判定写回，effect 那一次被 `running` 挡掉、不记现场；流程收尾之后没有别的东西再叫它。
      // 所以做完要自己再叫一次：现场已经记成试过就是空转，没记就照常自动试
      const more = {
        verdict: { ...left.verdict, added: [{ path: 'Code/N.cs', rev: 5, author: 'zhang' }] },
      }
      /** 照 `RepoTab` 的 effect 接线：判定写回、被叫醒时各看一次要不要发起。 */
      const wired = (
        log: string[],
        after: () => Promise<{ sync: typeof left | typeof more; head: string }>,
        afterKey: string | null,
      ) => {
        const scene: { key: string | null } = { key: 'k1' }
        const poke = () => {
          const key = scene.key
          if (!key || d.autoTried.current === key) return
          if (flow.handleAutoFollow(key)) d.autoTried.current = key
        }
        const d: SvnSyncFlowDeps = {
          ...deps(log),
          refreshSvnSync: async () => {
            scene.key = afterKey
            poke()
          },
          sceneAfterFollow: after,
          nudgeAutoFollow: () => {
            log.push('nudgeAutoFollow')
            poke()
          },
        }
        const flow = createSvnSyncFlow(d)
        return { d, poke }
      }
      const partialThenBlocked = () =>
        vi
          .mocked(store.svnFollowAuto)
          .mockResolvedValueOnce({ kind: 'done', report: { ...report, heldBack: held } })
          .mockResolvedValue({ kind: 'skipped', code: 'svn_auto_follow_overlap', message: '拦' })
      const idle = async (d: SvnSyncFlowDeps, log: string[]) => {
        await vi.waitFor(() => expect(log).toContain('nudgeAutoFollow'))
        await vi.waitFor(() => expect(d.running.current).toBe(false))
      }

      it('只剩留下的文件：一共只发起一次', async () => {
        const log: string[] = []
        partialThenBlocked()
        const { d, poke } = wired(log, async () => ({ sync: left, head: 'h2' }), autoFollowKey(left, 'h2'))
        poke()
        await idle(d, log)

        expect(store.svnFollowAuto).toHaveBeenCalledTimes(1)
      })

      it('跟进期间 SVN 侧又来了新内容：做完之后照常再试一次', async () => {
        const log: string[] = []
        partialThenBlocked()
        const key = autoFollowKey(more, 'h2')
        const { d, poke } = wired(log, async () => ({ sync: more, head: 'h2' }), key)
        poke()
        await vi.waitFor(() => expect(store.svnFollowAuto).toHaveBeenCalledTimes(2))
        await vi.waitFor(() => expect(d.running.current).toBe(false))

        expect(d.autoTried.current).toBe(key)
        expect(log).toContain(`autoSkip:${key}|拦`)
      })

      it('读不出做完之后的现场：照常再试一次', async () => {
        const log: string[] = []
        const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
        partialThenBlocked()
        const { d, poke } = wired(
          log,
          async () => {
            throw new Error('读不到')
          },
          autoFollowKey(left, 'h2'),
        )
        poke()
        await vi.waitFor(() => expect(store.svnFollowAuto).toHaveBeenCalledTimes(2))
        await vi.waitFor(() => expect(d.running.current).toBe(false))
        warn.mockRestore()
      })

      it('没跟进（被拦下）时不叫醒：现场没变，叫醒就是原地打转', async () => {
        const log: string[] = []
        vi.mocked(store.svnFollowAuto).mockResolvedValue({
          kind: 'skipped',
          code: 'svn_preflight_conflicted',
          message: '原因',
        })
        const { d, poke } = wired(log, async () => ({ sync: left, head: 'h2' }), 'k1')
        poke()
        await vi.waitFor(() => expect(log).toContain('autoSkip:k1|原因'))
        await vi.waitFor(() => expect(d.running.current).toBe(false))
        await new Promise((resolve) => setTimeout(resolve, 20))

        expect(log).not.toContain('nudgeAutoFollow')
        expect(store.svnFollowAuto).toHaveBeenCalledTimes(1)
      })
    })

    it('整次跟进（没有留下文件）：不去读现场', async () => {
      const log: string[] = []
      vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'done', report })
      start(deps(log))
      await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))

      expect(log).not.toContain('sceneAfterFollow')
      expect(log).toContain('autoSkip:null')
    })
  })

  describe('被 SVN 冲突拦下：在 TortoiseSVN 里解决之后要能再自动试', () => {
    // Resolve 不改 HEAD 也不改判定，现场键不变；记成「试过」的话就再也不自动了
    const skip = (code: string) =>
      vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'skipped', code, message: '原因' })
    const run = async (d: SvnSyncFlowDeps, log: string[]) => {
      if (createSvnSyncFlow(d).handleAutoFollow('k1')) d.autoTried.current = 'k1'
      await vi.waitFor(() => expect(log).toContain('autoSkip:k1|原因'))
      await vi.waitFor(() => expect(d.running.current).toBe(false))
    }

    it('原因照样写进横幅，但不记现场：判定再刷新一次时会再试', async () => {
      const log: string[] = []
      skip('svn_preflight_conflicted')
      const d = deps(log)
      await run(d, log)

      expect(d.autoTried.current).toBeNull()
      // 不是暂时性原因：不原地等两秒重试，要等用户去解决
      expect(store.svnFollowAuto).toHaveBeenCalledTimes(1)
    })

    it('别的原因（分支重放冲突）：现场照记，不反复重跑录制与体检', async () => {
      const log: string[] = []
      skip('svn_auto_follow_conflict')
      const d = deps(log)
      await run(d, log)

      expect(d.autoTried.current).toBe('k1')
    })

    // 现在的接线走不到：流程在走时 `handleAutoFollow` 返回 false，调用方不会改记录。只是防着以后有人改接线
    it('兜底：记录已经不是这次的现场时不动它', async () => {
      const log: string[] = []
      skip('svn_preflight_conflicted')
      const d = deps(log)
      createSvnSyncFlow(d).handleAutoFollow('k1')
      d.autoTried.current = 'k9'
      await vi.waitFor(() => expect(log).toContain('autoSkip:k1|原因'))
      await vi.waitFor(() => expect(d.running.current).toBe(false))

      expect(d.autoTried.current).toBe('k9')
    })
  })

  describe('录制期间文件被改（计划 2026-12-02-record-files-changed）：放掉现场，5 秒后自动再试', () => {
    const skipChanged = () =>
      vi.mocked(store.svnFollowAuto).mockResolvedValue({
        kind: 'skipped',
        code: 'svn_record_files_changed',
        message: '被改了。\n  - Code/A.cs',
      })
    const withNudge = (log: string[]): SvnSyncFlowDeps => ({
      ...deps(log),
      nudgeAutoFollow: () => log.push('nudge'),
    })
    const once = async (d: SvnSyncFlowDeps, log: string[], key: string) => {
      const before = log.length
      if (createSvnSyncFlow(d).handleAutoFollow(key)) d.autoTried.current = key
      await vi.waitFor(() => expect(log.slice(before).some((l) => l.startsWith(`autoSkip:${key}|`))).toBe(true))
      await vi.waitFor(() => expect(d.running.current).toBe(false))
      // 叫醒排在 `exclusive` 之后，再等一拍
      await new Promise((resolve) => setTimeout(resolve, 20))
      return log.slice(before)
    }

    it('放掉现场，等 5 秒叫醒一次；原因行写着会自动再试', async () => {
      const log: string[] = []
      skipChanged()
      const d = withNudge(log)
      const seen = await once(d, log, 'k1')

      expect(d.autoTried.current).toBeNull()
      expect(seen).toContain('autoSkip:k1|不用处理：被改了。5 秒后自动再试。\n  - Code/A.cs')
      const w = seen.indexOf('wait:5000')
      expect(w).toBeGreaterThan(-1)
      expect(seen.indexOf('nudge')).toBeGreaterThan(w)
      expect(d.autoRetry.current).toEqual({ key: 'k1', count: 1 })
    })

    it('同一现场第 3 次还被拦：不再定时，现场照样放掉', async () => {
      const log: string[] = []
      skipChanged()
      const d = withNudge(log)
      await once(d, log, 'k1')
      await once(d, log, 'k1')
      const third = await once(d, log, 'k1')

      expect(third).not.toContain('wait:5000')
      expect(third).not.toContain('nudge')
      expect(third.find((l) => l.startsWith('autoSkip:k1|'))).toContain('已经自动试了 3 次')
      expect(d.autoTried.current).toBeNull()
      expect(store.svnFollowAuto).toHaveBeenCalledTimes(3)
    })

    it('现场键变了：计数清零，照样定时', async () => {
      const log: string[] = []
      skipChanged()
      const d = withNudge(log)
      await once(d, log, 'k1')
      await once(d, log, 'k1')
      const other = await once(d, log, 'k2')

      expect(other).toContain('wait:5000')
      expect(d.autoRetry.current).toEqual({ key: 'k2', count: 1 })
    })

    it('等的这 5 秒不占着 running：手动「跟进」照样点得动', async () => {
      const log: string[] = []
      skipChanged()
      let release = () => {}
      const d: SvnSyncFlowDeps = {
        ...withNudge(log),
        wait: (ms) => {
          log.push(`wait:${ms}`)
          return new Promise<void>((resolve) => {
            release = resolve
          })
        },
      }
      const flow = createSvnSyncFlow(d)
      flow.handleAutoFollow('k1')
      await vi.waitFor(() => expect(log).toContain('wait:5000'))
      expect(d.running.current).toBe(false)

      vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })
      await flow.handleFollow()
      expect(store.svnFollow).toHaveBeenCalledTimes(1)
      expect(log).not.toContain('nudge')

      release()
      await vi.waitFor(() => expect(log).toContain('nudge'))
    })

    it('别的原因不计数、不定时', async () => {
      const log: string[] = []
      vi.mocked(store.svnFollowAuto).mockResolvedValue({
        kind: 'skipped',
        code: 'svn_baseline_lying',
        message: '基线体检没通过',
      })
      const d = withNudge(log)
      const seen = await once(d, log, 'k1')

      expect(seen).not.toContain('wait:5000')
      expect(seen).not.toContain('nudge')
      expect(d.autoTried.current).toBe('k1')
      expect(d.autoRetry.current).toBeNull()
    })
  })
})

describe('新的一次跟进开始时清掉旧的「已自动跟进」提示（E2E 2026-11-13）', () => {
  // 旧提示说「放回了 1 个文件」，同时新横幅说「1 个文件缺 Local-Only 补丁」，两条挂在一起看着矛盾
  it('自动跟进：一开始就清，不自动时旧提示也不留', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockResolvedValue({
      kind: 'skipped',
      code: 'svn_auto_follow_conflict',
      message: '有冲突',
    })
    createSvnSyncFlow(tracked(log)).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('autoSkip:k1|有冲突'))
    expect(log[0]).toBe('clearAutoFollowed')
  })

  it('自动跟进完成：先清旧的，再挂新的', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowAuto).mockResolvedValue({ kind: 'done', report })
    createSvnSyncFlow(tracked(log)).handleAutoFollow('k1')
    await vi.waitFor(() => expect(log).toContain('showAutoFollowed'))
    expect(log.indexOf('clearAutoFollowed')).toBeLessThan(log.indexOf('showAutoFollowed'))
    expect(log.filter((l) => l === 'clearAutoFollowed')).toHaveLength(1)
  })

  it('横幅上的「跟进」：merge driver 确认之后、发命令之前清', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockImplementation(async () => {
      log.push('svnFollow')
      return { kind: 'done', report }
    })
    await createSvnSyncFlow(tracked(log)).handleFollow()
    const i = log.indexOf('clearAutoFollowed')
    expect(i).toBeGreaterThan(log.indexOf('guardMerge'))
    expect(i).toBeLessThan(log.indexOf('svnFollow'))
  })

  it('merge driver 没确认：什么都没发生，旧提示留着', async () => {
    const log: string[] = []
    await createSvnSyncFlow({ ...tracked(log), guardMerge: async () => false }).handleFollow()
    expect(log).not.toContain('clearAutoFollowed')
  })

  /** 确认框：记下弹出，再按 `yes` 决定执不执行 action。 */
  const answer = (log: string[], yes: boolean) => async (r: ConfirmRequest) => {
    log.push(`confirm:${r.title}`)
    if (yes) await r.action?.(() => {})
    return yes
  }

  it('「更新」：框弹出之后、执行时才清（更新完会再跟进，旧提示说的是更新前的事）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockImplementation(async () => {
      log.push('svnSyncIn')
      return { kind: 'done' } as never
    })
    await createSvnSyncFlow(tracked(log, answer(log, true))).handleSvnUpdate()
    const i = log.indexOf('clearAutoFollowed')
    expect(i).toBeGreaterThan(log.findIndex((l) => l.startsWith('confirm:')))
    expect(i).toBeLessThan(log.indexOf('svnSyncIn'))
  })

  it('「更新」的框没有执行就结束：不清', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    await createSvnSyncFlow(tracked(log, answer(log, false))).handleSvnUpdate()
    expect(log.some((l) => l.startsWith('confirm:'))).toBe(true)
    expect(log).not.toContain('clearAutoFollowed')
  })

  it('跟进冲突转手动跟进：确认了清（跟进开始已清一次），取消不再清', async () => {
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)
    vi.mocked(store.svnFollowManual).mockResolvedValue({ kind: 'done' } as never)
    const yes: string[] = []
    await createSvnSyncFlow(tracked(yes, answer(yes, true))).handleFollow()
    expect(store.svnFollowManual).toHaveBeenCalled()
    expect(yes.filter((l) => l === 'clearAutoFollowed')).toHaveLength(2)

    vi.mocked(store.svnFollowManual).mockClear()
    const no: string[] = []
    await createSvnSyncFlow(tracked(no, answer(no, false))).handleFollow()
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(no.filter((l) => l === 'clearAutoFollowed')).toHaveLength(1)
  })

  it('跟进记录的「继续」：确认了清，取消不清', async () => {
    vi.mocked(store.svnFollowContinue).mockResolvedValue({ kind: 'done', report })
    const yes: string[] = []
    await createSvnSyncFlow(tracked(yes, answer(yes, true))).handleSyncAction('followContinue')
    expect(store.svnFollowContinue).toHaveBeenCalled()
    expect(yes).toContain('clearAutoFollowed')

    const no: string[] = []
    await createSvnSyncFlow(tracked(no, answer(no, false))).handleSyncAction('followContinue')
    expect(no).not.toContain('clearAutoFollowed')
  })

  it('更新记录的继续 / 放弃：不是新的跟进，不清', async () => {
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done' } as never)
    vi.mocked(store.svnSyncAbort).mockResolvedValue({ kind: 'done' } as never)
    for (const id of ['syncContinue', 'syncAbort'] as const) {
      const log: string[] = []
      await createSvnSyncFlow(tracked(log, answer(log, true))).handleSyncAction(id)
      expect(log.some((l) => l.startsWith('confirm:'))).toBe(true)
      expect(log).not.toContain('clearAutoFollowed')
    }
  })

  it('自动跟进开关关着、merge driver 有风险：也清（又来了新的变化，旧提示过时；要留意的报告由 keepOnNewFollow 留住）', async () => {
    const off: string[] = []
    createSvnSyncFlow({ ...tracked(off), autoFollowEnabled: async () => false }).handleAutoFollow('k1')
    await vi.waitFor(() => expect(off).toContain('autoSkip:null'))
    expect(off[0]).toBe('clearAutoFollowed')

    const risky: string[] = []
    createSvnSyncFlow({ ...tracked(risky), mergeRiskForAuto: async () => '没配' }).handleAutoFollow('k1')
    await vi.waitFor(() => expect(risky).toContain('autoSkip:k1|没配'))
    expect(risky[0]).toBe('clearAutoFollowed')
    expect(store.svnFollowAuto).not.toHaveBeenCalled()
  })

  it('有流程在走时不发起，也不清', async () => {
    const log: string[] = []
    const d = tracked(log)
    d.running.current = true
    expect(createSvnSyncFlow(d).handleAutoFollow('k1')).toBe(false)
    await createSvnSyncFlow(d).handleFollow()
    expect(log).not.toContain('clearAutoFollowed')
  })
})

describe('handleFollow', () => {
  it('banner follow button invokes svnFollow：执行中按钮禁用，命令一返回就发刷新、弹报告，刷新完按钮复位', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockImplementation(async () => {
      log.push('svnFollow')
      return { kind: 'done', report }
    })

    await createSvnSyncFlow(deps(log)).handleFollow()

    expect(store.svnFollow).toHaveBeenCalledWith('C:/wc1')
    expect(log).toEqual([
      'clearError',
      'guardMerge',
      'following:true',
      'svnFollow',
      // 三项刷新在命令返回的同一拍里发出去，不互相等（`refreshSvnSync` 要求调用方这么做）
      'refreshAfterFollow',
      'refreshSvnSyncState',
      'refreshSvnSync',
      'showFollowReport',
      'fetchSvnLog',
      'following:false',
    ])
  })

  it('带回了发布之后的判定：写回之后不再复查，报告照样先弹', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report, sync: carried })

    await createSvnSyncFlow(deps(log)).handleFollow()

    expect(log).toEqual([
      'clearError',
      'guardMerge',
      'following:true',
      'applyFollowedSync',
      'refreshAfterFollow',
      'refreshSvnSyncState',
      'showFollowReport',
      'fetchSvnLog',
      'following:false',
    ])
  })

  it('冲突也带回判定（基线发布了、分支落后）：手动跟进的确认框弹出前不再复查', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue({ ...conflict, sync: carried })

    await createSvnSyncFlow(deps(log, async (r) => {
      log.push(`confirm:${r.title}`)
      return false
    })).handleFollow()

    expect(log).toContain('applyFollowedSync')
    expect(log).not.toContain('refreshSvnSync')
    expect(log.indexOf('applyFollowedSync')).toBeLessThan(
      log.findIndex((l) => l.startsWith('confirm:')),
    )
  })

  it('报告不等刷新（2026-11-11 使用报告 10.5）：刷新还在跑，报告已经弹出来；刷新完按钮才复位', async () => {
    const log: string[] = []
    const d = deps(log)
    let refreshed!: () => void
    d.refreshSvnSync = () =>
      new Promise<void>((r) => {
        refreshed = r
      })
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })

    const flow = createSvnSyncFlow(d).handleFollow()
    await vi.waitFor(() => expect(log).toContain('showFollowReport'))
    expect(log).not.toContain('following:false')

    refreshed()
    await flow
    expect(log.at(-1)).toBe('following:false')
  })

  it('报告关掉了、刷新还没完：流程不算走完，自动跟进不会按还没刷新的旧结论发起', async () => {
    const log: string[] = []
    const d = deps(log)
    let refreshed!: () => void
    d.refreshSvnSync = () =>
      new Promise<void>((r) => {
        refreshed = r
      })
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })

    const flow = createSvnSyncFlow(d).handleFollow()
    // deps 里的报告框一弹就关
    await vi.waitFor(() => expect(log).toContain('showFollowReport'))
    await new Promise((r) => setTimeout(r, 0))
    expect(createSvnSyncFlow(d).handleAutoFollow('k')).toBe(false)
    expect(d.running.current).toBe(true)

    refreshed()
    await flow
    expect(d.running.current).toBe(false)
  })

  it('刷新先完、报告还开着：按钮先复位，流程等报告关掉才走完', async () => {
    const log: string[] = []
    const d = deps(log)
    let close!: () => void
    d.showFollowReport = () => {
      log.push('showFollowReport')
      return new Promise<void>((r) => {
        close = r
      })
    }
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })

    const flow = createSvnSyncFlow(d).handleFollow()
    await vi.waitFor(() => expect(log).toContain('following:false'))
    expect(d.running.current).toBe(true)

    close()
    await flow
    expect(d.running.current).toBe(false)
  })

  it('报告拿到的是后端给的那一份，另外带上这次命令的用时', async () => {
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })
    const shown: { elapsedMs?: number }[] = []
    await createSvnSyncFlow({
      ...deps([]),
      showFollowReport: async (r) => {
        shown.push(r)
      },
    }).handleFollow()
    expect(shown).toHaveLength(1)
    expect(shown[0]).toMatchObject(report)
    expect(shown[0].elapsedMs).toBeGreaterThanOrEqual(0)
  })

  it('merge driver 没确认时什么都不发，按钮也不动', async () => {
    const log: string[] = []
    await createSvnSyncFlow({ ...deps(log), guardMerge: async () => false }).handleFollow()
    expect(store.svnFollow).not.toHaveBeenCalled()
    expect(log).toEqual(['clearError'])
  })

  it('同一时间只走一个流程，不会发第二次', async () => {
    let release!: (o: { kind: 'done'; report: typeof report }) => void
    vi.mocked(store.svnFollow).mockReturnValue(
      new Promise((r) => {
        release = r
      }),
    )
    const d = deps([])

    const first = createSvnSyncFlow(d).handleFollow()
    await vi.waitFor(() => expect(store.svnFollow).toHaveBeenCalled())
    await createSvnSyncFlow(d).handleFollow()
    await createSvnSyncFlow(d).handleSvnUpdate()
    release({ kind: 'done', report })
    await first

    expect(store.svnFollow).toHaveBeenCalledTimes(1)
    expect(store.svnSyncInPreview).not.toHaveBeenCalled()
  })

  it('拒绝：显示错误，不弹报告，按钮复位', async () => {
    const log: string[] = []
    const seen: ConfirmRequest[] = []
    vi.mocked(store.svnFollow).mockResolvedValue({
      kind: 'refused',
      code: 'svn_follow_git_busy',
      message: 'git 正在 rebase',
    })

    await createSvnSyncFlow(
      deps(log, async (r) => {
        seen.push(r)
        return true
      }),
    ).handleFollow()

    expect(seen).toHaveLength(1)
    expect(seen[0].notice).toBe('attention')
    expect(seen[0].message).toContain('git 正在 rebase')
    expect(log).not.toContain('showFollowReport')
    expect(log).toContain('following:false')
  })

  it('命令本身抛错：进错误条，按钮复位', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockRejectedValue({ code: 'io', message: 'x' })

    await createSvnSyncFlow(deps(log)).handleFollow()

    expect(log).toContain('reportError:io')
    expect(log.at(-1)).toBe('following:false')
    expect(log).not.toContain('showFollowReport')
  })

  it('刷新失败不盖掉结局：跟进已经落地，报告照弹', async () => {
    const log: string[] = []
    const d = deps(log)
    d.refreshAfterFollow = async () => {
      throw { code: 'load_graph_failed' }
    }
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })

    await createSvnSyncFlow(d).handleFollow()

    expect(log).toContain('reportError:load_graph_failed')
    expect(log).toContain('showFollowReport')
    // 一项刷新失败不连累另外几项：SVN 侧的状态照样刷
    expect(log).toContain('refreshSvnSync')
    expect(log.at(-1)).toBe('following:false')
  })

  it('拒绝：照旧先刷新完再弹', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue({
      kind: 'refused',
      code: 'svn_follow_git_busy',
      message: 'git 正在 rebase',
    })

    await createSvnSyncFlow(deps(log)).handleFollow()

    expect(log.indexOf('following:false')).toBeLessThan(log.findIndex((l) => l.startsWith('confirm:')))
    expect(log.indexOf('fetchSvnLog')).toBeLessThan(log.indexOf('following:false'))
  })

  it('冲突：手动跟进的确认框等刷新完才弹，它会写磁盘，弹出时不该还有一轮检测在读工作副本', async () => {
    const log: string[] = []
    const d = deps(log, async (r) => {
      log.push(`confirm:${r.title}`)
      return false
    })
    let refreshed!: () => void
    d.refreshSvnSync = () =>
      new Promise<void>((r) => {
        refreshed = r
      })
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)

    const flow = createSvnSyncFlow(d).handleFollow()
    await vi.waitFor(() => expect(log).toContain('refreshSvnSyncState'))
    await new Promise((r) => setTimeout(r, 0))
    expect(log.some((l) => l.startsWith('confirm:'))).toBe(false)

    refreshed()
    await flow
    expect(log.indexOf('following:false')).toBeLessThan(log.findIndex((l) => l.startsWith('confirm:')))
  })

  it('报告里「放回 Local-Only 补丁」会写磁盘：流程把「刷新完成」交给报告，放回等它（独立 review 第 2 条）', async () => {
    const log: string[] = []
    const d = deps(log)
    let refreshed!: () => void
    d.refreshSvnSync = () =>
      new Promise<void>((r) => {
        refreshed = r
      })
    let settled: Promise<void> | undefined
    d.showFollowReport = async (_report, whenRefreshed) => {
      settled = whenRefreshed
      whenRefreshed?.then(() => log.push('report:refreshed'))
    }
    vi.mocked(store.svnFollow).mockResolvedValue({ kind: 'done', report })

    const flow = createSvnSyncFlow(d).handleFollow()
    await vi.waitFor(() => expect(settled).toBeDefined())
    await new Promise((r) => setTimeout(r, 0))
    expect(log).not.toContain('report:refreshed')

    refreshed()
    await flow
    expect(log).toContain('report:refreshed')
  })

  it('冲突：确认之后才走手动跟进，确认框上有冲突的文件，不再过一遍 merge driver', async () => {
    const log: string[] = []
    const seen: ConfirmRequest[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)
    vi.mocked(store.svnFollowManual).mockImplementation(async () => {
      log.push('followManual')
      return { kind: 'done', newRev: 2 }
    })

    await createSvnSyncFlow(
      deps(log, async (r) => {
        seen.push(r)
        await r.action?.(() => {})
        return true
      }),
    ).handleFollow()

    expect(seen[0].title).toBe('跟进遇到冲突')
    expect(seen[0].message).toContain('Code/A.cs')
    expect(seen[0].confirmLabel).toBe('手动跟进')
    expect(store.svnFollowManual).toHaveBeenCalledWith('C:/wc1')
    expect(log.filter((l) => l === 'guardMerge')).toHaveLength(1)
    expect(log).not.toContain('showFollowReport')
  })

  it('冲突时取消：手动跟进永远不自动发起', async () => {
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)

    await createSvnSyncFlow(deps([], async () => false)).handleFollow()

    expect(store.svnFollowManual).not.toHaveBeenCalled()
  })

  it('手动跟进遇到冲突：后续的继续 / 放弃走横幅，这里把结局报出来', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)
    vi.mocked(store.svnFollowManual).mockResolvedValue({ kind: 'rebaseConflict', files: ['A'] })

    await createSvnSyncFlow(deps(log)).handleFollow()

    expect(log.at(-1)).toBe('confirm:手动跟进遇到冲突')
  })
})

describe('跟进冲突框：用磁盘上的内容跟进（设计 2026-11-25-follow-resolve-with-disk）', () => {
  const ready = {
    ...conflict,
    base: 'b'.repeat(40),
    diskReady: true,
    details: [
      {
        path: 'Code/A.cs',
        svnRev: 7,
        svnAuthor: 'li',
        svnRemoved: false,
        preview: null,
        disk: { kind: 'usable' as const },
      },
    ],
  }
  const refused = {
    ...ready,
    diskReady: false,
    details: [{ ...ready.details[0], disk: { kind: 'refused' as const, reason: '冲突处以外还有别的改动' } }],
  }

  /** 冲突框按 `picks` 依次点按钮，记下每次弹出时的模型。 */
  function picking(log: string[], picks: ('disk' | 'manual' | 'cancel')[]) {
    const d = tracked(log)
    const seen: { diskReady: boolean; lines: (string | null)[] }[] = []
    d.showFollowConflict = async (model, run) => {
      seen.push({ diskReady: model.diskReady, lines: model.files.map((f) => f.diskLine) })
      log.push(`conflict:${model.diskReady ? 'ready' : 'manualOnly'}`)
      const pick = picks.shift() ?? 'cancel'
      if (pick !== 'cancel') await run(pick)
    }
    return { d, seen }
  }

  it('点磁盘按钮：带着冲突框列过的文件发出去，不走手动跟进，完成后弹报告', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(ready)
    vi.mocked(store.svnFollowWithDisk).mockImplementation(async () => {
      log.push('svnFollowWithDisk')
      return { kind: 'done', report }
    })
    const { d } = picking(log, ['disk'])

    await createSvnSyncFlow(d).handleFollow()

    // 带上冲突框对比用的新基线：SVN 又前进了的话后端回到冲突框（独立 review 低 5）
    // 再带上标成「磁盘上就是 SVN 的新版本」的文件（这里没有），结论变了后端也回到冲突框
    expect(store.svnFollowWithDisk).toHaveBeenCalledWith(
      'C:/wc1',
      ['Code/A.cs'],
      'b'.repeat(40),
      [],
    )
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    // 命令之后再刷新一轮（第一轮是「跟进」本身的），然后弹报告；新的一次跟进清掉旧提示
    expect(log.lastIndexOf('refreshAfterFollow')).toBeGreaterThan(log.indexOf('svnFollowWithDisk'))
    expect(log.at(-1)).toBe('showFollowReport')
    expect(log.filter((l) => l === 'clearAutoFollowed')).toHaveLength(2)
  })

  it('点磁盘按钮带回了判定：与「跟进」一样直接写回，号在命令发起前取', async () => {
    const log: string[] = []
    const applied: [SyncAfterFollow, number][] = []
    vi.mocked(store.svnFollow).mockResolvedValue(ready)
    let writes = 7
    vi.mocked(store.svnFollowWithDisk).mockImplementation(async () => {
      writes = 8
      return { kind: 'done', report, sync: carried }
    })
    const { d } = picking(log, ['disk'])
    d.svnSyncMark = () => writes
    d.applyFollowedSync = (_path, sync, since) => {
      applied.push([sync, since])
      return true
    }

    await createSvnSyncFlow(d).handleFollow()

    expect(applied).toEqual([[carried, 7]])
  })

  it('点了之后磁盘不能用了：按新结果重开冲突框，只剩手动跟进', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(ready)
    vi.mocked(store.svnFollowWithDisk).mockResolvedValue(refused)
    const { d, seen } = picking(log, ['disk', 'cancel'])

    await createSvnSyncFlow(d).handleFollow()

    expect(seen.map((s) => s.diskReady)).toEqual([true, false])
    expect(seen[1].lines[0]).toContain('冲突处以外还有别的改动')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(log).not.toContain('showFollowReport')
  })

  it('能用磁盘内容时点手动跟进：另弹带警告的手动跟进确认框，确认了才跑', async () => {
    const log: string[] = []
    const asked: ConfirmRequest[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(ready)
    vi.mocked(store.svnFollowManual).mockResolvedValue({ kind: 'done', newRev: 2 })
    const { d } = picking(log, ['manual'])
    d.confirm = async (r) => {
      asked.push(r)
      await r.action?.(() => {})
      return true
    }

    await createSvnSyncFlow(d).handleFollow()

    expect(asked[0].title).toBe('手动跟进')
    expect(asked[0].warning).toContain('会写工作区')
    expect(store.svnFollowManual).toHaveBeenCalledTimes(1)
    expect(store.svnFollowWithDisk).not.toHaveBeenCalled()
  })

  it('只剩手动跟进时：冲突框本身就是确认，点了直接跑，不再弹第二个框', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(refused)
    vi.mocked(store.svnFollowManual).mockResolvedValue({ kind: 'done', newRev: 2 })
    const { d } = picking(log, ['manual'])
    const asked: string[] = []
    d.confirm = async (r) => {
      asked.push(r.title)
      await r.action?.(() => {})
      return true
    }

    await createSvnSyncFlow(d).handleFollow()

    expect(store.svnFollowManual).toHaveBeenCalledTimes(1)
    expect(asked).not.toContain('手动跟进')
  })

  it('磁盘上是旧内容（staleDisk）：不是重放冲突，照旧是手动跟进的确认框', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue({ ...conflict, staleDisk: true })
    const { d } = picking(log, ['disk'])

    await createSvnSyncFlow(d).handleFollow()

    expect(log.some((l) => l.startsWith('conflict:'))).toBe(false)
    expect(store.svnFollowWithDisk).not.toHaveBeenCalled()
  })
})

describe('handleCheckoutBehind', () => {
  /** 按下确认框上的哪一颗按钮。 */
  const press =
    (log: string[], pick: 'confirm' | 'alternative' | 'cancel', seen: ConfirmRequest[] = []) =>
    async (r: ConfirmRequest): Promise<boolean> => {
      seen.push(r)
      log.push(`confirm:${r.title}`)
      // 第二个框是手动跟进自己的确认
      if (seen.length > 1 || pick === 'confirm') {
        await r.action?.(() => {})
        return true
      }
      if (pick === 'alternative') r.alternative?.onSelect()
      return false
    }

  it('切换并手动跟进（默认）：切分支 → merge driver → 手动跟进自己的确认框', async () => {
    const log: string[] = []
    const seen: ConfirmRequest[] = []
    vi.mocked(store.svnFollowManual).mockImplementation(async () => {
      log.push('followManual')
      return { kind: 'done', newRev: 2 }
    })

    await createSvnSyncFlow(deps(log, press(log, 'confirm', seen))).handleCheckoutBehind('old')

    expect(seen[0].confirmLabel).toBe('切换并手动跟进')
    expect(seen[0].alternative?.label).toBe('仅切换')
    expect(log).toEqual([
      'clearError',
      'confirm:切换到落后基线的分支',
      'checkout:old',
      'clearError',
      'guardMerge',
      'confirm:手动跟进',
      'followManual',
      'refreshSvnSyncState',
      'refreshSvnSync',
      'fetchSvnLog',
    ])
  })

  it('仅切换：只切分支，不碰手动跟进', async () => {
    const log: string[] = []
    await createSvnSyncFlow(deps(log, press(log, 'alternative'))).handleCheckoutBehind('old')
    expect(log).toContain('checkout:old')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(log).not.toContain('guardMerge')
  })

  it('取消：什么都不做', async () => {
    const log: string[] = []
    await createSvnSyncFlow(deps(log, press(log, 'cancel'))).handleCheckoutBehind('old')
    expect(log).not.toContain('checkout:old')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
  })

  it('切分支被工作区改动挡住：沿用错误提示，不走手动跟进，也不替用户 stash', async () => {
    const log: string[] = []
    const d = deps(log, press(log, 'confirm'))
    d.checkoutBranch = async () => {
      throw { code: 'checkout_blocked', message: 'local changes would be overwritten' }
    }

    await createSvnSyncFlow(d).handleCheckoutBehind('old')

    expect(log).toContain('reportError:checkout_blocked')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(log).not.toContain('confirm:手动跟进')
  })

  it('同一时间只走一个流程', async () => {
    const log: string[] = []
    const d = deps(log)
    d.running.current = true
    await createSvnSyncFlow(d).handleCheckoutBehind('old')
    expect(log).toEqual([])
  })
})

describe('切换之后的手动跟进（只经由「切换并手动跟进」发起，Review 3 第 4 条）', () => {
  /** 切分支的框点确认（它没有 action）；之后的框交给 `rest`。 */
  const afterSwitch =
    (log: string[], rest: (r: ConfirmRequest) => Promise<boolean>) =>
    async (r: ConfirmRequest): Promise<boolean> => {
      if (r.title === '切换到落后基线的分支') {
        log.push(`confirm:${r.title}`)
        return true
      }
      return rest(r)
    }
  const accept = (log: string[]) => async (r: ConfirmRequest) => {
    log.push(`confirm:${r.title}`)
    await r.action?.(() => {})
    return true
  }

  it('永远不自动执行：手动跟进的框不确认就什么都不发', async () => {
    const log: string[] = []
    const decline = async (r: ConfirmRequest) => {
      log.push(`confirm:${r.title}`)
      return false
    }
    await createSvnSyncFlow(deps(log, afterSwitch(log, decline))).handleCheckoutBehind('old')
    expect(log).toContain('confirm:手动跟进')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(log).not.toContain('refreshSvnSync')
  })

  it('merge driver 没确认时连手动跟进的框都不弹', async () => {
    const log: string[] = []
    await createSvnSyncFlow({
      ...deps(log, afterSwitch(log, accept(log))),
      guardMerge: async () => false,
    }).handleCheckoutBehind('old')
    expect(store.svnFollowManual).not.toHaveBeenCalled()
    expect(log).toEqual([
      'clearError',
      'confirm:切换到落后基线的分支',
      'checkout:old',
      'clearError',
    ])
  })

  it('冲突出口与暂存没保住都要让用户看见', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowManual).mockResolvedValueOnce({ kind: 'rebaseConflict', files: ['A'] })
    await createSvnSyncFlow(deps(log, afterSwitch(log, accept(log)))).handleCheckoutBehind('old')
    expect(log.at(-1)).toBe('confirm:手动跟进遇到冲突')

    vi.mocked(store.svnFollowManual).mockResolvedValueOnce({
      kind: 'stageLost',
      newRev: 2,
      stashOid: 's'.repeat(40),
      files: ['Code/B.cs'],
    })
    await createSvnSyncFlow(deps(log, afterSwitch(log, accept(log)))).handleCheckoutBehind('old')
    expect(log.at(-1)).toBe('confirm:手动跟进完成，暂存状态没保住')
  })
})

describe('横幅上手动跟进记录的继续 / 放弃', () => {
  const unfinished = (phase: 'rebase' | 'applying-stash') => () => ({
    locked: false,
    holder: null,
    unfinished: { flow: 'follow_manual' as const, phase, opid: 'x', startedAt: 1 },
  })

  it('走更新的继续命令，文案说手动跟进', async () => {
    // 放回那一步：rebase 冲突时的「继续」不弹框（见下面问题 2 的用例），那里也走同一个命令
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow({
      ...deps(log),
      syncState: unfinished('applying-stash'),
    }).handleSyncAction('syncContinue')

    expect(store.svnSyncContinue).toHaveBeenCalledWith('C:/wc1')
    expect(store.svnFollowContinue).not.toHaveBeenCalled()
    expect(log).toContain('confirm:继续手动跟进')
  })

  it('放弃的结局也说手动跟进', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncAbort).mockResolvedValue({ kind: 'aborted' })

    await createSvnSyncFlow({ ...deps(log), syncState: unfinished('rebase') }).handleSyncAction(
      'syncAbort',
    )

    expect(log).toContain('confirm:放弃这次手动跟进')
    expect(log.at(-1)).toBe('confirm:已放弃这次手动跟进')
  })

  it('继续到最后暂存没保住：手动跟进的记录按手动跟进的话报出来', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({
      kind: 'stageLost',
      newRev: 2,
      stashOid: 's'.repeat(40),
      files: [],
    })

    await createSvnSyncFlow({
      ...deps(log),
      syncState: unfinished('applying-stash'),
    }).handleSyncAction('syncContinue')

    expect(log.at(-1)).toBe('confirm:手动跟进完成，暂存状态没保住')
  })
})

describe('handleSvnUpdate', () => {
  it('重新点「更新」先清掉上一次的错误条，再去预览（2026-09-30 E2E 场景 6 → 7）', async () => {
    // 场景 6 的「分支上有 merge」红条在用户撤掉 merge 之后仍挂着，与新横幅叠在一起
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockImplementation(async () => {
      log.push('preview')
      return preview
    })
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow(deps(log)).handleSvnUpdate()

    expect(log.indexOf('clearError')).toBeGreaterThanOrEqual(0)
    expect(log.indexOf('clearError')).toBeLessThan(log.indexOf('preview'))
  })

  it('这一次预览又被拒：先清旧的、再报新的——新错误不能被清掉', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockRejectedValue({ code: 'sync_in_merge_in_range', message: 'm' })

    await createSvnSyncFlow(deps(log)).handleSvnUpdate()

    expect(log).toEqual(['clearError', 'guardMerge', 'confirm:更新', 'reportError:sync_in_merge_in_range'])
    expect(store.svnSyncIn).not.toHaveBeenCalled()
  })

  it('执行、刷新 SVN 侧状态；冲突结局再弹一个「知道了」', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'rebaseConflict', files: ['Code/A.cs'] })
    const titles: (string | undefined)[] = []
    const confirm = async (r: ConfirmRequest) => {
      titles.push(r.confirmLabel)
      await r.action?.(() => {})
      return true
    }

    await createSvnSyncFlow(deps(log, confirm)).handleSvnUpdate()

    expect(store.svnSyncIn).toHaveBeenCalledWith('C:/wc1', {
      origBranch: 'work',
      origHead: preview.origHead,
      baselineOid: preview.baselineOid,
    })
    expect(log).toContain('refreshSvnSyncState')
    expect(titles).toEqual(['更新', '知道了'])
  })

  it('检查服务器也在进度框里做：那几秒界面有框挡着，点不开别的确认框（PR 262 review 第 1 条）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockImplementation(async () => {
      log.push('preview')
      return preview
    })
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    await createSvnSyncFlow(deps(log)).handleSvnUpdate()
    expect(log.indexOf('confirm:更新')).toBeGreaterThan(-1)
    expect(log.indexOf('confirm:更新')).toBeLessThan(log.indexOf('preview'))
  })

  it('检查完把说明换成从哪更新到哪', async () => {
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    const said: string[] = []
    const confirm = async (r: ConfirmRequest) => {
      said.push(r.message)
      await r.action?.((m) => said.push(m))
      return true
    }
    await createSvnSyncFlow(deps([], confirm)).handleSvnUpdate()
    expect(said).toEqual([expect.stringContaining('检查'), 'r1 → r2'])
  })

  it('更新前有已暂存的文件：做完提示重新暂存，列出是哪几个（PR 262 review 第 2 条）', async () => {
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    const seen: ConfirmRequest[] = []
    const confirm = async (r: ConfirmRequest) => {
      seen.push(r)
      await r.action?.(() => {})
      return true
    }
    await createSvnSyncFlow({ ...deps([], confirm), stagedPaths: () => ['Code/A.cs'] }).handleSvnUpdate()
    expect(seen).toHaveLength(2)
    expect(seen[1].notice).toBe('ok')
    expect(seen[1].message).toContain('Code/A.cs')

    // 没有暂存就不打扰
    seen.length = 0
    await createSvnSyncFlow(deps([], confirm)).handleSvnUpdate()
    expect(seen).toHaveLength(1)
  })

  it('不再问一次：框打开就执行，只显示进度；结局提示照常等用户点', async () => {
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'rebaseConflict', files: ['Code/A.cs'] })
    const auto: (boolean | undefined)[] = []
    const confirm = async (r: ConfirmRequest) => {
      auto.push(r.autoStart)
      await r.action?.(() => {})
      return true
    }

    await createSvnSyncFlow(deps([], confirm)).handleSvnUpdate()

    expect(auto).toEqual([true, undefined])
  })

  it('结局提示以 notice 弹出（只有一个按钮），更新的框本身不是 notice', async () => {
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'rebaseConflict', files: ['Code/A.cs'] })
    const notices: (string | undefined)[] = []
    const confirm = async (r: ConfirmRequest) => {
      notices.push(r.notice)
      await r.action?.(() => {})
      return true
    }

    await createSvnSyncFlow(deps([], confirm)).handleSvnUpdate()

    expect(notices).toEqual([undefined, 'attention'])
  })
})

describe('同一时间只走一个流程（PR #49 Codex review #5）', () => {
  it('预览还在路上时再点「更新」或横幅按钮：不再发第二次', async () => {
    // 预览要跑 `svn status -u`（网络），几秒里界面上没有框挡着，工具栏和横幅都点得到
    let release!: (p: SyncInPreview) => void
    vi.mocked(store.svnSyncInPreview).mockReturnValue(
      new Promise((r) => {
        release = r
      }),
    )
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    // RepoTab 每次渲染都重新 create 一次：标记必须活在注入的 `running` 里，不能在闭包里
    const d = deps([])

    const first = createSvnSyncFlow(d).handleSvnUpdate()
    await createSvnSyncFlow(d).handleSvnUpdate()
    await createSvnSyncFlow(d).handleSyncAction('syncAbort')
    release(preview)
    await first

    expect(store.svnSyncInPreview).toHaveBeenCalledTimes(1)
    expect(store.svnSyncAbort).not.toHaveBeenCalled()
    expect(store.svnSyncIn).toHaveBeenCalledTimes(1)
  })

  it('上一次走完（包括失败）之后可以再点', async () => {
    vi.mocked(store.svnSyncInPreview).mockRejectedValueOnce({ code: 'x', message: 'm' })
    const flow = createSvnSyncFlow(deps([]))
    await flow.handleSvnUpdate()
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    await flow.handleSvnUpdate()
    expect(store.svnSyncInPreview).toHaveBeenCalledTimes(2)
    expect(store.svnSyncIn).toHaveBeenCalledTimes(1)
  })
})

describe('收尾之后的刷新失败（3a 最终 review 第 3 条在「更新」侧的同形问题）', () => {
  /** 与真对话框一样：`action` 抛错时留在原地显示错误。 */
  const dialog =
    (log: string[]) =>
    async (r: ConfirmRequest): Promise<boolean> => {
      log.push(`confirm:${r.title}`)
      try {
        await r.action?.(() => {})
      } catch (e) {
        log.push(`dialogError:${(e as { code?: string }).code}`)
        return false
      }
      return true
    }

  it('更新成功后刷新失败：对话框不报错，刷新的错误进错误条', async () => {
    // 更新已经落地，对话框却留在原地报错、「更新」还能点，用户会以为没更新上
    const log: string[] = []
    const d = deps(log, dialog(log))
    d.refreshSvnSync = async () => {
      throw { code: 'svn_check_failed' }
    }
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'rebaseConflict', files: ['Code/A.cs'] })

    await createSvnSyncFlow(d).handleSvnUpdate()

    expect(log.some((l) => l.startsWith('dialogError'))).toBe(false)
    expect(log).toContain('reportError:svn_check_failed')
    // 结局照常弹出
    expect(log.filter((l) => l.startsWith('confirm:'))).toHaveLength(2)
    expect(log).toContain('fetchSvnLog')
  })

  it('横幅上的继续成功后刷新失败：同样不报到对话框里', async () => {
    const log: string[] = []
    const d = deps(log, dialog(log))
    d.refreshSvnSyncState = async () => {
      throw { code: 'journal_unreadable' }
    }
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow(d).handleSyncAction('syncContinue')

    expect(log.some((l) => l.startsWith('dialogError'))).toBe(false)
    expect(log).toContain('reportError:journal_unreadable')
    // 同步状态读不出来不该让失同步的复查也不跑：两项同时发、各报各的错
    expect(log).toContain('refreshSvnSync')
  })

  it('执行本身失败：对话框里显示的仍是后端原本的错误', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_update_failed' })
    vi.mocked(store.svnSyncState).mockResolvedValue({ locked: false, holder: null, unfinished: null })

    await createSvnSyncFlow(deps(log, dialog(log))).handleSvnUpdate()

    expect(log).toContain('dialogError:sync_in_update_failed')
  })

  it('失败后停在服务器原版上：收起确认框交给恢复框，不再留着能带旧预览重发的框（2026-11-30 事故）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_files_in_use' })
    vi.mocked(store.svnSyncState).mockResolvedValue({
      locked: false,
      holder: null,
      unfinished: {
        flow: 'sync_in',
        phase: 'stashed',
        opid: 'op',
        startedAt: 1,
        wip: { onBaseline: true },
      },
    })

    await createSvnSyncFlow(deps(log, dialog(log))).handleSvnUpdate()

    expect(log.some((l) => l.startsWith('dialogError'))).toBe(false)
    expect(log).toContain('refreshSvnSyncState')
    expect(log.filter((l) => l.startsWith('confirm:'))).toHaveLength(1)
  })

  it('停在服务器原版上、原因是冲突：收起确认框，不叠冲突列表——恢复框自己列（设计 2026-12-05 §5.4）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_update_conflict' })
    vi.mocked(store.svnSyncState).mockResolvedValue(stranded)

    await createSvnSyncFlow({
      ...deps(log, dialog(log)),
      offerSvnConflicts: () => log.push('offerSvnConflicts'),
    }).handleSvnUpdate()

    expect(log.some((l) => l.startsWith('dialogError'))).toBe(false)
    expect(log).not.toContain('offerSvnConflicts')
  })

  it('读不到最新状态时照旧把错误留在框里', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_files_in_use' })
    vi.mocked(store.svnSyncState).mockRejectedValue({ code: 'svn_journal_corrupt' })

    await createSvnSyncFlow(deps(log, dialog(log))).handleSvnUpdate()

    expect(log).toContain('dialogError:sync_in_files_in_use')
  })
})

const stranded = {
  locked: false,
  holder: null,
  unfinished: {
    flow: 'sync_in' as const,
    phase: 'stashed' as const,
    opid: 'op',
    startedAt: 1,
    wip: { onBaseline: true },
  },
}

describe('恢复框的两颗按钮', () => {
  it('「继续」：先过 merge driver，不弹确认框，跑完刷新', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow(deps(log)).handleRecovery('syncContinue')

    expect(log[0]).toBe('clearError')
    expect(log).toContain('guardMerge')
    expect(store.svnSyncContinue).toHaveBeenCalledWith('C:/wc1')
    expect(log.some((l) => l.startsWith('confirm:'))).toBe(false)
    expect(log).toContain('refreshSvnSyncState')
  })

  it('「放弃」：调放弃命令', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncAbort).mockResolvedValue({ kind: 'aborted' })

    await createSvnSyncFlow(deps(log)).handleRecovery('syncAbort')

    expect(store.svnSyncAbort).toHaveBeenCalledWith('C:/wc1')
    expect(log).not.toContain('guardMerge')
  })

  it('失败之前已经回到了分支上：框会撤掉，错误改走顶部错误条（独立 review M3）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'sync_in_state_changed' })
    vi.mocked(store.svnSyncState).mockResolvedValue({
      locked: false,
      holder: null,
      unfinished: {
        flow: 'sync_in',
        phase: 'rebase',
        opid: 'op',
        startedAt: 1,
        wip: { onBaseline: false },
      },
    })

    await createSvnSyncFlow(deps(log)).handleRecovery('syncContinue')

    expect(log).toContain('reportError:sync_in_state_changed')
  })

  it('停在基线上又撞上冲突：错误抛回给恢复框，不叠冲突列表（设计 2026-12-05 §5.4）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'sync_in_update_conflict' })
    vi.mocked(store.svnSyncState).mockResolvedValue(stranded)

    await expect(
      createSvnSyncFlow({ ...deps(log), offerSvnConflicts: () => log.push('offerSvnConflicts') }).handleRecovery(
        'syncContinue',
      ),
    ).rejects.toEqual({ code: 'sync_in_update_conflict' })
    expect(log).not.toContain('offerSvnConflicts')
  })

  it('撞上冲突、但已经回到分支上（恢复框会撤掉）：错误走顶部错误条，再弹冲突列表', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'sync_in_update_conflict' })
    vi.mocked(store.svnSyncState).mockResolvedValue({ locked: false, holder: null, unfinished: null })

    await createSvnSyncFlow({
      ...deps(log),
      offerSvnConflicts: () => log.push('offerSvnConflicts'),
    }).handleRecovery('syncContinue')

    expect(log).toContain('reportError:sync_in_update_conflict')
    expect(log.at(-1)).toBe('offerSvnConflicts')
  })

  it('失败：错误抛回给框（框不关），状态照样刷新', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'sync_in_files_in_use' })
    vi.mocked(store.svnSyncState).mockResolvedValue(stranded)

    await expect(createSvnSyncFlow(deps(log)).handleRecovery('syncContinue')).rejects.toEqual({
      code: 'sync_in_files_in_use',
    })
    expect(log).toContain('refreshSvnSyncState')
  })
})

describe('更新之后弹 SVN 冲突列表（设计 2026-11-28-update-conflict-resolve-in-jkk §3.2）', () => {
  /** 与真对话框一样：`action` 抛错时留在原地显示错误。 */
  const dialog =
    (log: string[]) =>
    async (r: ConfirmRequest): Promise<boolean> => {
      log.push(`confirm:${r.title}`)
      try {
        await r.action?.(() => {})
      } catch (e) {
        log.push(`dialogError:${(e as { code?: string }).code}`)
        return false
      }
      return true
    }
  const watched = (log: string[], confirm?: (r: ConfirmRequest) => Promise<boolean>) => ({
    ...deps(log, confirm),
    offerSvnConflicts: () => log.push('offerSvnConflicts'),
  })

  it('更新走完：结局之后查一次，排在最后', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow(watched(log)).handleSvnUpdate()

    expect(log.filter((l) => l === 'offerSvnConflicts')).toHaveLength(1)
    expect(log.at(-1)).toBe('offerSvnConflicts')
  })

  it('停在 rebase 冲突上：不查，等「继续」走完', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'rebaseConflict', files: ['Code/A.cs'] })

    await createSvnSyncFlow(watched(log)).handleSvnUpdate()

    expect(log).not.toContain('offerSvnConflicts')
  })

  it('预检报「有冲突没解决」：报错，再弹列表', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockRejectedValue({ code: 'sync_in_svn_conflicted', message: 'm' })

    await createSvnSyncFlow(watched(log)).handleSvnUpdate()

    expect(log).toEqual([
      'clearError',
      'guardMerge',
      'confirm:更新',
      'reportError:sync_in_svn_conflicted',
      'offerSvnConflicts',
    ])
  })

  it('预检的其他错误：不弹', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockRejectedValue({ code: 'sync_in_merge_in_range', message: 'm' })

    await createSvnSyncFlow(watched(log)).handleSvnUpdate()

    expect(log).not.toContain('offerSvnConflicts')
  })

  it('执行中整次回退（不能放行的冲突）：错误留在对话框里，框关掉之后弹列表', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_update_conflict' })

    await createSvnSyncFlow(watched(log, dialog(log))).handleSvnUpdate()

    expect(log.indexOf('dialogError:sync_in_update_conflict')).toBeGreaterThanOrEqual(0)
    expect(log.at(-1)).toBe('offerSvnConflicts')
  })

  it('执行中别的错误：不弹', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_update_failed' })

    await createSvnSyncFlow(watched(log, dialog(log))).handleSvnUpdate()

    expect(log).not.toContain('offerSvnConflicts')
  })

  it('横幅上的继续走完、或停在录制被冲突拦下：都弹', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done', newRev: 2 })
    await createSvnSyncFlow(watched(log)).handleSyncAction('syncContinue')
    expect(log.filter((l) => l === 'offerSvnConflicts')).toHaveLength(1)

    const log2: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'svn_preflight_conflicted' })
    await createSvnSyncFlow(watched(log2, dialog(log2))).handleSyncAction('syncContinue')
    expect(log2).toContain('dialogError:svn_preflight_conflicted')
    expect(log2.at(-1)).toBe('offerSvnConflicts')
  })

  it('rebase 阶段的继续（不弹确认框）报冲突：错误进错误条，再弹列表', async () => {
    const log: string[] = []
    const d = {
      ...watched(log),
      syncState: () =>
        ({ unfinished: { flow: 'sync_in', phase: 'rebase' } }) as unknown as ReturnType<
          SvnSyncFlowDeps['syncState']
        >,
    }
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'svn_preflight_conflicted' })

    await createSvnSyncFlow(d).handleSyncAction('syncContinue')

    expect(log).toContain('reportError:svn_preflight_conflicted')
    expect(log.at(-1)).toBe('offerSvnConflicts')
  })
})

describe('handleSyncAction', () => {
  it('横幅上的继续 / 放弃同样先清掉上一次的错误条', async () => {
    for (const id of ['syncContinue', 'syncAbort'] as const) {
      const log: string[] = []
      vi.mocked(store.svnSyncContinue).mockImplementation(async () => {
        log.push('continue')
        return { kind: 'done', newRev: 2 }
      })
      vi.mocked(store.svnSyncAbort).mockImplementation(async () => {
        log.push('abort')
        return { kind: 'aborted' }
      })

      await createSvnSyncFlow(deps(log)).handleSyncAction(id)

      const act = id === 'syncContinue' ? 'continue' : 'abort'
      expect(log.indexOf('clearError'), id).toBeGreaterThanOrEqual(0)
      expect(log.indexOf('clearError'), id).toBeLessThan(log.indexOf(act))
    }
  })
})

describe('跟进记录的「继续」', () => {
  it('清错 → merge driver 确认 → 执行 → 刷新 → 弹报告，走的是跟进的命令', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowContinue).mockImplementation(async () => {
      log.push('followContinue')
      return { kind: 'done', report }
    })

    await createSvnSyncFlow(deps(log)).handleSyncAction('followContinue')

    expect(store.svnSyncContinue).not.toHaveBeenCalled()
    expect(store.svnSyncAbort).not.toHaveBeenCalled()
    expect(log).toEqual([
      'clearError',
      'guardMerge',
      'confirm:继续跟进',
      'followContinue',
      'refreshAfterFollow',
      'refreshSvnSyncState',
      'refreshSvnSync',
      'fetchSvnLog',
      'showFollowReport',
    ])
  })

  it('恢复之后重新跟进遇到冲突：同样落到手动跟进，不留一句没有按钮的话', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollowContinue).mockResolvedValue(conflict)
    vi.mocked(store.svnFollowManual).mockResolvedValue({ kind: 'done', newRev: 2 })

    await createSvnSyncFlow(deps(log)).handleSyncAction('followContinue')

    expect(log).toContain('confirm:跟进遇到冲突')
    expect(store.svnFollowManual).toHaveBeenCalledTimes(1)
  })

  it('恢复被拒：把后端的话告诉用户', async () => {
    const seen: ConfirmRequest[] = []
    vi.mocked(store.svnFollowContinue).mockResolvedValue({
      kind: 'refused',
      code: 'svn_index_busy',
      message: '索引被占着',
    })

    await createSvnSyncFlow(
      deps([], async (r) => {
        seen.push(r)
        await r.action?.(() => {})
        return true
      }),
    ).handleSyncAction('followContinue')

    expect(seen.at(-1)?.message).toContain('索引被占着')
    expect(seen.at(-1)?.notice).toBe('attention')
  })

  it('恢复可能重新重放，guardMerge 返回 false 时什么都不做', async () => {
    const log: string[] = []
    await createSvnSyncFlow({ ...deps(log), guardMerge: async () => false }).handleSyncAction(
      'followContinue',
    )
    expect(store.svnFollowContinue).not.toHaveBeenCalled()
  })

  it('取消确认框时没有结局可报', async () => {
    const log: string[] = []
    await createSvnSyncFlow(deps(log, async () => false)).handleSyncAction('followContinue')
    expect(store.svnFollowContinue).not.toHaveBeenCalled()
    expect(log).not.toContain('refreshSvnSync')
  })
})

describe('合并前的 merge driver 确认', () => {
  it('guardMerge 返回 false 时「更新」不预览、不执行', async () => {
    const log: string[] = []
    await createSvnSyncFlow({ ...deps(log), guardMerge: async () => false }).handleSvnUpdate()
    expect(store.svnSyncInPreview).not.toHaveBeenCalled()
    expect(store.svnSyncIn).not.toHaveBeenCalled()
  })

  it('「更新」先过 guardMerge 再预览', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockImplementation(async () => {
      log.push('preview')
      return preview
    })
    vi.mocked(store.svnSyncIn).mockResolvedValue({ kind: 'done', newRev: 2 })
    await createSvnSyncFlow(deps(log)).handleSvnUpdate()
    expect(log.indexOf('guardMerge')).toBeGreaterThanOrEqual(0)
    expect(log.indexOf('guardMerge')).toBeLessThan(log.indexOf('preview'))
  })

  it('横幅上的「继续」要过 guardMerge，返回 false 时不调后端', async () => {
    const log: string[] = []
    await createSvnSyncFlow({ ...deps(log), guardMerge: async () => false }).handleSyncAction('syncContinue')
    expect(store.svnSyncContinue).not.toHaveBeenCalled()
  })

  it('「放弃」不合并，不过 guardMerge', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncAbort).mockResolvedValue({ kind: 'aborted' } as never)
    await createSvnSyncFlow({ ...deps(log), guardMerge: async () => false }).handleSyncAction('syncAbort')
    expect(store.svnSyncAbort).toHaveBeenCalled()
  })
})

describe('rebase 冲突时的「我已解决，继续」不再弹确认框（2026-11-19 使用报告问题 2）', () => {
  // 按钮文字本身就是确认；还有没解决的文件时后端什么都不改就拒绝（`continue_sync`）
  const at = (flow: 'sync_in' | 'follow_manual', phase: 'rebase' | 'applying-stash') => () => ({
    locked: false,
    holder: null,
    unfinished: { flow, phase, opid: 'x', startedAt: 1 },
  })
  const busyLog = (log: string[]) => (b: { id: string; label: string } | null) => {
    log.push(b ? `busy:${b.id}|${b.label}` : 'busy:null')
  }

  for (const flow of ['sync_in', 'follow_manual'] as const) {
    it(`${flow}：清错 → merge driver → 按钮显示「正在继续…」→ 执行 → 刷新 → 复位，不弹框`, async () => {
      const log: string[] = []
      vi.mocked(store.svnSyncContinue).mockImplementation(async () => {
        log.push('continue')
        return { kind: 'done', newRev: 2 }
      })

      await createSvnSyncFlow({
        ...deps(log),
        syncState: at(flow, 'rebase'),
        setSyncActionBusy: busyLog(log),
      }).handleSyncAction('syncContinue')

      expect(log).toEqual([
        'clearError',
        'guardMerge',
        'busy:syncContinue|正在继续…',
        'continue',
        'refreshSvnSyncState',
        'refreshSvnSync',
        'fetchSvnLog',
        'busy:null',
      ])
    })
  }

  it('还有没解决的文件：后端拒绝，先刷新横幅再进错误条，按钮复位', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockRejectedValue({ code: 'sync_in_unresolved' })

    await createSvnSyncFlow({
      ...deps(log),
      syncState: at('follow_manual', 'rebase'),
      setSyncActionBusy: busyLog(log),
    }).handleSyncAction('syncContinue')

    expect(log.some((l) => l.startsWith('confirm:'))).toBe(false)
    expect(log.indexOf('refreshSvnSyncState')).toBeGreaterThan(-1)
    expect(log.indexOf('refreshSvnSyncState')).toBeLessThan(log.indexOf('reportError:sync_in_unresolved'))
    expect(log.at(-1)).toBe('busy:null')
  })

  it('继续之后又停在冲突上：按钮先复位，结局照常报出来', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'rebaseConflict', files: ['A'] })

    await createSvnSyncFlow({
      ...deps(log),
      syncState: at('follow_manual', 'rebase'),
      setSyncActionBusy: busyLog(log),
    }).handleSyncAction('syncContinue')

    expect(log.at(-1)).toBe('confirm:手动跟进遇到冲突')
    expect(log.indexOf('busy:null')).toBeLessThan(log.indexOf('confirm:手动跟进遇到冲突'))
  })

  it('执行中再点一次：没有框挡着，第二次被 `exclusive` 挡掉，只发一次命令', async () => {
    const log: string[] = []
    let release!: () => void
    vi.mocked(store.svnSyncContinue).mockImplementation(
      () =>
        new Promise((resolve) => {
          release = () => resolve({ kind: 'done', newRev: 2 })
        }),
    )
    // 同一个 `running`：RepoTab 每次渲染都重新 create 流程，靠 ref 共用这个标记
    const flow = createSvnSyncFlow({
      ...deps(log),
      syncState: at('sync_in', 'rebase'),
      setSyncActionBusy: busyLog(log),
    })

    const first = flow.handleSyncAction('syncContinue')
    await vi.waitFor(() => expect(store.svnSyncContinue).toHaveBeenCalledTimes(1))
    await flow.handleSyncAction('syncContinue')
    release()
    await first

    expect(store.svnSyncContinue).toHaveBeenCalledTimes(1)
    expect(log.filter((l) => l.startsWith('busy:syncContinue'))).toHaveLength(1)
  })

  it('merge driver 没确认：什么都不做，按钮不动', async () => {
    const log: string[] = []
    await createSvnSyncFlow({
      ...deps(log),
      guardMerge: async () => false,
      syncState: at('sync_in', 'rebase'),
      setSyncActionBusy: busyLog(log),
    }).handleSyncAction('syncContinue')
    expect(store.svnSyncContinue).not.toHaveBeenCalled()
    expect(log.some((l) => l.startsWith('busy:'))).toBe(false)
  })

  it('放回改动阶段的「继续」照旧确认：框里有「备份留在 stash 列表里、由你自己删」这条新信息', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncContinue).mockResolvedValue({ kind: 'done', newRev: 2 })
    await createSvnSyncFlow({
      ...deps(log),
      syncState: at('follow_manual', 'applying-stash'),
      setSyncActionBusy: busyLog(log),
    }).handleSyncAction('syncContinue')
    expect(log).toContain('confirm:继续手动跟进')
    expect(log.some((l) => l.startsWith('busy:'))).toBe(false)
  })

  it('「放弃」照旧确认（danger）', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncAbort).mockResolvedValue({ kind: 'aborted' })
    await createSvnSyncFlow({
      ...deps(log),
      syncState: at('sync_in', 'rebase'),
      setSyncActionBusy: busyLog(log),
    }).handleSyncAction('syncAbort')
    expect(log).toContain('confirm:放弃这次更新')
  })
})

describe('「更新」执行出错时不重新预览（设计 2026-12-05 §5.3）', () => {
  /** 像真弹框一样：action 抛错就留在原地（这里记下错误后当用户关掉了）。 */
  const dialog = (asked: ConfirmRequest[]) => async (r: ConfirmRequest) => {
    asked.push(r)
    try {
      await r.action?.(() => {})
    } catch {
      return false
    }
    return true
  }

  it('错误留在框里，不重新预览：`sync_in_state_changed` 也会在半路抛出，那时记录与 stash 还在', async () => {
    const asked: ConfirmRequest[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValueOnce(preview)
    vi.mocked(store.svnSyncIn).mockRejectedValueOnce({ code: 'sync_in_state_changed' })

    await createSvnSyncFlow(deps([], dialog(asked))).handleSvnUpdate()

    expect(store.svnSyncInPreview).toHaveBeenCalledTimes(1)
    expect(asked).toHaveLength(1)
  })
})

describe('确认框里执行失败之后也刷新（第 75 号 issue，PR 第 49 条第二轮 review 第 8 条）', () => {
  /** 与真对话框一样：`action` 抛错时留在原地显示错误。 */
  const dialog =
    (log: string[]) =>
    async (r: ConfirmRequest): Promise<boolean> => {
      log.push(`confirm:${r.title}`)
      try {
        await r.action?.(() => {})
      } catch (e) {
        log.push(`dialogError:${(e as { code?: string }).code}`)
        return false
      }
      return true
    }
  const REFRESH = ['refreshSvnSyncState', 'refreshSvnSync', 'fetchSvnLog']
  /** 刷新那几项与对话框报错的先后：刷新在前，用户看到错误时横幅与 SVN 日志已经是新的。 */
  const tail = (log: string[]) =>
    log.filter((l) => REFRESH.includes(l) || l.startsWith('dialogError'))

  it('更新：接管（重建基线）之后又失败——横幅与 SVN 日志先刷新，错误照旧留在框里', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncInPreview).mockResolvedValue({ ...preview, catchUpRev: 3 })
    vi.mocked(store.svnSyncIn).mockRejectedValue({ code: 'sync_in_update_failed' })

    await createSvnSyncFlow(deps(log, dialog(log))).handleSvnUpdate()

    expect(tail(log)).toEqual([...REFRESH, 'dialogError:sync_in_update_failed'])
  })

  it('横幅上的放弃（走确认框）失败：先刷新，错误留在框里', async () => {
    const log: string[] = []
    vi.mocked(store.svnSyncAbort).mockRejectedValue({ code: 'sync_in_rebase_done_outside' })

    await createSvnSyncFlow(deps(log, dialog(log))).handleSyncAction('syncAbort')

    expect(tail(log)).toEqual([...REFRESH, 'dialogError:sync_in_rebase_done_outside'])
  })

  it('跟进冲突转手动跟进失败：先刷新，错误留在框里', async () => {
    const log: string[] = []
    vi.mocked(store.svnFollow).mockResolvedValue(conflict)
    vi.mocked(store.svnFollowManual).mockRejectedValue({ code: 'sync_in_checkout_failed' })

    await createSvnSyncFlow(deps(log, dialog(log))).handleFollow()

    // 跟进冲突之前那次刷新不算：只看手动跟进的确认框弹出之后
    const after = log.slice(log.findLastIndex((l) => l.startsWith('confirm:')))
    expect(tail(after)).toEqual([...REFRESH, 'dialogError:sync_in_checkout_failed'])
  })
})
