/**
 * 按组提交到 SVN 的纯逻辑（spec `2026-12-17-svn-group-commit-design.md`）：按 `[组名]` 前缀分组、
 * 默认提交说明、阻断原因的说法、结局的说法、确认时交给后端的 `expect`。
 *
 * 纯逻辑，无 React / Tauri 依赖（`AGENTS.md` §7.2）。类型与后端 `svn_group_commit.rs` 的 serde 形状逐字对应。
 */

/** 后端 `GroupCandidate`：`svn/base..HEAD` 里的一个本地提交，从旧到新。 */
export interface GroupCandidate {
  oid: string
  /** 说明首行原文（含 `[组名]` 前缀）。 */
  summary: string
  localOnly: boolean
  /** merge commit 不能单独重放：显示但不能选。 */
  merge: boolean
}

/** 后端 `GroupFile`：要提交的一个文件。`A` 新增、`M` 修改（删除、改名 v1 不支持，预检拦下）。 */
export interface GroupFile {
  path: string
  status: string
  headBlob: string
  targetBlob: string
}

/** 后端 `SyntaxIssue`：L1 发现拆开后解析不了的一处。 */
export interface SyntaxIssue {
  path: string
  /** 1 起。`endLine > line` 时 tree-sitter 只给得出一个范围（括号或块不配对）。 */
  line: number
  endLine: number
  /** 不含路径：「第 2 行的 function 没有对应的 end」。 */
  message: string
  source: 'luajit' | 'treeSitter'
}

/** 后端 `NameDependency`：L2 发现这一组新用到的名字只在（或也在）别的组里定义。 */
export interface NameDependency {
  name: string
  /** 定义处的写法（`Util.NewFromB`），只用于显示。 */
  qualified: string
  usedIn: string
  usedLine: number
  definedIn: string
  /** 加它的那个留在本地的提交。只有高置信的才查，查不到为 null。 */
  definedBy: { oid: string; summary: string } | null
  /** 除这一组新加的之外还有几处同名：0 是警告，否则是提示。 */
  elsewhere: number
}

/** 后端 `Unchecked`：某一层没查成。 */
export interface Unchecked {
  layer: 'syntax' | 'names' | string
  reason: string
  files: string[]
}

/** 后端 `Blocker`（`tag = "kind"`，变体名 camelCase）。 */
export type Blocker =
  | { kind: 'textConflict'; commit: string; files: string[] }
  | { kind: 'noChanges' }
  | { kind: 'unsupported'; files: string[] }
  | { kind: 'outsideWhitelist'; files: string[] }
  | { kind: 'dirty'; files: string[] }
  | { kind: 'baselineBehind'; files: string[] }
  | { kind: 'stale'; files: string[] }
  | { kind: 'eolRuleMissing' }
  | { kind: 'syntaxError'; issues: SyntaxIssue[] }

/** 后端 `GroupCommitPreview`。`blockers` 空 = 可以提交。 */
export interface GroupCommitPreview {
  baselineOid: string
  head: string
  branch: string
  /** 有文本冲突时没有。 */
  targetTree: string | null
  files: GroupFile[]
  blockers: Blocker[]
  /** L2 高置信：要勾「我确认没有依赖」才能提交。 */
  warnings: NameDependency[]
  /** L2 低置信：只提示。 */
  hints: NameDependency[]
  unchecked: Unchecked[]
  /** L1 用什么查的；`notNeeded`：这一组没改 `.lua` / `.cs`，不显示这一层。 */
  syntaxTool: 'luajit' | 'treeSitter' | 'notNeeded'
  /** L1 查过的文件数。 */
  syntaxChecked: number
  /** 这个仓库配的 LuaJIT 路径，没配为 null。 */
  luajit: string | null
}

/** 后端 `GroupCommitExpect`：用户确认时看到的事实，锁内重算后逐项比。 */
export interface GroupCommitExpect {
  commits: string[]
  head: string
  baselineOid: string
  targetTree: string
  /** 与预览的 `files` 同序的路径。 */
  files: string[]
  message: string
  /** 勾「我确认没有依赖」时看到的警告（{@link warningKey}）；后端在锁内重算后逐条核对。 */
  acknowledged: string[]
}

export interface NotRestored {
  path: string
  headBlob: string
  reason: string
  /** 写回失败（被占用、只读）：磁盘上还是只含这一组的版本，记录留着，「恢复」会再写。 */
  retry: boolean
}

