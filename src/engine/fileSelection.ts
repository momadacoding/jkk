import { buildFileTree, treeFilePaths, type TreeNode } from './fileTree'
import type { FileChange, StatusData } from './types'

/** 文件列表的两个区。两边的操作语义不同，选中不能跨区。 */
export type FileSection = 'unstaged' | 'staged'

export interface FileSelection {
  /** 选中所属的区；还没选过任何东西时为 null。 */
  section: FileSection | null
  /**
   * 选中的行，顺序与列表显示顺序一致。文件行是文件路径，文件夹行是 `目录/`（`dirRowKey`）。
   * 动作要的是文件：落地前用 `selectedFiles` 展开，不要直接把它交给 stage / discard。
   */
  paths: string[]
  /** Shift 范围选择的起点。Shift 不移动它，所以能连续调整范围。 */
  anchor: string | null
}

export interface ClickModifiers {
  ctrl: boolean
  shift: boolean
  /**
   * 点在已选中的项上时保持整片选中不变。右键菜单要用：
   * 选了五个文件却因为右键把选中缩成一个，是最容易误删的交互。
   */
  keepIfSelected?: boolean
}

export const emptyFileSelection: FileSelection = { section: null, paths: [], anchor: null }

/**
 * 文件夹行在选中里的 key：目录路径加一个斜杠。
 *
 * git 报上来的文件路径不会以斜杠结尾（未跟踪目录也是逐个文件列出的，`recurse_untracked_dirs`），
 * 所以和文件路径不会撞，选中、锚点、Shift 范围都能把两种行放在同一个列表里算。
 */
export function dirRowKey(dirPath: string): string {
  return `${dirPath}/`
}

export function isDirRowKey(key: string): boolean {
  return key.endsWith('/')
}

/** 行 key 对应的路径：文件夹去掉末尾斜杠。复制路径用。 */
export function rowPath(key: string): string {
  return isDirRowKey(key) ? key.slice(0, -1) : key
}

/**
 * 树里看得见的行，按显示顺序：文件夹行在它的内容前面。
 *
 * @param isOpen 传了就跳过收起文件夹里的行（文件夹自己那一行还在）
 */
export function treeRowKeys(nodes: TreeNode[], isOpen?: (dirPath: string) => boolean): string[] {
  const out: string[] = []
  const walk = (list: TreeNode[]) => {
    for (const node of list) {
      if (node.kind === 'file') {
        out.push(node.path)
        continue
      }
      out.push(dirRowKey(node.path))
      if (!isOpen || isOpen(node.path)) walk(node.children)
    }
  }
  walk(nodes)
  return out
}

/**
 * 把行 key 展开成文件：选中的文件夹换成它下面的全部文件（含收起的子文件夹里的），
 * 和直接选中的文件合在一起去重，按显示顺序。
 *
 * 选中的文件夹是用户看得见、高亮着的那一行，动作作用到它下面看不见的文件是用户要的；
 * 这和「Shift 选一段不能把收起文件夹里的文件夹进来」不矛盾，那里夹进来的是没被点到的行。
 */
export function expandRowKeys(keys: string[], tree: TreeNode[]): string[] {
  if (keys.length === 0) return []
  const wanted = new Set(keys)
  const out: string[] = []
  const walk = (list: TreeNode[], inherited: boolean) => {
    for (const node of list) {
      if (node.kind === 'dir') walk(node.children, inherited || wanted.has(dirRowKey(node.path)))
      else if (inherited || wanted.has(node.path)) out.push(node.path)
    }
  }
  walk(tree, false)
  return out
}

/**
 * 选中落到动作上的文件：本区的树里展开（`expandRowKeys`）。
 *
 * 只在选中所属的区里展开：同一个文件夹两个区都可能有，Staged 里的 `src/` 不能把 Unstaged 的文件带进来。
 */
export function selectedFiles(selection: FileSelection, status: StatusData): string[] {
  if (!selection.section) return []
  return expandRowKeys(selection.paths, changesTree(status[selection.section]))
}

/**
 * 算出一次点击之后的选中状态。
 *
 * 抽成纯函数是为了可测：本仓库没有 jsdom，组件跑不起来，
 * 而这段修饰键逻辑（尤其是 Shift 的范围和顺序）恰恰最容易写错。
 *
 * @param current 当前选中
 * @param section 被点击的行属于哪个区
 * @param files 该区的完整路径列表，顺序即显示顺序
 * @param path 被点击的路径
 */
