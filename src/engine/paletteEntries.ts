/**
 * 命令面板的条目从哪来、回车做什么（设计 `docs/superpowers/specs/2026-12-13-command-palette-design.md` §5.1）。
 *
 * 只造条目，不执行：每条的 `run` 调用的都是调用方传进来的原入口处理函数，
 * 面板本身不知道什么是检出、什么是 fetch。按 `Capabilities` 裁剪，规则与工具栏 / 侧边栏一致。
 */
import type { Capabilities } from './capabilities'
import type { PaletteEntry } from './commandPalette'
import type { CustomCommand } from './customCommands'
import { basename, samePath } from './path'
import type { RecentRepo, RepoTabInfo } from './session'
import {
  planToolbarAction,
  showsSvnDeliver,
  showsSvnUpdate,
  visibleToolbarActions,
  type ToolbarAction,
} from './toolbarActions'
import type { FileHistoryTab } from './fileHistory'
import type { RefPointer, TreeListing, Worktree } from './types'

const BUSY = '正在执行'
const NO_COMMIT = '还没有提交'

const run = (fn: () => void) => ({ kind: 'run' as const, run: fn })

/** 已开的标签与最近打开过的仓库。最近列表里与已开标签是同一路径的不再列（Windows 路径大小写、斜杠不敏感）。 */
export function repoEntries(
  tabs: readonly RepoTabInfo[],
  activeId: string | null,
  recent: readonly RecentRepo[],
  h: { activate: (id: string) => void; open: (path: string) => void },
): PaletteEntry[] {
  const open: PaletteEntry[] = tabs.map((t) => ({
    id: `repo:${t.path}`,
    group: 'repo',
    label: basename(t.path),
    detail: t.id === activeId ? '当前' : '已打开',
    disabledReason: null,
    action: run(() => h.activate(t.id)),
  }))
  const recents: PaletteEntry[] = recent
    .filter((r) => r.exists && !tabs.some((t) => samePath(t.path, r.path)))
    .map((r) => ({
      id: `repo:${r.path}`,
      group: 'repo',
      label: basename(r.path),
      detail: '最近',
      disabledReason: null,
      action: run(() => h.open(r.path)),
    }))
  return [...open, ...recents]
}

export function appCommandEntries(h: { openRepo: () => void; openSettings: () => void }): PaletteEntry[] {
  return [
    { id: 'cmd:open-repo', group: 'command', label: '打开仓库…', keywords: 'open repository', disabledReason: null, action: run(h.openRepo) },
    { id: 'cmd:settings', group: 'command', label: '设置', keywords: 'settings preferences', disabledReason: null, action: run(h.openSettings) },
  ]
}

/** 当前活动仓库标签提供的状态。 */
export interface RepoScope {
  refs: readonly RefPointer[]
  /** 当前分支名（短名）。 */
  head: string
  worktrees: readonly Worktree[]
  /** 当前标签打开的 worktree 路径。 */
  currentPath: string
  capabilities: Capabilities
  /** 仓库有没有提交；没有时文件历史 / Blame 置灰。 */
  hasHead: boolean
  /** 工具栏有动作在跑（含 SVN 更新 / 交付）。 */
  toolbarBusy: boolean
  /** 非空时更新 / 交付 / 纳入更多扩展名置灰（`svnSyncBlockedReason`）。 */
  svnBlockedReason: string | null
  /** 非空时体检基线置灰（`manualCheckBlockedReason`）。 */
  checkBlockedReason: string | null
  /** 工具栏有「TortoiseSVN 钩子…」。 */
  hasHooks: boolean
  /** 工具栏有「纳入更多扩展名…」。 */
  hasExtensions: boolean
  customCommands: readonly CustomCommand[]
}

/** 各条目回车时调用的原入口。 */
export interface RepoHandlers {
  /** 本地分支短名。 */
  checkout: (name: string) => void
  /** 远程分支短名（`origin/feat/x`），建本地跟踪分支。 */
  checkoutRemote: (shortName: string) => void
  openWorktree: (path: string) => void
  runToolbar: (action: ToolbarAction, ctrl: boolean) => void
  svnUpdate: () => void
  svnDeliver: () => void
  checkBaseline: () => void
  openHooks: () => void
  openExtensions: () => void
  /** 自定义命令在列表里的下标：id 允许重复，按 id 找会总跑第一条。 */
  runCustom: (index: number) => void
}

const LOCAL_PREFIX = 'refs/heads/'
const REMOTE_PREFIX = 'refs/remotes/'