/** 后端 `GroupCommitOutcome`（`tag = "kind"`，字段 camelCase）。 */
export type GroupCommitOutcome =
  | { kind: 'committed'; rev: number; files: string[]; notRestored: NotRestored[] }
  | { kind: 'rejected'; message: string; notRestored: NotRestored[] }
  | { kind: 'unknown'; message: string; notRestored: NotRestored[] }
  /**
   * 「恢复」时工作副本还锁着（上一次的 svn commit 可能还在后台跑）：磁盘一个字节都没动，记录留着。
   * `rev` 非空：服务器上已经查到了这次提交。`notRestored` 恒为空。
   */
  | { kind: 'waiting'; rev: number | null; notRestored: NotRestored[] }

/** 没有 `[组名]` 前缀的提交归到这一组。 */
export const UNGROUPED = ''

/** 界面上的组名：未分组的那一组没有名字，显示成 `未分组`。 */
export function groupLabel(name: string): string {
  return name === UNGROUPED ? '未分组' : name
}

const PREFIX = /^\s*\[([^\]]*)\]/

/**
 * 首行 `[组名]` 前缀；组名去首尾空白，不能为空（`[]` 不算前缀）。组名到第一个 `]` 为止，
 * 所以不会含 `]`：`[a]b]` 的组名是 `a`。没有前缀返回 {@link UNGROUPED}。
 */
export function parseGroup(summary: string): string {
  const m = PREFIX.exec(summary)
  if (!m) return UNGROUPED
  return m[1].trim()
}

/** 去掉 `[组名]` 前缀之后的摘要；没有前缀时原样（去首尾空白）。 */
export function stripGroup(summary: string): string {
  const m = PREFIX.exec(summary)
  if (!m || m[1].trim() === '') return summary.trim()
  return summary.slice(m[0].length).trim()
}

export interface CommitGroup {
  /** {@link UNGROUPED} 表示未分组。 */
  name: string
  /** 能提交的提交，原顺序（从旧到新）。 */
  commits: GroupCandidate[]
  /** 带这个前缀但是仅本地的：只显示，不参与。 */
  localOnly: GroupCandidate[]
  /** merge commit：只显示，不能选。 */
  merges: GroupCandidate[]
  /**
   * 组里最新一个提交在候选里的位置（越大越新）。后端不给提交时间：候选已按提交顺序排好，
   * 位置就是新旧（决策日志 Task 5）。
   */
  latest: number
}

/**
 * 有名字的组按最近一个提交倒序，未分组排最后；没有能提交的提交的组不列（只有仅本地、merge 的组
 * 点进去什么都提交不了）。
 */
export function buildGroups(candidates: GroupCandidate[]): CommitGroup[] {
  const byName = new Map<string, CommitGroup>()
  candidates.forEach((c, i) => {
    const name = parseGroup(c.summary)
    let g = byName.get(name)
    if (!g) {
      g = { name, commits: [], localOnly: [], merges: [], latest: -1 }
      byName.set(name, g)
    }
    if (c.localOnly) g.localOnly.push(c)
    else if (c.merge) g.merges.push(c)
    else g.commits.push(c)
    g.latest = i
  })
  return [...byName.values()]
    .filter((g) => g.commits.length > 0)
    .sort((a, b) => {
      if ((a.name === UNGROUPED) !== (b.name === UNGROUPED)) return a.name === UNGROUPED ? 1 : -1
      return b.latest - a.latest
    })
}

/** 短 hash，与提交图一致取前 7 位。 */
export function shortOid(oid: string): string {
  return oid.slice(0, 7)
}

/**
 * 默认提交说明。一个提交时用它的首行原文（带前缀）；多个时首行是 `[组名]`，下面每个提交一行
 * `- 摘要`（去掉前缀）。未分组没有名字，多个时只有列表。摘要为空的那一行写短 hash，不留一行空的 `- `。
 */
export function defaultMessage(group: string, commits: GroupCandidate[]): string {
  if (commits.length === 0) return ''
  if (commits.length === 1) {
    const s = commits[0].summary.trim()
    return s === '' ? shortOid(commits[0].oid) : s
  }
  const lines = commits.map((c) => `- ${stripGroup(c.summary) || shortOid(c.oid)}`)
  return group === UNGROUPED ? lines.join('\n') : [`[${group}]`, ...lines].join('\n')
}

export interface BlockerView {
  text: string
  /** 涉及的文件；没有就是空数组。 */
  files: string[]
  /** `follow`：旁边给「先跟进」。 */
  action?: 'follow'
}