export function nextFileSelection(
  current: FileSelection,
  section: FileSection,
  files: string[],
  path: string,
  mods: ClickModifiers,
): FileSelection {
  // 跨区就整片重来：Unstaged 的 Stage 和 Staged 的 Unstage 是两回事，
  // 混在一起选出来的动作没法解释
  const sameSection = current.section === section
  const prev = sameSection ? current.paths : []
  const anchor = sameSection ? current.anchor : null

  if (mods.keepIfSelected && prev.includes(path)) {
    return { section, paths: prev, anchor: anchor ?? path }
  }

  if (mods.ctrl) {
    const paths = prev.includes(path) ? prev.filter((p) => p !== path) : [...prev, path]
    return { section, paths: sortByList(paths, files), anchor: path }
  }

  if (mods.shift && anchor) return rangeSelection(section, files, anchor, path)

  return { section, paths: [path], anchor: path }
}

/**
 * 从锚点到 `path` 的一段。Shift+单击和按住拖动共用。
 *
 * 锚点不动，这样可以反复 Shift 调整、或拖回来缩小同一段范围。锚点不在列表里
 * （拖到一半状态刷新、它被暂存走了）时退回到只选 `path`，并以它为新锚点。
 *
 * @param files 该区的完整路径列表，顺序即显示顺序
 */
export function rangeSelection(
  section: FileSection,
  files: string[],
  anchor: string,
  path: string,
): FileSelection {
  const from = files.indexOf(anchor)
  const to = files.indexOf(path)
  if (from < 0 || to < 0) return { section, paths: [path], anchor: path }
  const [lo, hi] = from <= to ? [from, to] : [to, from]
  // 中间扫过的展开文件夹头不算：它一进选中，动作就覆盖整个文件夹，连范围之外、没扫到的文件也算上
  // （独立 review 第 2 条）。两个端点是用户点的，照算
  const paths: string[] = []
  for (let i = lo; i <= hi; i++) {
    if (i !== from && i !== to && isExpandedDirAt(files, i)) continue
    paths.push(files[i])
  }
  return { section, paths, anchor }
}

/**
 * `rows[i]` 是不是一个展开着的文件夹头：它下一行就是它的内容。收起的文件夹下一行不在它里面
 * （行列表跳过了收起文件夹的内容），文件夹不会是空的（只有含改动文件的目录才成行）。
 */
function isExpandedDirAt(rows: string[], i: number): boolean {
  const key = rows[i]
  if (!isDirRowKey(key)) return false
  const next = rows[i + 1]
  // 文件行是状态里的原样路径，可能带反斜杠；文件夹行一律是正斜杠
  return next !== undefined && next.replace(/\\/g, '/').startsWith(key)
}

/**
 * Ctrl+A：选中该区全部文件。
 *
 * 同区的锚点还在就保留，之后 Shift+单击仍从用户原来点的那一行算；否则取第一个。
 * 本区为空时原样返回——在空列表里按 Ctrl+A 不该把另一个区的选中清掉。
 *
 * @param files 该区的完整路径列表，顺序即显示顺序
 */
export function selectAllFiles(
  current: FileSelection,
  section: FileSection,
  files: string[],
): FileSelection {
  if (files.length === 0) return current
  // 展开着的文件夹头不选，理由同 rangeSelection：它的内容已经一行行在里面了；收起的文件夹那一行要选
  const paths = files.filter((_, i) => !isExpandedDirAt(files, i))
  const anchor = current.section === section && current.anchor !== null && paths.includes(current.anchor)
    ? current.anchor
    : paths[0]
  return { section, paths, anchor }
}

/** 右侧 diff 正在显示的那一项：哪个文件、在哪个区。 */
export interface ActiveChange {
  path: string
  section: FileSection
}

/**
 * 状态刷新后让选中与两个列表对齐。选中是唯一的真相：高亮、Delete 等快捷键、
 * 右侧读哪个区的 diff 都从它来，所以要改的是选中本身，而不是在显示时另算一份。
 *
 * - 选中的都还在：原样返回（同一个对象）
 * - 有的不见了：留下其余的
 * - 全不见了，但有的跑到了另一个区（刚被整份暂存 / 取消暂存）：整批跟过去，按那个区的显示顺序
 * - 两边都没有了（刚提交、刚丢弃）：清空
 *
 * 状态刷新时每次渲染都要跑，文件可能上万个，查找用 Set。
 *
 * @param unstaged Unstaged 区的路径，顺序即显示顺序
 * @param staged Staged 区的路径，顺序即显示顺序
 */
