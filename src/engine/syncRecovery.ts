/**
 * 「更新」停在服务器原版上时的恢复框（2026-11-30 事故，计划 2026-11-30-sync-in-never-strand）。
 *
 * 事故里 svn update 被一个开着的文件挡住，jkk 停在 `svn/base` 上，只留了一条横幅：用户看到的是
 * 服务器原版，以为改动全丢了，在这个状态下待了 24.5 分钟。规矩是：更新结束时要么回到用户的分支，
 * 要么停在这个框里，写明改动在哪、卡在哪、下一步做什么。
 */
import type { SyncState, SyncStateUnreadable, UnfinishedSync } from './svnJournal'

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

export interface RecoveryModel {
  title: string
  /** 第一句：下一步做什么。 */
  next: string
  /** 第二句：你的改动没丢，在哪。 */
  wip: string
  /** 上次失败的原话与时间；没有记下原因（旧版本留下的记录）时为 null。 */
  lastFailure: { when: string; message: string } | null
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

export function describeRecovery(u: UnfinishedSync): RecoveryModel {
  return {
    title: '这次更新没走完，工作区停在服务器原版上',
    next: nextStep(u),
    wip: wipLine(u),
    lastFailure: u.lastError
      ? { when: clock(u.lastError.at), message: u.lastError.message }
      : null,
  }
}

/** 「放弃」按钮的文案：点名回到哪个分支。 */
export function abortLabel(u: UnfinishedSync): string {
  return u.origBranch ? `放弃这次更新，回到 ${u.origBranch}` : '放弃这次更新'
}
