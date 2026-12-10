/**
 * 「更新」停在服务器原版上时的恢复框（2026-11-30 事故，计划 2026-11-30-sync-in-never-strand）。
 *
 * 事故里 svn update 被一个开着的文件挡住，jkk 停在 `svn/base` 上，只留了一条横幅：用户看到的是
 * 服务器原版，以为改动全丢了，在这个状态下待了 24.5 分钟。规矩是：更新结束时要么回到用户的分支，
 * 要么停在这个框里，写明改动在哪、卡在哪、下一步做什么。
 */
import type { SyncState, SyncStateUnreadable, UnfinishedSync } from './svnJournal'
import { kindOf, treeNote, type SvnConflict } from './svnConflicts'
import { toErrorCode, toErrorMessage } from './errors'

/** 停在冲突上时后端记下的错误码（`svn_sync_in::on_update_conflict`）。 */
const UPDATE_CONFLICT = 'sync_in_update_conflict'

/**
 * 恢复框读到的冲突：数组是读到了（工作副本里所有冲突，未筛）；`'failed'` 是读失败；
 * `null` / 不传是还没读到。
 */
export type RecoveryConflicts = SvnConflict[] | 'failed' | null

/**
 * 要不要弹恢复框：有一条「更新」的记录，且工作区此刻在 `svn/base` 上（后端读的是真实的 HEAD）。
 *
 * 按 HEAD 判断，不按阶段：`stashing`、以及 `stashed` 里还没切走的那一段，HEAD 都还在用户的分支上；
 * rebase 冲突时要去改冲突文件，不能被框挡住（那时 HEAD 不在 `svn/base`）。手动跟进从不切到基线。
 */
export function needsRecovery(s: SyncState | SyncStateUnreadable | null | undefined): boolean {
  if (!s || 'readError' in s || !s.unfinished) return false
  return s.unfinished.flow === 'sync_in' && s.unfinished.wip?.onBaseline === true
}

/** 这次停住是因为 svn update 的冲突：恢复框要列出它们，详情默认折叠。 */
export function stoppedOnConflicts(u: UnfinishedSync): boolean {
  return u.lastError?.code === UPDATE_CONFLICT
}

export interface RecoveryConflictRow {
  path: string
  /** 树冲突是两边各做了什么（`treeNote`），其余是冲突种类。 */
  note: string
}

/**
 * 三层（设计 2026-12-05 §5.4）：要做什么（`next` + `conflicts`）、改动在哪（`wip`）、详情（`lastFailure`）。
 */
export interface RecoveryModel {
  title: string
  /** 第一句：下一步做什么。 */
  next: string
  /**
   * 要在 TortoiseSVN 里处理的冲突，只列卡住更新的（jkk 里能解决的等更新走完照常弹列表）。
   * 还没读到、读失败时为 null；读到了但一处都没有是空数组。
   */
  conflicts: RecoveryConflictRow[] | null
  /** 第二句：你的改动没丢，在哪。 */
  wip: string
  /**
   * 上次失败的原话与时间；没有记下原因（旧版本留下的记录）时为 null。`open`：默认展开。
   * 只有冲突停住、而且冲突已经列在上面时折叠——原文是同一件事的长版本；其余原因（比如被占用的文件）
   * 原文就是下一步要看的东西。
   */
  lastFailure: { when: string; message: string; open: boolean } | null
}

