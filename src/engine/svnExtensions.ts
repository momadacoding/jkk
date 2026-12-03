/**
 * 「纳入更多扩展名」的纯逻辑：解析输入、把预览写成人话（计划 2026-12-03-svn-append-extensions）。
 *
 * 校验以后端为准（`engine::svn_extend::normalize_requested`）：这里只做宽松的整理，不替后端判对错，
 * 免得两边规则分叉。
 */
import type { RebuildReport } from './svnInit'

/** 一组路径：总数，以及按路径排序的前若干条。`engine::svn_extend::Listed`。 */
export interface Listed<T> {
  total: number
  paths: T[]
}

/** 挡住追加的一个条目。`engine::svn_extend::Blocking`。 */
export interface Blocking {
  path: string
  status: string
}

/** `engine::svn_extend::ExtensionsPreview`。 */
export interface ExtensionsPreview {
  current: string[]
  added: string[]
  files: number
  modified: Listed<string>
  svnAdded: Listed<string>
  unversioned: number
  blocking: Listed<Blocking>
}

/** `engine::svn_extend::AppendReport`。 */
export interface AppendReport {
  extensions: string[]
  added: string[]
  rebuild: RebuildReport
}

/**
 * 把输入框里的文字拆成扩展名：英文 / 中文逗号、顿号、分号、空白都算分隔；没写句点的补上，`*.md` 当成
 * `.md`；同一批里大小写不同的重复只留第一个。
 *
 * 单独的 `*` 与全角字符不改写，原样交给后端，由它说清楚为什么不收。
 */
export function parseExtensionsInput(text: string): string[] {
  const out: string[] = []
  for (const raw of text.split(/[\s,，、;；]+/)) {
    if (raw === '') continue
    let e = raw
    if (e.startsWith('*.')) e = e.slice(1)
    if (e !== '*' && !e.startsWith('.')) e = `.${e}`
    if (out.some((o) => o.toLowerCase() === e.toLowerCase())) continue
    out.push(e)
  }
  return out
}

/** 预览框里的说明，每条一段。 */
export function previewLines(p: ExtensionsPreview): string[] {
  const exts = p.added.join('、')
  if (p.files === 0) {
    return [`白名单目录里现在没有扩展名为 ${exts} 的文件。纳入之后，新建的这类文件会出现在「本地改动」里。`]
  }
  const lines = [`会纳入 ${p.files} 个文件（白名单目录里扩展名为 ${exts} 的）。`]
  if (p.modified.total > 0) {
    lines.push(
      `其中 ${p.modified.total} 个你本地改过：纳入后出现在「本地改动」里，可以提交到分支、再交付。`,
    )
  }
  if (p.svnAdded.total > 0) {
    lines.push(`${p.svnAdded.total} 个已 svn add 还没提交：纳入后显示成新文件。`)
  }
  if (p.unversioned > 0) {
    lines.push(
      `${p.unversioned} 个不在 SVN 里：纳入后显示成新文件（未跟踪），git 不认 svn:ignore。`,
    )
  }
  return lines
}

const BLOCKING_LABELS: Record<string, string> = {
  deleted: '已删除',
  missing: '丢失',
  replaced: '已替换',
  conflicted: '冲突',
  obstructed: '被占用',
  incomplete: '没更新完',
}

/** 挡住追加的 SVN 状态，翻成中文。认不出的原样显示。 */
export function blockingLabel(status: string): string {
  return BLOCKING_LABELS[status] ?? status
}