export function reconcileSelection(
  selection: FileSelection,
  unstaged: string[],
  staged: string[],
): FileSelection {
  if (!selection.section || selection.paths.length === 0) return selection
  const list = (s: FileSection) => (s === 'unstaged' ? unstaged : staged)
  const own = new Set(list(selection.section))
  const kept = selection.paths.filter((p) => own.has(p))
  if (kept.length === selection.paths.length) return selection
  const keepAnchor = (paths: string[]) =>
    selection.anchor !== null && paths.includes(selection.anchor) ? selection.anchor : paths[0]
  if (kept.length > 0) return { section: selection.section, paths: kept, anchor: keepAnchor(kept) }
  const other: FileSection = selection.section === 'unstaged' ? 'staged' : 'unstaged'
  const wanted = new Set(selection.paths)
  // 只有文件跟过去，文件夹行不跟：另一个区的同名文件夹装的可能比这边多，跟过去之后再按 Delete /
  // Unstage 就会动到用户没选过的文件（独立 review 第 3 条）
  const moved = list(other).filter((p) => wanted.has(p) && !isDirRowKey(p))
  if (moved.length > 0) return { section: other, paths: moved, anchor: keepAnchor(moved) }
  return emptyFileSelection
}

/**
 * 右侧 diff 显示哪一项。区决定读哪种 diff（第 65 条），所以不能只给文件名：
 * 同一个文件可能两个区都有，两边显示的内容不同。
 *
 * 先按 [`reconcileSelection`] 对齐，再取最后点的那一个；没有选中时取 Unstaged 的第一个文件，
 * Unstaged 空了取 Staged 的第一个文件。这个默认项只决定右侧显示什么，不算选中、不高亮。
 *
 * 最后点的是文件夹时给出的就是文件夹的行 key（`isDirRowKey`）：高亮它，右侧不读 diff。
 *
 * @param unstaged Unstaged 区的行（`changesRows`），只有文件时也一样能用
 * @param staged Staged 区的行
 */
export function activeChange(
  selection: FileSelection,
  unstaged: string[],
  staged: string[],
): ActiveChange | null {
  const s = reconcileSelection(selection, unstaged, staged)
  const path = s.paths[s.paths.length - 1]
  if (path !== undefined && s.section) return { path, section: s.section }
  // 默认项要的是文件：行列表里文件夹行排在它的内容前面
  const firstFile = (rows: string[]) => rows.find((r) => !isDirRowKey(r))
  const u = firstFile(unstaged)
  if (u !== undefined) return { path: u, section: 'unstaged' }
  const st = firstFile(staged)
  if (st !== undefined) return { path: st, section: 'staged' }
  return null
}

/**
 * 两个列表在界面上的顺序：按目录树显示的顺序（目录在前、同类按名字，含冲突的排最前，
 * 见 `buildFileTree`）。`RepoTab` 算该读哪个区、`LocalChangesView` 算显示哪一项，
 * 都用这一份，默认项才不会两边算得不一样。
 *
 * 这里是**全部**文件、不管目录收没收起：收起只是 `LocalChangesView` 里的显示状态，
 * Ctrl+A、对齐选中、默认项都不该随它变。
 */
export function changesPaths(status: StatusData): { unstaged: string[], staged: string[] } {
  return {
    unstaged: treeFilePaths(changesTree(status.unstaged)),
    staged: treeFilePaths(changesTree(status.staged)),
  }
}

/**
 * 两个区全部的行（文件夹 + 文件），按显示顺序，不管收没收起。
 *
 * 选中里可能有文件夹行，对齐选中（`reconcileSelection`）、算默认项和 diff scope 都要用它，
 * 只用 `changesPaths` 的话，选中的文件夹会被当成「已经不在列表里」清掉。
 */
export function changesRows(status: StatusData): { unstaged: string[], staged: string[] } {
  return {
    unstaged: allRowKeys(changesTree(status.unstaged)),
    staged: allRowKeys(changesTree(status.staged)),
  }
}