/** 阻断原因 → 界面上的一条。每条都说清楚该怎么办，不只说「不行」。 */
export function describeBlocker(b: Blocker): BlockerView {
  switch (b.kind) {
    case 'textConflict':
      return {
        text:
          `提交 ${shortOid(b.commit)} 单独放到基线上会冲突：它用到了别的组的改动，或者和别的组改了相邻的行。` +
          '把相关的提交并到这一组，或者先提交另一组。',
        files: b.files,
      }
    case 'noChanges':
      return { text: '这一组没有净改动，没有东西可提交。', files: [] }
    case 'unsupported':
      return {
        text: '删除、改名、类型变化这一版还不支持（或者之后的提交删掉了它）。这些文件请用 TortoiseSVN 提交。',
        files: b.files,
      }
    case 'outsideWhitelist':
      return {
        text: '这些文件不归 jkk 管（多半是 git add -f 加进来的），不能从这里提交到 SVN。',
        files: b.files,
      }
    case 'dirty':
      return {
        text: '这些文件有还没提交进 git 的改动。先提交或撤销，再来。',
        files: b.files,
      }
    case 'baselineBehind':
      return {
        text: '基线跟工作副本对不上（TortoiseSVN 刚更新或提交过，还没跟进）。先跟进，再来。',
        files: b.files,
        action: 'follow',
      }
    case 'stale':
      return {
        text: '服务器上这些文件有更新的版本（同事改过），这样提交会被 SVN 拒绝。先「更新」，再来。',
        files: b.files,
      }
    case 'eolRuleMissing':
      return {
        text: '这个仓库还没装行尾规则，按组提交写文件、核对磁盘都依赖它。先按横幅重建基线。',
        files: [],
      }
    case 'syntaxError':
      return {
        text:
          `${SYNTAX_BLOCKED}：只含这一组改动的版本解析不了（分支上的完整版本没问题），` +
          '多半是这一组用到了别的组补上的代码。把相关的提交并到这一组，或者先提交另一组。',
        files: [],
      }
  }
}

/** L1 拦住时的标题。 */
export const SYNTAX_BLOCKED = '语法：拆开后有文件解析不了'
/** L2 警告的标题。 */
export const DEPENDENCY_TITLE = '可能依赖别的组'
/** L2 警告的勾选框。 */
export const ACK_LABEL = '我确认没有依赖'
/** 未检查的前缀。 */
export const UNCHECKED_PREFIX = '没有检查：'

/** 与后端 `NameDependency::key` 一致：`名字 + \0 + usedIn`。 */
export function warningKey(w: NameDependency): string {
  return `${w.name}\0${w.usedIn}`
}

function sourceLabel(source: SyntaxIssue['source']): string {
  return source === 'luajit' ? 'LuaJIT' : 'tree-sitter'
}

/** 「main.lua 第 2 行的 function 没有对应的 end（LuaJIT）」。 */
export function describeSyntaxIssue(i: SyntaxIssue): string {
  return `${i.path} ${i.message}（${sourceLabel(i.source)}）`
}

/** 「main.lua 第 12 行用了 Util.NewFromB，它在 5d6e7f8「[featureB] …」里定义」。 */
export function describeDependency(w: NameDependency): string {
  const where = w.definedBy
    ? `${shortOid(w.definedBy.oid)}「${w.definedBy.summary}」`
    : `${w.definedIn} `
  return `${w.usedIn} 第 ${w.usedLine} 行用了 ${w.qualified}，它在 ${where}里定义`
}

/** 提示（低置信）一行：在依赖的说法后面补上别处有几处同名。 */
export function describeHint(w: NameDependency): string {
  return `${w.usedIn} 第 ${w.usedLine} 行用了 ${w.qualified}（${w.definedIn} 里有定义），别处另有 ${w.elsewhere} 处同名`
}

/** 「检查」区里 L1 那一行在没有阻断时的说法；`null`：这一组没改 `.lua` / `.cs`，不显示。 */
export function syntaxOkText(p: GroupCommitPreview): string | null {
  if (p.syntaxTool === 'notNeeded') return null
  // LuaJIT 只查 Lua，C# 文件总是 tree-sitter 查的
  const hasCs = p.files.some((f) => /\.cs$/i.test(f.path))
  const tool = p.syntaxTool === 'luajit' ? (hasCs ? 'LuaJIT / tree-sitter' : 'LuaJIT') : 'tree-sitter'
  return `✓ 语法：${p.syntaxChecked} 个文件都能解析（${tool}）`
}

/** 没有阻断，且有警告时已勾选。 */
export function canSubmit(p: GroupCommitPreview, acknowledged: boolean): boolean {
  return p.blockers.length === 0 && (p.warnings.length === 0 || acknowledged)
}

/**
 * 主按钮能不能点；返回不能点的原因，`null` 表示可以。预检还没回来、有阻断、说明为空都不能。
 */
