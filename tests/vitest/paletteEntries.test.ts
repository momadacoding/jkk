import { describe, expect, it, vi } from 'vitest'
import {
  appCommandEntries,
  repoEntries,
  repoScopeEntries,
  type RepoHandlers,
  type RepoScope,
} from '@/engine/paletteEntries'
import type { PaletteEntry } from '@/engine/commandPalette'
import { ALL_CAPABILITIES, NO_GIT_ONLY_CAPABILITIES } from '@/engine/capabilities'
import type { RefPointer, Worktree } from '@/engine/types'

function ref(name: string, kind: RefPointer['kind']): RefPointer {
  return { name, hash: '1a2b3c4', kind, ahead: null, behind: null, goneUpstream: null }
}

function wt(path: string, branch: string, isMain = false): Worktree {
  return { name: path, path, head: '1a2b3c4', branch, isMain }
}

function scope(extra: Partial<RepoScope> = {}): RepoScope {
  return {
    refs: [],
    head: 'main',
    worktrees: [],
    currentPath: 'C:\\repo',
    capabilities: ALL_CAPABILITIES,
    hasHead: true,
    toolbarBusy: false,
    svnBlockedReason: null,
    checkBlockedReason: null,
    hasHooks: false,
    hasExtensions: false,
    customCommands: [],
    ...extra,
  }
}

function handlers(): RepoHandlers {
  return {
    checkout: vi.fn(),
    checkoutRemote: vi.fn(),
    openWorktree: vi.fn(),
    runToolbar: vi.fn(),
    svnUpdate: vi.fn(),
    svnDeliver: vi.fn(),
    checkBaseline: vi.fn(),
    openHooks: vi.fn(),
    openExtensions: vi.fn(),
    runCustom: vi.fn(),
  }
}

const labels = (entries: PaletteEntry[], group?: PaletteEntry['group']) =>
  entries.filter((e) => !group || e.group === group).map((e) => e.label)

function find(entries: PaletteEntry[], label: string): PaletteEntry {
  const e = entries.find((x) => x.label === label)
  if (!e) throw new Error(`没有「${label}」，有：${labels(entries).join(', ')}`)
  return e
}

function run(e: PaletteEntry) {
  if (e.action.kind !== 'run') throw new Error(`${e.label} 不是直接执行的条目`)
  e.action.run()
}

describe('repoEntries', () => {
  const tabs = [
    { id: 't1', path: 'C:\\work\\alpha' },
    { id: 't2', path: 'C:\\work\\beta' },
  ]

  it('已开的标签各一条，当前活动的标「当前」；回车切过去', () => {
    const h = { activate: vi.fn(), open: vi.fn() }
    const entries = repoEntries(tabs, 't1', [], h)
    expect(labels(entries)).toEqual(['alpha', 'beta'])
    expect(find(entries, 'alpha').detail).toBe('当前')
    run(find(entries, 'beta'))
    expect(h.activate).toHaveBeenCalledWith('t2')
  })

  it('最近仓库：已不存在的不列；回车在新标签打开', () => {
    const h = { activate: vi.fn(), open: vi.fn() }
    const recent = [
      { path: 'D:\\gone', exists: false },
      { path: 'D:\\other', exists: true },
    ]
    const entries = repoEntries([], null, recent, h)
    expect(labels(entries)).toEqual(['other'])
    run(find(entries, 'other'))
    expect(h.open).toHaveBeenCalledWith('D:\\other')
  })

  it('最近仓库与已开标签是同一路径（大小写、斜杠不同）时不重复列', () => {
    const entries = repoEntries(tabs, 't1', [{ path: 'c:/WORK/alpha', exists: true }], {
      activate: vi.fn(),
      open: vi.fn(),
    })
    expect(labels(entries)).toEqual(['alpha', 'beta'])
  })

  it('id 互不相同', () => {
    const entries = repoEntries(tabs, 't1', [{ path: 'D:\\other', exists: true }], { activate: vi.fn(), open: vi.fn() })
    expect(new Set(entries.map((e) => e.id)).size).toBe(entries.length)
  })
})

describe('appCommandEntries', () => {
  it('打开仓库… 与 设置，各走各的', () => {
    const h = { openRepo: vi.fn(), openSettings: vi.fn() }
    const entries = appCommandEntries(h)
    expect(labels(entries)).toEqual(['打开仓库…', '设置'])
    run(find(entries, '设置'))
    expect(h.openSettings).toHaveBeenCalled()
  })
})

