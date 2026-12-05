/**
 * SVN 冲突列表的纯逻辑（设计 2026-11-28-update-conflict-resolve-in-jkk §3.2）。
 *
 * 后端给的是工作副本里所有的 SVN 冲突（`svn_update_conflicts`）；这里决定怎么分组、每一行给哪些按钮、
 * 点「用我的」「用服务器的」之前怎么提醒。不依赖 React，也不依赖 Tauri。
 */
import { toErrorCode } from './errors'

/** 树冲突两边各做了什么，与 Rust 侧 `svn_xml::TreeConflictDetail` 一一对应，属性是 svn 的原样。 */
export interface TreeConflictDetail {
  /** `update`、`switch`、`merge`。 */
  operation: string
  /** 服务器那边：`edit`、`add`、`delete`、`replace`。 */
  action: string
  /** 本地这边：`edit`、`delete`、`missing`、`unversioned`、`obstruction`、`add`、`replace`、`moved-away`…… */
  reason: string
  /** `file`、`dir`。 */
  kind: string
}

/** 一处 SVN 冲突，与 Rust 侧 `svn_conflict::SvnConflict` 一一对应。 */
export interface SvnConflict {
  /** 相对工作副本根，正斜杠。 */
  path: string
  text: boolean
  props: boolean
  tree: boolean
  dir: boolean
  gitManaged: boolean
  /** jkk 能在列表里解决：不是树冲突、不是目录、不是 git 管的文件。 */
  resolvable: boolean
  /** 卡住更新：git 管的文件，或碰到白名单的树冲突、目录冲突（设计 2026-12-05 §5.1）。 */
  stopsUpdate: boolean
  /** 能交给外部合并工具：有内容冲突、不是二进制。 */
  mergeable: boolean
  /** 树冲突两边各做了什么；不是树冲突、或 svn 给不出时为 null。 */
  treeDetail: TreeConflictDetail | null
}

/** 与 Rust 侧 `ResolveChoice` 一一对应。 */
export type ResolveChoice = 'mine' | 'theirs' | 'merged'

/** 一行上的按钮。`merge` 打开外部合并工具，其余三种直接发 `svn_resolve_conflict`。 */
export type ConflictAction = 'mine' | 'theirs' | 'merge' | 'merged'

export interface ConflictRow {
  path: string
  /** 「内容冲突」「属性冲突」「内容和属性都冲突」「树冲突」…… */
  kind: string
  actions: ConflictAction[]
  /** 树冲突：两边各做了什么、在 TortoiseSVN 里怎么选。其余为 null。 */
  note: string | null
}

export interface ConflictListModel {
  title: string
  intro: string
  /** jkk 里能解决的。 */
  rows: ConflictRow[]
  /** 要去 TortoiseSVN 的。不给按钮。 */
  refused: ConflictRow[]
  refusedNote: string
  /** 一个冲突都不剩了。 */
  done: boolean
  notes: string[]
}

/**
 * 这些错误码说的是「工作副本里有 SVN 冲突没解决」：报错之外再弹一次冲突列表（设计 §3.2）。
 * `sync_in_update_conflict` 是更新因为不能放行的冲突整次回退了：列表把要去 TortoiseSVN 的和能在这里解决的分开给人看。
 */
export const CONFLICT_LIST_CODES: ReadonlySet<string> = new Set([
  'sync_in_update_conflict',
  'sync_in_svn_conflicted',
  'svn_preflight_conflicted',
  'sync_out_svn_conflicted',
  // 交付提交之后 D6 对白名单 update 撞上冲突：其中 git 不管的文件同样能在列表里解决（独立 review）
  'sync_out_update_conflict',
])

/**
 * 更新（或横幅上的继续 / 放弃）走到这个结局之后要不要查一次冲突列表。停在 git 冲突上（rebase、放回改动）
 * 时不查：流程还没走完，用户正在解 git 的冲突，等点「继续」走完再查。
 */
export function offerAfterOutcome(kind: string | null): boolean {
  return kind !== null && !['rebaseConflict', 'stashConflict', 'stashBlocked'].includes(kind)
}

export function opensConflictList(err: unknown): boolean {
  const code = toErrorCode(err)
  return code !== null && CONFLICT_LIST_CODES.has(code)
}

export const ACTION_LABELS: Record<ConflictAction, string> = {
  mine: '用我的',
  theirs: '用服务器的',
  merge: '用外部工具合并',
  merged: '标记已解决',
}

/** 「内容冲突」「树冲突」「内容冲突（git 管的文件）」……列表与恢复框共用。 */
export function kindOf(c: SvnConflict): string {
  if (c.tree) return '树冲突'
  if (c.dir) return c.props ? '目录属性冲突' : '目录冲突'
  const what = c.text && c.props ? '内容和属性都冲突' : c.props ? '属性冲突' : '内容冲突'
  return c.gitManaged ? `${what}（git 管的文件）` : what
}

function actionsOf(c: SvnConflict): ConflictAction[] {
  if (!c.resolvable) return []
  const out: ConflictAction[] = ['mine', 'theirs']
  // 外部工具合并之后用户自己点「标记已解决」：jkk 不知道工具里存没存
  if (c.mergeable) out.push('merge', 'merged')
  return out
}

/**
 * 树冲突那一行的说明（设计 2026-12-05 §5.2）：先说两边各做了什么，再说在 TortoiseSVN 里怎么选。
 * TortoiseSVN 中文界面上按钮的原文没核实，只写动作。
 */
