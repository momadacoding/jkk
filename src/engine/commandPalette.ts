/**
 * 命令面板（Ctrl+P）的纯逻辑：条目类型、模糊匹配打分、排序、快捷键判断
 * （设计 `docs/superpowers/specs/2026-12-13-command-palette-design.md` §5.2、§5.4）。
 *
 * 不碰 React / Tauri；条目从哪来见 `paletteEntries.ts`，渲染见 `components/CommandPalette.tsx`。
 */
import type { SearchKeyEvent } from './commitSearch'
import type { FileHistoryTab } from './fileHistory'

export type PaletteGroup = 'repo' | 'branch' | 'worktree' | 'command'

export const GROUP_LABEL: Record<PaletteGroup, string> = {
  repo: '仓库',
  branch: '分支',
  worktree: 'worktree',
  command: '命令',
}

/** 同分时组的先后，也是列表里分组的显示顺序。 */
export const GROUP_ORDER: PaletteGroup[] = ['repo', 'branch', 'worktree', 'command']

export type PaletteAction =
  | { kind: 'run'; run: () => void }
  /** 「文件历史…」「Blame…」：不直接执行，进入第二步选文件。 */
  | { kind: 'pick-file'; tab: FileHistoryTab }

export interface PaletteEntry {
  /** 全局唯一，最近使用按它记。 */
  id: string
  group: PaletteGroup
  label: string
  /** 行尾的二级文字（「当前」「远程」之类）。 */
  detail?: string
  /**
   * 不显示、只参与匹配的英文别名。中文名的命令（「文件历史…」「更新」）没有它就只能打中文搜，
   * 而打开面板时多半是英文输入状态。
   */
  keywords?: string
  /** 非空时置灰：照样能搜到，回车不执行，行尾显示这段原因。 */
  disabledReason: string | null
  action: PaletteAction
}

export interface Match {
  score: number
  /** 命中字符在被匹配文字里的下标，用来高亮。按组名命中时为空。 */
  positions: number[]
}

const SEPARATORS = new Set(['/', '\\', '-', '_', '.', ' '])

/** 第 i 个字符是不是一个「词」的开头：首字符、分隔符之后、小写后面的大写（驼峰）。 */
function isWordStart(text: string, i: number): boolean {
  if (i === 0) return true
  const prev = text[i - 1]
  if (SEPARATORS.has(prev)) return true
  const cur = text[i]
  return cur !== cur.toLowerCase() && prev === prev.toLowerCase() && prev !== prev.toUpperCase()
}

/**
 * 子序列匹配：query 的字符按顺序出现在 text 里即命中，大小写不敏感，查询里的空白忽略。
 *
 * 打分：每个命中 +1，紧跟上一个命中再 +5，命中词开头再 +8，第一个命中越靠后扣得越多（×0.1）。
 * 贪心取最左的命中位置：不保证最优对齐，但够快——第二步要对 20 万条路径逐键筛。
 */
export function fuzzyMatch(query: string, text: string): Match | null {
  const q = query.replace(/\s+/g, '').toLowerCase()
  if (q === '') return { score: 0, positions: [] }
  return matchLower(q, text, text.toLowerCase())
}

function matchLower(q: string, text: string, lower: string): Match | null {
  const positions: number[] = []
  let score = 0
  let from = 0
  for (const ch of q) {
    const i = lower.indexOf(ch, from)
    if (i < 0) return null
    score += 1
    if (positions.length > 0 && positions[positions.length - 1] === i - 1) score += 5
    if (isWordStart(text, i)) score += 8
    positions.push(i)
    from = i + 1
  }
  return { score: score - positions[0] * 0.1, positions }
}

/** 按关键词命中比按 label 命中低这么多分：真正显示出来的字优先。 */
const KEYWORD_MATCH_PENALTY = 5
/** 按组名命中（「分支 log」）比按 label 命中低这么多分：真正写在 label 里的优先。 */
const GROUP_MATCH_PENALTY = 10

export interface RankOptions {
  /** 空查询时每组最多列几条。 */
  perGroupWhenEmpty?: number
  /** 整体最多返回几条。 */
  limit?: number
}

export interface RankedEntry {
  entry: PaletteEntry
  /** 空查询时为 null。 */
  match: Match | null
}

