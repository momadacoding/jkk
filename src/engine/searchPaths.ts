import type { CommitNode } from './types'

/**
 * 提交图按改动路径搜索：哪些行的路径还要读、怎么分批、搜索栏上怎么说
 * （设计 `docs/superpowers/specs/2026-11-30-graph-search-by-path-design.md` §4.2–4.4）。
 *
 * 纯函数，不碰 Tauri；取数与状态在 `store/searchPathsStore.ts`。
 */

/** 每次交给 `read_commit_paths` 的 oid 数。 */
export const GIT_PATH_BATCH = 200
/** 每次交给 `svn_fetch_log_paths` 的 revision 数，与后端一条 `svn log -c` 的上限一致。 */
export const SVN_PATH_BATCH = 100

/**
 * 图上 git 行、以及 SVN 节点收着的已交付提交里，还没有路径、也还没试过的 oid。按行序、去重。
 * 试过（不管成没成）的不再给：失败的那批在本次会话里不反复重试。
 */
export function missingGitOids(
  commits: readonly CommitNode[],
  known: ReadonlyMap<string, unknown>,
  attempted: ReadonlySet<string>,
): string[] {
  const out: string[] = []
  const seen = new Set<string>()
  const add = (id: string) => {
    if (known.has(id) || attempted.has(id) || seen.has(id)) return
    seen.add(id)
    out.push(id)
  }
  for (const c of commits) {
    if (c.vcs !== 'svn') add(c.id)
    for (const f of c.deliveredFrom ?? []) add(f.id)
  }
  return out
}

/** 图上 SVN 节点里还没有路径、也还没试过的 revision。按行序（新的在前）、去重。 */
export function missingSvnRevs(
  commits: readonly CommitNode[],
  known: ReadonlyMap<number, unknown>,
  attempted: ReadonlySet<number>,
): number[] {
  const out: number[] = []
  const seen = new Set<number>()
  for (const c of commits) {
    const r = c.vcs === 'svn' ? c.svnRev : undefined
    if (r === undefined || known.has(r) || attempted.has(r) || seen.has(r)) continue
    seen.add(r)
    out.push(r)
  }
  return out
}

/** 按 `size` 切成几批；`size` 小于 1 时当 1。 */
export function chunk<T>(items: readonly T[], size: number): T[][] {
  const n = Math.max(1, Math.floor(size))
  const out: T[][] = []
  for (let i = 0; i < items.length; i += n) out.push(items.slice(i, i + n))
  return out
}

/** 搜索栏计数旁的一行状态。 */
export interface SearchPathStatus {
  /** 正在读本地 git 提交的路径。 */
  loadingGit: boolean
  /** 正在从服务器补的 SVN revision 数，0 表示没在补。 */
  svnFetching: number
  /** 读 git 路径失败的说明。 */
  gitError: string | null
  /** 从服务器补 SVN 路径失败的说明。 */
  svnError: string | null
  /** 只存了部分文件的提交数。 */
  truncated: number
}

export const IDLE_SEARCH_PATHS: SearchPathStatus = {
  loadingGit: false,
  svnFetching: 0,
  gitError: null,
  svnError: null,
  truncated: 0,
}

/** svn 报「连不上」的错误码：连接被拒、解析不了主机、超时、file:// 打不开。 */
const SVN_OFFLINE = /\bE(170013|175002|670002|731001|731004|120108|120171|170000)\b/
/** svn 报账号被拒的错误码：没登录成功，或没有权限。 */
const SVN_FORBIDDEN = /\bE(170001|215004|175013|220001)\b/
const MAX_ERROR_CHARS = 80

/**
 * 读路径失败时搜索栏上的一句话。svn 原文可能好几行、带完整 URL，整段塞进一行状态里没法看；
 * 完整的错误由调用方另记到 console。
 */
export function shortPathError(err: unknown): string {
  let msg: string
  if (err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string') {
    msg = (err as { message: string }).message
  } else {
    msg = String(err)
  }
  // 账号被拒时 svn 也会先报一行「连不上」，所以先认它
  if (SVN_FORBIDDEN.test(msg)) return 'SVN 账号没登录成功，或没有读权限'
  if (SVN_OFFLINE.test(msg)) return '连不上 SVN 服务器'
  const first = msg.split(/\r?\n/).map((l) => l.trim()).find((l) => l.length > 0) ?? msg
  return first.length > MAX_ERROR_CHARS ? `${first.slice(0, MAX_ERROR_CHARS)}…` : first
}

/** 没什么要说的时候是 null。失败只写一行，不弹框：文本照样能搜。 */
export function searchPathNote(s: SearchPathStatus): string | null {
  const parts: string[] = []
  if (s.loadingGit) parts.push('正在读取改动文件…')
  if (s.svnFetching > 0) parts.push(`正在从服务器补 ${s.svnFetching} 个 SVN 提交的改动文件…`)
  if (s.gitError) parts.push(`本地提交的改动文件没读到（${s.gitError}）`)
  if (s.svnError) parts.push(`SVN 提交的改动文件没补到（${s.svnError}）`)
  if (s.truncated > 0) parts.push(`${s.truncated} 个提交只存了部分文件`)
  return parts.length > 0 ? parts.join('；') : null
}