describe('repoScopeEntries：分支与 worktree', () => {
  const refs = [
    ref('refs/heads/main', 'branch'),
    ref('refs/heads/feat/x', 'branch'),
    ref('refs/remotes/origin/feat/x', 'remote'),
    ref('refs/remotes/origin/HEAD', 'remote'),
    ref('refs/tags/v1', 'tag'),
  ]

  it('本地分支列短名，当前分支不列；回车检出', () => {
    const h = handlers()
    const entries = repoScopeEntries(scope({ refs }), h)
    expect(labels(entries, 'branch')).toContain('feat/x')
    expect(labels(entries, 'branch')).not.toContain('main')
    run(entries.find((e) => e.group === 'branch' && e.label === 'feat/x' && e.detail !== '远程')!)
    expect(h.checkout).toHaveBeenCalledWith('feat/x')
  })

  it('远程分支标「远程」，origin/HEAD 不列；回车建本地跟踪分支', () => {
    const h = handlers()
    const entries = repoScopeEntries(scope({ refs }), h)
    const remote = entries.filter((e) => e.group === 'branch' && e.detail === '远程')
    expect(remote.map((e) => e.label)).toEqual(['origin/feat/x'])
    run(remote[0])
    expect(h.checkoutRemote).toHaveBeenCalledWith('origin/feat/x')
  })

  it('tag 不进分支组', () => {
    expect(labels(repoScopeEntries(scope({ refs }), handlers()))).not.toContain('v1')
  })

  it('不支持远程时没有远程分支', () => {
    const entries = repoScopeEntries(scope({ refs, capabilities: { ...ALL_CAPABILITIES, remotes: false } }), handlers())
    expect(entries.some((e) => e.detail === '远程')).toBe(false)
  })

  it('worktree：当前这个不列，其余以目录名列出、分支作说明；回车在新标签打开', () => {
    const h = handlers()
    const worktrees = [wt('C:\\repo', 'main', true), wt('C:\\repo-wt\\feat', 'feat/x')]
    const entries = repoScopeEntries(scope({ worktrees, currentPath: 'c:/REPO' }), h)
    expect(labels(entries, 'worktree')).toEqual(['feat'])
    expect(find(entries, 'feat').detail).toBe('feat/x')
    run(find(entries, 'feat'))
    expect(h.openWorktree).toHaveBeenCalledWith('C:\\repo-wt\\feat')
  })

  it('不支持 worktree 时没有 worktree 组', () => {
    const worktrees = [wt('C:\\repo', 'main', true), wt('C:\\other', 'x')]
    const entries = repoScopeEntries(scope({ worktrees, capabilities: { ...ALL_CAPABILITIES, worktrees: false } }), handlers())
    expect(labels(entries, 'worktree')).toEqual([])
  })
})

describe('repoScopeEntries：工具栏命令', () => {
  it('每个动作两条（普通 + Ctrl 变体），回车带对应的 ctrl', () => {
    const h = handlers()
    const entries = repoScopeEntries(scope(), h)
    for (const l of ['Fetch', 'Fetch all', 'Pull', 'Pull (rebase)', 'Push', 'Force push', 'Stash', 'Stash tracked']) {
      expect(labels(entries, 'command')).toContain(l)
    }
    run(find(entries, 'Force push'))
    expect(h.runToolbar).toHaveBeenCalledWith('push', true)
    run(find(entries, 'Fetch'))
    expect(h.runToolbar).toHaveBeenCalledWith('fetch', false)
  })

  it('工具栏执行中时全部置灰', () => {
    const entries = repoScopeEntries(scope({ toolbarBusy: true }), handlers())
    expect(find(entries, 'Fetch').disabledReason).toBe('正在执行')
    expect(find(entries, 'Stash').disabledReason).toBe('正在执行')
  })

  it('不支持远程时只剩 Stash', () => {
    const entries = repoScopeEntries(scope({ capabilities: { ...ALL_CAPABILITIES, remotes: false } }), handlers())
    expect(labels(entries, 'command')).not.toContain('Fetch')
    expect(labels(entries, 'command')).toContain('Stash')
  })
})