/**
 * 排序：分数高的在前；同分时本次运行里最近用过的在前；再按 `GROUP_ORDER`；再按传入顺序。
 * 先对 label 匹配，不中再对英文关键词匹配，再不中对「组名 label」匹配（后两种扣分、不高亮），
 * 这样输入组名能把结果缩到那一组。
 */
export function rankEntries(
  entries: readonly PaletteEntry[],
  query: string,
  recent: readonly string[],
  opts: RankOptions = {},
): RankedEntry[] {
  const limit = opts.limit ?? 50
  const perGroup = opts.perGroupWhenEmpty ?? 5
  const recentRank = new Map(recent.map((id, i) => [id, i]))
  const rankOf = (e: PaletteEntry) => recentRank.get(e.id) ?? Number.POSITIVE_INFINITY
  const empty = query.trim() === ''

  const scored: { entry: PaletteEntry; match: Match | null; score: number; index: number }[] = []
  entries.forEach((entry, index) => {
    if (empty) {
      scored.push({ entry, match: null, score: 0, index })
      return
    }
    const direct = fuzzyMatch(query, entry.label)
    if (direct) {
      scored.push({ entry, match: direct, score: direct.score, index })
      return
    }
    const viaKeyword = entry.keywords ? fuzzyMatch(query, entry.keywords) : null
    if (viaKeyword) {
      const match = { score: viaKeyword.score - KEYWORD_MATCH_PENALTY, positions: [] }
      scored.push({ entry, match, score: match.score, index })
      return
    }
    const viaGroup = fuzzyMatch(query, `${GROUP_LABEL[entry.group]} ${entry.label}`)
    if (viaGroup) {
      const match = { score: viaGroup.score - GROUP_MATCH_PENALTY, positions: [] }
      scored.push({ entry, match, score: match.score, index })
    }
  })

  scored.sort(
    (a, b) =>
      b.score - a.score ||
      rankOf(a.entry) - rankOf(b.entry) ||
      GROUP_ORDER.indexOf(a.entry.group) - GROUP_ORDER.indexOf(b.entry.group) ||
      a.index - b.index,
  )

  let picked = scored
  if (empty) {
    const perGroupCount = new Map<PaletteGroup, number>()
    picked = scored.filter((s) => {
      const n = perGroupCount.get(s.entry.group) ?? 0
      perGroupCount.set(s.entry.group, n + 1)
      return n < perGroup
    })
  }
  return picked.slice(0, limit).map(({ entry, match }) => ({ entry, match }))
}

export interface RankedFile {
  path: string
  match: Match
}

/** 命中落在文件名（最后一个 `/` 之后）里的每个字符额外加的分。 */
const BASENAME_BONUS = 3

/** 第二步选文件：对整个路径做子序列匹配，命中落在文件名部分的额外加分。 */
export function rankFiles(paths: readonly string[], query: string, limit: number): RankedFile[] {
  const q = query.replace(/\s+/g, '').toLowerCase()
  const hits: RankedFile[] = []
  for (const path of paths) {
    if (q === '') {
      if (hits.length < limit) hits.push({ path, match: { score: 0, positions: [] } })
      continue
    }
    const m = matchLower(q, path, path.toLowerCase())
    if (!m) continue
    const base = path.lastIndexOf('/') + 1
    const bonus = m.positions.filter((i) => i >= base).length * BASENAME_BONUS
    hits.push({ path, match: { score: m.score + bonus, positions: m.positions } })
  }
  // 同分时短的在前：文件名就是查询词的那个通常是要找的
  hits.sort((a, b) => b.match.score - a.match.score || a.path.length - b.path.length)
  return hits.slice(0, limit)
}

/** 把用过的条目挪到最前，去重，最多留 `max` 条。只在本次运行内有效，不落盘。 */
export function touchRecent(recent: readonly string[], id: string, max = 20): string[] {
  return [id, ...recent.filter((x) => x !== id)].slice(0, max)
}

/**
 * 是不是「打开命令面板」：Ctrl+P（macOS Cmd+P）。规则同 `windowSearchKey`：
 * 组词时不算；带 Shift / Alt 的留给以后；俄文等布局下 key 是本地字母，才退回看物理键位，
 * AZERTY 之类的拉丁布局上 KeyP 那个键可能是别的字母，不能一律看 code。
 */
export function paletteKey(e: SearchKeyEvent): boolean {
  if (e.isComposing) return false
  if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey) return false
  if (e.key.toLowerCase() === 'p') return true
  return e.code === 'KeyP' && !/^[\x20-\x7e]$/.test(e.key)
}