export function repoScopeEntries(s: RepoScope, h: RepoHandlers): PaletteEntry[] {
  const out: PaletteEntry[] = []

  for (const r of s.refs) {
    if (r.kind !== 'branch' || !r.name.startsWith(LOCAL_PREFIX)) continue
    const name = r.name.slice(LOCAL_PREFIX.length)
    if (name === s.head) continue
    out.push({ id: `branch:${name}`, group: 'branch', label: name, disabledReason: null, action: run(() => h.checkout(name)) })
  }

  if (s.capabilities.remotes) {
    for (const r of s.refs) {
      if (r.kind !== 'remote' || !r.name.startsWith(REMOTE_PREFIX)) continue
      const name = r.name.slice(REMOTE_PREFIX.length)
      // `origin/HEAD` 是指向默认分支的符号引用，「检出为本地分支」会建出一条叫 HEAD 的分支
      if (name.endsWith('/HEAD')) continue
      out.push({
        id: `remote:${name}`,
        group: 'branch',
        label: name,
        detail: '远程',
        disabledReason: null,
        action: run(() => h.checkoutRemote(name)),
      })
    }
  }

  if (s.capabilities.worktrees) {
    for (const w of s.worktrees) {
      if (samePath(w.path, s.currentPath)) continue
      out.push({
        id: `worktree:${w.path}`,
        group: 'worktree',
        label: basename(w.path),
        detail: w.branch,
        disabledReason: null,
        action: run(() => h.openWorktree(w.path)),
      })
    }
  }

  if (showsSvnUpdate(s.capabilities)) {
    const syncReason = s.toolbarBusy ? BUSY : s.svnBlockedReason
    out.push({ id: 'cmd:svn-update', group: 'command', label: '更新', keywords: 'svn update', disabledReason: syncReason, action: run(h.svnUpdate) })
  }
  if (showsSvnDeliver(s.capabilities)) {
    const syncReason = s.toolbarBusy ? BUSY : s.svnBlockedReason
    out.push({ id: 'cmd:svn-deliver', group: 'command', label: '交付', keywords: 'svn deliver commit', disabledReason: syncReason, action: run(h.svnDeliver) })
  }
  if (showsSvnUpdate(s.capabilities)) {
    out.push({
      id: 'cmd:svn-check',
      group: 'command',
      label: '体检基线…',
      keywords: 'svn check baseline',
      disabledReason: s.checkBlockedReason,
      action: run(h.checkBaseline),
    })
    if (s.hasHooks) {
      out.push({ id: 'cmd:svn-hooks', group: 'command', label: 'TortoiseSVN 钩子…', keywords: 'hooks', disabledReason: null, action: run(h.openHooks) })
    }
    if (s.hasExtensions) {
      out.push({
        id: 'cmd:svn-extensions',
        group: 'command',
        label: '纳入更多扩展名…',
        keywords: 'svn extensions',
        disabledReason: s.svnBlockedReason,
        action: run(h.openExtensions),
      })
    }
  }

  for (const action of visibleToolbarActions(s.capabilities)) {
    for (const ctrl of [false, true]) {
      const plan = planToolbarAction(action, ctrl, s.head)
      out.push({
        id: `cmd:${action}${ctrl ? ':variant' : ''}`,
        group: 'command',
        label: plan.label,
        disabledReason: s.toolbarBusy ? BUSY : null,
        action: run(() => h.runToolbar(action, ctrl)),
      })
    }
  }

  s.customCommands.forEach((c, i) => {
    out.push({
      id: `custom:${i}:${c.id}`,
      group: 'command',
      label: c.label,
      detail: '自定义命令',
      disabledReason: null,
      action: run(() => h.runCustom(i)),
    })
  })

  const noCommit = s.hasHead ? null : NO_COMMIT
  out.push(
    { id: 'cmd:file-history', group: 'command', label: '文件历史…', keywords: 'file history log', disabledReason: noCommit, action: { kind: 'pick-file', tab: 'history' } },
    { id: 'cmd:blame', group: 'command', label: 'Blame…', keywords: 'annotate', disabledReason: noCommit, action: { kind: 'pick-file', tab: 'blame' } },
  )
  return out
}

/**
 * 当前活动的仓库标签交给命令面板的东西。三个函数都在调用时按标签的最新状态现算，
 * 所以 App 拿着同一个对象，面板每次打开看到的都是新的分支和执行中状态。
 */
export interface RepoPaletteProvider {
  /** 分支 / worktree / 命令（含「文件历史…」「Blame…」）。 */
  entries: () => PaletteEntry[]
  /** 第二步的文件列表（`list_head_files`）。 */
  listFiles: () => Promise<TreeListing>
  /** 第二步选中了文件：打开文件历史视图的对应页签。 */
  openFile: (path: string, tab: FileHistoryTab) => void
}