describe('repoScopeEntries：SVN 混合仓库', () => {
  const svn = (extra: Partial<RepoScope> = {}) =>
    scope({ capabilities: NO_GIT_ONLY_CAPABILITIES, hasHooks: true, hasExtensions: true, ...extra })

  it('有更新、交付和 SVN 菜单三项，没有 Fetch/Pull/Push', () => {
    const l = labels(repoScopeEntries(svn(), handlers()), 'command')
    for (const x of ['更新', '交付', '体检基线…', 'TortoiseSVN 钩子…', '纳入更多扩展名…']) expect(l).toContain(x)
    for (const x of ['Fetch', 'Pull', 'Push']) expect(l).not.toContain(x)
  })

  it('普通 git 仓库没有 SVN 的条目', () => {
    const l = labels(repoScopeEntries(scope({ hasHooks: true, hasExtensions: true }), handlers()), 'command')
    expect(l).not.toContain('更新')
    expect(l).not.toContain('体检基线…')
  })

  it('没传钩子 / 扩展名回调时不列这两项', () => {
    const l = labels(repoScopeEntries(svn({ hasHooks: false, hasExtensions: false }), handlers()), 'command')
    expect(l).not.toContain('TortoiseSVN 钩子…')
    expect(l).not.toContain('纳入更多扩展名…')
  })

  it('同步被拦时更新、交付、纳入更多扩展名置灰，原因即那段文字；体检基线不受影响', () => {
    const entries = repoScopeEntries(svn({ svnBlockedReason: '上次同步没收尾' }), handlers())
    expect(find(entries, '更新').disabledReason).toBe('上次同步没收尾')
    expect(find(entries, '交付').disabledReason).toBe('上次同步没收尾')
    expect(find(entries, '纳入更多扩展名…').disabledReason).toBe('上次同步没收尾')
    expect(find(entries, '体检基线…').disabledReason).toBeNull()
  })

  it('不能体检时只置灰体检基线', () => {
    const entries = repoScopeEntries(svn({ checkBlockedReason: '正在跟进' }), handlers())
    expect(find(entries, '体检基线…').disabledReason).toBe('正在跟进')
    expect(find(entries, '更新').disabledReason).toBeNull()
  })

  it('执行中时更新、交付置灰', () => {
    const entries = repoScopeEntries(svn({ toolbarBusy: true }), handlers())
    expect(find(entries, '更新').disabledReason).toBe('正在执行')
  })

  it('回车走各自的处理函数', () => {
    const h = handlers()
    const entries = repoScopeEntries(svn(), h)
    run(find(entries, '更新'))
    run(find(entries, '交付'))
    run(find(entries, '体检基线…'))
    run(find(entries, 'TortoiseSVN 钩子…'))
    run(find(entries, '纳入更多扩展名…'))
    expect(h.svnUpdate).toHaveBeenCalled()
    expect(h.svnDeliver).toHaveBeenCalled()
    expect(h.checkBaseline).toHaveBeenCalled()
    expect(h.openHooks).toHaveBeenCalled()
    expect(h.openExtensions).toHaveBeenCalled()
  })
})

describe('repoScopeEntries：自定义命令与文件历史', () => {
  it('自定义命令各一条，id 重复也各成一条、条目 id 不撞', () => {
    const h = handlers()
    const cmd = { id: 'dup', label: 'Open in editor', program: 'code', args: ['.'], cwd: '$WORKTREE' }
    const entries = repoScopeEntries(scope({ customCommands: [cmd, { ...cmd, label: 'Again' }] }), h)
    expect(labels(entries, 'command')).toEqual(expect.arrayContaining(['Open in editor', 'Again']))
    expect(new Set(entries.map((e) => e.id)).size).toBe(entries.length)
    run(find(entries, 'Again'))
    expect(h.runCustom).toHaveBeenCalledWith(1)
  })

  it('文件历史… 与 Blame… 进第二步', () => {
    const entries = repoScopeEntries(scope(), handlers())
    expect(find(entries, '文件历史…').action).toEqual({ kind: 'pick-file', tab: 'history' })
    expect(find(entries, 'Blame…').action).toEqual({ kind: 'pick-file', tab: 'blame' })
    expect(find(entries, '文件历史…').id).toBe('cmd:file-history')
  })

  it('中文名的命令都带英文关键词，能用英文搜到', () => {
    const entries = [
      ...repoScopeEntries(scope({ capabilities: NO_GIT_ONLY_CAPABILITIES, hasHooks: true, hasExtensions: true }), handlers()),
      ...appCommandEntries({ openRepo: vi.fn(), openSettings: vi.fn() }),
    ]
    const keywordsOf = (label: string) => find(entries, label).keywords ?? ''
    expect(keywordsOf('文件历史…')).toContain('history')
    expect(keywordsOf('更新')).toContain('update')
    expect(keywordsOf('交付')).toContain('deliver')
    expect(keywordsOf('体检基线…')).toContain('baseline')
    expect(keywordsOf('纳入更多扩展名…')).toContain('extension')
    expect(keywordsOf('设置')).toContain('settings')
    expect(keywordsOf('打开仓库…')).toContain('open')
  })

  it('还没有提交时两项置灰', () => {
    const entries = repoScopeEntries(scope({ hasHead: false }), handlers())
    expect(find(entries, '文件历史…').disabledReason).toBe('还没有提交')
    expect(find(entries, 'Blame…').disabledReason).toBe('还没有提交')
  })
})