/** `at` 是 Unix 秒。只给时分：这个框只会在当天的失败之后出现，日期是噪音。 */
function clock(at: number): string {
  const d = new Date(at * 1000)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`
}

function nextStep(u: UnfinishedSync): string {
  const code = u.lastError?.code
  if (code === 'sync_in_files_in_use') {
    return '关掉下面列出的文件（或关掉打开它们的程序），再点「继续」把这次更新跑完。'
  }
  if (code === 'sync_in_update_conflict') {
    return '先在 TortoiseSVN 里解决（Resolve）下面列出的冲突，再点「继续」。'
  }
  if (u.lastError) return '按下面上次失败的说明处理好，再点「继续」把这次更新跑完。'
  return '点「继续」把这次更新跑完。'
}

function wipLine(u: UnfinishedSync): string {
  // 分支名是英文，前后与中文之间空一格；没有分支名时「你的分支上」中间不空
  const on = u.origBranch ? `分支 ${u.origBranch} 上` : '你的分支上'
  const parts: string[] = []
  const commits = u.wip?.commits
  parts.push(
    commits === undefined
      ? `提交都在${on}`
      : commits === 0
        ? `${on}没有新提交`
        : `${commits} 个提交在${on}`,
  )
  const files = u.wip?.stashFiles
  if (files !== undefined && files > 0) parts.push(`${files} 个没提交的文件在 stash 里`)
  return (
    `你的改动没丢：${parts.join('，')}。` +
    '现在工作区是服务器原版，不是你的分支，别在这里改文件。'
  )
}

function stopping(cs: SvnConflict[]): SvnConflict[] {
  return cs.filter((c) => c.stopsUpdate)
}

/**
 * `read` 不论停住的原因都要传：上次「继续」可能因为别的原因（比如停住期间文件被改）失败，记录里的错误码
 * 跟着变了，冲突却还在、照样卡住更新（2026-12-06 真实窗口验证）。
 */
export function describeRecovery(u: UnfinishedSync, read: RecoveryConflicts = null): RecoveryModel {
  const onConflicts = stoppedOnConflicts(u)
  const listed = Array.isArray(read) ? stopping(read) : null
  const next = !onConflicts
    ? listed && listed.length > 0
      ? `${nextStep(u)}下面 ${listed.length} 处冲突也要先在 TortoiseSVN 里处理。`
      : nextStep(u)
    : read === 'failed'
      ? '先在 TortoiseSVN 里解决（Resolve）冲突，再点「继续」。哪些冲突写在下面「详情」的原话里。'
      : listed === null
        ? nextStep(u)
        : listed.length === 0
          ? '冲突都处理好了，点「继续」把这次更新跑完。'
          : `先在 TortoiseSVN 里处理下面 ${listed.length} 处冲突，处理好之后点「继续」。`
  return {
    title: '这次更新没走完，工作区停在服务器原版上',
    next,
    conflicts: listed?.map((c) => ({ path: c.path, note: treeNote(c) ?? kindOf(c) })) ?? null,
    wip: wipLine(u),
    lastFailure: u.lastError
      ? {
          when: clock(u.lastError.at),
          message: u.lastError.message,
          // 还没读到时也折叠：清单马上就到，先展开再收起会闪
          open: !onConflicts || read === 'failed',
        }
      : null,
  }
}

/**
 * 「继续」失败时框里那一行。又是同样的冲突：不贴整段原文（冲突已经列在上面、刚重读过），只说还有几处
 * （设计 §5.4）。冲突读不到、或读到 0 处（原文说的可能是别的），原文照旧。
 */
export function continueFailure(err: unknown, read: RecoveryConflicts): string {
  if (toErrorCode(err) === UPDATE_CONFLICT && Array.isArray(read)) {
    const n = stopping(read).length
    if (n > 0) return `还有 ${n} 处冲突没处理。`
  }
  return toErrorMessage(err)
}

/** 停住期间被别的程序改过的 git 管的文件（设计 2026-12-05 §5.5）。 */
export interface StrandedEdits {
  files: string[]
  /** 第一次发现的时刻（毫秒）。清单变长不重置：要说的是「从什么时候起有人在改」。 */
  since: number
}

/**
 * 又查了一次之后的状态。清单空了（Revert 了、程序停了）就收起；不空时沿用第一次发现的时刻。
 */
export function nextStrandedEdits(
  prev: StrandedEdits | null,
  files: string[],
  now: number,
): StrandedEdits | null {
  if (files.length === 0) return null
  return { files, since: prev?.since ?? now }
}

const MAX_EDITED_LISTED = 20

function clockSeconds(ms: number): string {
  const d = new Date(ms)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
}

/** 恢复框里那段红字：什么时候起、哪些文件、先做什么。具体怎么还原由「继续」被拦时的说明给。 */
export function describeStrandedEdits(e: StrandedEdits): string {
  const shown = e.files.slice(0, MAX_EDITED_LISTED).map((f) => `· ${f}`)
  if (e.files.length > MAX_EDITED_LISTED) shown.push(`…还有 ${e.files.length - MAX_EDITED_LISTED} 个`)
  return (
    // 时刻是 jkk 发现的时刻（`Date.now()`），不是文件被改的时刻：重启 jkk 之后可能晚很多（独立 review L4）
    `jkk 在 ${clockSeconds(e.since)} 发现有程序改了下面这些 git 管的文件。工作区现在是服务器原版，不该有人改它们；` +
    '先让那个程序停下（后台的 Claude、Codex、代码生成工具等），否则点「继续」会被拦下：\n' +
    shown.join('\n')
  )
}

/** 「放弃」按钮的文案：点名回到哪个分支。 */
export function abortLabel(u: UnfinishedSync): string {
  return u.origBranch ? `放弃这次更新，回到 ${u.origBranch}` : '放弃这次更新'
}