/**
 * 按树缓存的全部行。一次状态刷新里 RepoTab 对齐选中、算 diff scope，LocalChangesView 对齐选中，
 * store 写操作后的刷新都要它；树本身已按列表缓存（`changesTree`），同一棵树的行不会变。
 * 返回的数组是共享的，调用方不要改它。
 */
const rowsCache = new WeakMap<TreeNode[], string[]>()

function allRowKeys(tree: TreeNode[]): string[] {
  const cached = rowsCache.get(tree)
  if (cached) return cached
  const rows = treeRowKeys(tree)
  rowsCache.set(tree, rows)
  return rows
}

/**
 * 按列表对象缓存的树。一次状态刷新里 RepoTab 对齐选中、算 diff scope，
 * LocalChangesView 算默认项、画两个区，都要这棵树；改动可能上万条，不能每处各建一遍。
 * 状态对象是整份替换的，同一个数组引用内容不会变，按引用缓存是安全的。
 */
const treeCache = new WeakMap<FileChange[], TreeNode[]>()

/**
 * 本地改动一个区的目录树。`changesPaths` 和 `LocalChangesView` 画树共用这一棵，
 * 显示顺序与选中、默认项用的顺序才不会分叉。
 *
 * 文件节点的 `path` 换回状态里的原样路径：`buildFileTree` 会把反斜杠统一成正斜杠，
 * 而选中、stage / discard、冲突查找都要拿 git 报上来的那个写法去对。
 * 返回的树是共享的，调用方不要改它。
 */
export function changesTree(files: FileChange[]): TreeNode[] {
  const cached = treeCache.get(files)
  if (cached) return cached
  const original = new Map(files.map((f) => [f.path.replace(/\\/g, '/'), f.path]))
  const tree = buildFileTree(files.map((f) => ({ path: f.path, status: f.status })))
  const restore = (nodes: TreeNode[]) => {
    for (const node of nodes) {
      if (node.kind === 'dir') restore(node.children)
      else node.path = original.get(node.path) ?? node.path
    }
  }
  restore(tree)
  treeCache.set(files, tree)
  return tree
}

/**
 * 「本地改动」右侧要读的 diff scope：只读显示的那一个文件，`<区>:<路径>`。
 *
 * 按选中文件所在的区读（第 65 条）：Unstaged 读暂存区对比工作区，Staged 读 HEAD 对比暂存区。
 * 只读一个文件（2026-11-05 排查报告 6.13 方案 C）：右侧本来就只显示这一个，整区读要把整个工作区
 * stat 一遍、再读出每个改动文件的内容。两边都空时为 `null`，什么都不读。
 * 最后点的是文件夹时也是 `null`：右侧只说明选中了哪个文件夹，不读整个文件夹的 diff。
 */
export function changesDiffScope(selection: FileSelection, status: StatusData): string | null {
  const { unstaged, staged } = changesRows(status)
  const active = activeChange(selection, unstaged, staged)
  if (!active || isDirRowKey(active.path)) return null
  return `${active.section}:${active.path}`
}

/**
 * 点顶部「N 个文件有冲突」横幅后的选中：Unstaged 里显示在最上面的那个冲突文件。
 *
 * 按树的显示顺序挑（`changesTree` 已把冲突文件和含冲突的文件夹排在同层最前），
 * 「第一个」才和用户在列表里看到的一致。冲突只出现在 Unstaged。没有冲突时为 `null`，横幅不可点。
 */
export function firstConflictSelection(status: StatusData): FileSelection | null {
  const conflicted = new Set(status.unstaged.filter((f) => f.status === 'conflicted').map((f) => f.path))
  if (conflicted.size === 0) return null
  const first = changesPaths(status).unstaged.find((path) => conflicted.has(path))
  return first ? { section: 'unstaged', paths: [first], anchor: first } : null
}

/** 是不是 `changesDiffScope` 给出的单文件 scope。提交详情的 `commit:` / `range:` 不算。 */
export function isChangesFileScope(scope: string): boolean {
  return /^(staged|unstaged):./.test(scope)
}

/** 按列表显示顺序排列，保证选中顺序和眼睛看到的一致。 */
function sortByList(paths: string[], files: string[]): string[] {
  return files.filter((f) => paths.includes(f))
}