export function treeNote(c: SvnConflict): string | null {
  const d = c.treeDetail
  if (!c.tree || !d) return null
  const dir = d.kind === 'dir'
  const it = dir ? '这个目录' : '这个文件'
  const { reason, action } = d
  if (reason === 'edit' && action === 'delete') {
    return (
      `服务器删了（或移走了）${it}，你本地改过${dir ? '里面的文件' : ''}。在 TortoiseSVN 里处理这个冲突：` +
      '不要你的改动就接受删除；要留着就保留本地，之后在 TortoiseSVN 里提交会把它加回服务器。'
    )
  }
  if ((reason === 'delete' || reason === 'missing') && action === 'edit') {
    return `你本地删了${it}，服务器改过它。在 TortoiseSVN 里选保留删除，或者恢复服务器的版本。`
  }
  if ((reason === 'unversioned' || reason === 'obstruction') && action === 'add') {
    return `服务器新加的${dir ? '目录' : '文件'}和你本地一个没加入 SVN 的同名${dir ? '目录' : '文件'}撞了。先把本地那份挪走，再在 TortoiseSVN 里解决。`
  }
  if (reason === 'edit' && action === 'replace') {
    return `服务器把${it}删了又新加了一份，你本地改过。在 TortoiseSVN 里选用服务器的新${dir ? '目录' : '文件'}，或保留你的。`
  }
  // 其余组合不硬翻：给 svn 自己那句话的形状（`svn status` 里的原话就是这么拼的），去 TortoiseSVN 看
  return `树冲突（local ${d.kind} ${reason}, incoming ${d.kind} ${action} upon ${d.operation}），请在 TortoiseSVN 里处理。`
}

const row = (c: SvnConflict): ConflictRow => ({
  path: c.path,
  kind: kindOf(c),
  actions: actionsOf(c),
  note: treeNote(c),
})

/** 要去 TortoiseSVN 的这一组按实际出现的种类说（设计 §5.2：不再三类并列）。 */
function refusedKinds(cs: SvnConflict[]): string {
  const kinds: string[] = []
  if (cs.some((c) => c.tree && !c.gitManaged)) kinds.push('树冲突')
  if (cs.some((c) => c.dir && !c.tree && !c.gitManaged)) kinds.push('目录上的冲突')
  if (cs.some((c) => c.gitManaged)) kinds.push('git 管的文件上的冲突')
  return kinds.join('、')
}

export function describeConflictList(conflicts: SvnConflict[]): ConflictListModel {
  const kept = conflicts.filter((c) => c.resolvable)
  const tortoise = conflicts.filter((c) => !c.resolvable)
  const rows = kept.map(row)
  const refused = tortoise.map(row)
  const done = conflicts.length === 0
  // 只剩要去 TortoiseSVN 的：不能说「这些文件 git 不管」，下面列的可能正是 git 管的。不再说「或交付」：
  // 交付只扫白名单，白名单外的冲突不拦它（设计 §5.2）
  const intro = done
    ? '冲突都解决了。'
    : rows.length === 0
      ? `下面 ${refused.length} 处冲突要在 TortoiseSVN 里处理，处理之前不能再「更新」。`
      : '下面这些文件 git 不管，SVN 更新时与服务器的版本冲突了。解决之后才能再「更新」。'
  return {
    title: 'SVN 冲突',
    intro,
    rows,
    refused,
    refusedNote: `下面这些是${refusedKinds(tortoise)}，本应用不处理，请用 TortoiseSVN 解决（Resolve）。`,
    done,
    // 只有内容冲突才在文件里写冲突标记
    notes: conflicts.some((c) => c.text)
      ? ['Unity 开着时，带冲突标记的文本文件（.prefab、.unity 等）导入会报错，与用 TortoiseSVN 时相同，解决后会恢复。']
      : [],
  }
}

/** 点了要先在行里确认的操作。 */
export type ConfirmChoice = 'mine' | 'theirs' | 'merged'

/**
 * 这个操作要不要先确认：「用我的」「用服务器的」都会改写文件，一律确认；「标记已解决」只在同时有属性冲突时
 * 确认——`--accept working` 会把属性冲突一并按本地的值解决，服务器这次的属性改动丢掉（独立 review）。
 */
export function needsConfirm(c: SvnConflict, action: ConflictAction): action is ConfirmChoice {
  return action === 'mine' || action === 'theirs' || (action === 'merged' && c.props)
}

/** 确认时的提醒。 */
export function describeResolveWarning(c: SvnConflict, choice: ConfirmChoice): string {
  const what = c.text && c.props ? '内容和属性' : c.props ? '属性' : '内容'
  if (choice === 'merged') {
    return '内容用你在外部工具里保存的结果；属性冲突一并按你本地的值解决，服务器这次的属性改动丢掉。不能撤销。'
  }
  return choice === 'mine'
    ? `整个文件的${what}用你更新前的版本，服务器这次的改动丢掉。不能撤销。`
    : `整个文件的${what}换成服务器的版本，你本地的改动丢掉。不能撤销。`
}

/** 每种操作执行中按钮上的字。 */
export const BUSY_LABELS: Record<ConflictAction, string> = {
  mine: '正在处理…',
  theirs: '正在处理…',
  merge: '正在打开…',
  merged: '正在处理…',
}
