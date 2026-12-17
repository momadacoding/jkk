/**
 * 后台自动 Fetch 的前端部分：标签上的 ↓N 与悬停说明（纯逻辑）。
 *
 * 该不该 fetch 由后端决定（`engine/auto_fetch.rs`），前端每个标签每 [`AUTO_FETCH_TICK_MS`] 问一次。
 */
import type { UpstreamInfo } from './types'

/** 每个标签多久问一次后端。到期判断在后端，这里只是问的频率。 */
export const AUTO_FETCH_TICK_MS = 60_000

/**
 * 后端答 `busy`（别的仓库正在自动 Fetch，一次只跑一个）时多久再问。比 [`AUTO_FETCH_TICK_MS`] 短：
 * 恢复会话时一排标签同一秒来问，都等满一分钟的话第 10 个标签要等 10 分钟。
 */
export const AUTO_FETCH_BUSY_RETRY_MS = 5_000

/** 后端 `auto_fetch` 这一次做了什么，见 `auto_fetch.rs` 的 `Outcome`。 */
export type AutoFetchOutcome =
  | 'fetched'
  | 'failed'
  | 'off'
  | 'noRemote'
  | 'localRefspec'
  | 'notDue'
  | 'busy'
  | 'yielded'

export interface AutoFetchStatus {
  outcome: AutoFetchOutcome
  /** 本次运行里最近一次自动 Fetch 成功的时刻（Unix 毫秒）。 */
  lastSuccess: number | null
  /** 最近一次自动 Fetch 失败的原因；之后成功过就是 null。 */
  lastError: string | null
}

/** 标签栏要知道的、每个仓库的状态。由 RepoTab 报给 App。 */
export interface TabStatus {
  upstream: UpstreamInfo | null
  autoFetch: AutoFetchStatus | null
}

/** 超过这个数只显示 `99+`：标签上放不下，悬停能看到精确数字。 */
const BADGE_MAX = 99

/** 悬停里错误原因最多显示这么多字。git 的报错可能是一大段。 */
const ERROR_MAX = 160

/**
 * 当前分支落后上游时，标签上显示的 `↓N`；不落后、没有上游、还没读到时为 `null`。
 * 只看当前分支：别的远程分支有新提交不算（那些不需要用户 pull）。
 */
export function incomingBadge(upstream: UpstreamInfo | null | undefined): string | null {
  if (!upstream?.upstream || upstream.behind <= 0) return null
  return upstream.behind > BADGE_MAX ? `↓${BADGE_MAX}+` : `↓${upstream.behind}`
}

function clock(ms: number): string {
  const d = new Date(ms)
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

/** 错误原因的第一行非空文字，过长截断。 */
function firstLine(message: string): string {
  const line = message.split('\n').map((l) => l.trim()).find((l) => l !== '') ?? ''
  return line.length > ERROR_MAX ? `${line.slice(0, ERROR_MAX)}…` : line
}

/**
 * 标签的悬停说明：第一行是仓库路径（原来的 title），下面按需加落后数与上次自动 Fetch 的结果。
 * 失败时只给原因不给上次成功的时刻：失败之后那个时刻已经过时，放在一起反而让人以为是新的。
 */
export function tabTooltip(path: string, status: TabStatus | undefined): string {
  const lines = [path]
  const upstream = status?.upstream
  if (upstream?.upstream && upstream.behind > 0) {
    lines.push(`${upstream.branch} 落后 ${upstream.upstream} ${upstream.behind} 个提交`)
  }
  const auto = status?.autoFetch
  if (auto && auto.outcome !== 'off') {
    if (auto.outcome === 'localRefspec') lines.push('没有自动 Fetch：这个远程的 fetch 配置会直接改本地分支或 tag')
    else if (auto.lastError) lines.push(`自动 Fetch 失败：${firstLine(auto.lastError)}`)
    else if (auto.lastSuccess !== null) lines.push(`上次自动 Fetch：${clock(auto.lastSuccess)}`)
  }
  return lines.join('\n')
}

/**
 * 两份状态在标签上看起来是不是一样（↓N 与悬停说明都相同）。App 据此跳过没必要的更新：每次刷新、每次问后端
 * 拿到的都是新对象，按引用比几乎总是「变了」，所有标签（含没显示的大图）就每次都跟着重画。
 */
export function sameOnTab(a: TabStatus | undefined, b: TabStatus): boolean {
  return a !== undefined && incomingBadge(a.upstream) === incomingBadge(b.upstream) && tabTooltip('', a) === tabTooltip('', b)
}

/** 后端两次答的内容是不是一样。 */
export function sameAutoFetch(a: AutoFetchStatus | null, b: AutoFetchStatus): boolean {
  return a !== null && a.outcome === b.outcome && a.lastSuccess === b.lastSuccess && a.lastError === b.lastError
}