export function commitBlockedReason(
  preview: GroupCommitPreview | null,
  selected: number,
  message: string,
  acknowledged = false,
): string | null {
  if (selected === 0) return '至少选一个提交'
  if (!preview) return '正在检查…'
  if (preview.blockers.length > 0) return '先处理「检查」里的问题'
  if (!canSubmit(preview, acknowledged)) return `先确认「${DEPENDENCY_TITLE}」`
  if (!preview.targetTree || preview.files.length === 0) return '没有要提交的文件'
  if (message.trim() === '') return '写一句提交说明'
  return null
}

/**
 * 确认时交给后端的 `expect`。调用方先用 {@link commitBlockedReason} 确认可以提交。
 * `acknowledged`：用户勾了「我确认没有依赖」，把当前全部警告的键交上去。
 */
export function expectFromPreview(
  commits: string[],
  preview: GroupCommitPreview,
  message: string,
  acknowledged = false,
): GroupCommitExpect {
  return {
    commits,
    head: preview.head,
    baselineOid: preview.baselineOid,
    targetTree: preview.targetTree ?? '',
    files: preview.files.map((f) => f.path),
    message,
    acknowledged: acknowledged ? preview.warnings.map(warningKey) : [],
  }
}

export interface OutcomeView {
  tone: 'ok' | 'danger' | 'warn'
  title: string
  detail: string
  /** SVN 的原话（被拒、拿不准时）。 */
  svnMessage?: string
}

/** 有没写回去、要靠「恢复」再写的文件：这时记录还在，跟进会被它挡住，先别跟进。 */
export function needsRetry(o: GroupCommitOutcome): boolean {
  return o.notRestored.some((n) => n.retry)
}

const RETRY_HINT = '有的文件没能写回磁盘（被别的程序占用或只读），记录留着。关掉占用它们的程序后，点顶部横幅上的「恢复」再写。'

/** 结局 → 结果视图的标题与说明。 */
export function describeOutcome(o: GroupCommitOutcome): OutcomeView {
  switch (o.kind) {
    case 'committed':
      if (needsRetry(o))
        return {
          tone: 'warn',
          title: `已提交 r${o.rev}`,
          detail: `提交了 ${o.files.length} 个文件。${RETRY_HINT}写完之后才会跟进。`,
        }
      return {
        tone: 'ok',
        title: `已提交 r${o.rev}`,
        detail:
          `提交了 ${o.files.length} 个文件。别的组的改动已经写回磁盘；接着会跟进，` +
          '把这一组的提交换成 SVN 上的这次提交。',
      }
    case 'rejected':
      return {
        tone: 'danger',
        title: 'SVN 拒绝了这次提交',
        detail: needsRetry(o)
          ? `分支上什么都没变，新增文件的登记撤掉了。${RETRY_HINT}`
          : '磁盘已恢复原样，新增文件的登记也撤掉了，分支上什么都没变。',
        svnMessage: o.message,
      }
    case 'unknown':
      return {
        tone: 'warn',
        title: '拿不准这次提交有没有到服务器',
        detail:
          (needsRetry(o) ? '有的文件没能写回磁盘（被别的程序占用或只读），' : '磁盘已恢复原样，') +
          '记录留着。等网络恢复后点顶部横幅上的「恢复」：它会去服务器上查，' +
          '交上去了就补完收尾，没交上去就当没发生过；没写回的文件也会再写一次。',
        svnMessage: o.message,
      }
    case 'waiting':
      return {
        tone: 'warn',
        title: o.rev === null ? '工作副本还锁着，先没动磁盘' : `已提交 r${o.rev}，但工作副本还锁着`,
        detail:
          '上一次的 svn commit 可能还在后台跑（程序崩溃时它不会跟着退出）。这时写磁盘，' +
          (o.rev === null ? '正在发送的文件可能带上别的组的改动' : 'svn 收尾时可能把文件又换回去') +
          '，所以什么都没动，记录留着。等一会儿再点顶部横幅上的「恢复」；确认没有 svn 在跑时，' +
          '先用 TortoiseSVN 对工作副本做 Clean up。',
      }
  }
}

/** 未收尾横幅上按组提交那颗按钮（`svnJournal.ts`）。 */
export type GroupCommitActionId = 'groupCommitContinue'

/** 没写回的文件那一段的标题：提交期间被别的程序改过，没覆盖。 */
export const NOT_RESTORED_TITLE = '这些文件提交期间被改过，没有写回'

/** 没写回的文件那一段的标题：写不进去（`retry`），磁盘上还是只含这一组的版本。 */
export const RETRY_TITLE = '这些文件没能写回'
