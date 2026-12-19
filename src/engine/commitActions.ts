import type { Capabilities } from './capabilities'
import type { CommitNode } from './types'
import { commitAuthorText, commitDateText } from './svnGraph'
import { parseGroup, UNGROUPED } from './svnGroupCommit'

/** 「仅本地，不交付」的 trailer（spec §6.7）。判定只认这一条，不新增配置。 */
export const LOCAL_ONLY_TRAILER = 'Local-Only: true'

/**
 * 把提交框的三个输入拼成最终的 commit message。
 *
 * # trailer 必须**单独成段**
 *
 * 前面要空一行，否则 `git interpret-trailers` 不认它是 trailer——而本设计的
 * 判定（`svnGraph.isLocalOnly`）与将来 Phase 3 的摘除都按 trailer 语义走。
 * 直接拼在正文末尾的话，标记看起来打上了，实际谁也读不到。
 *
 * 描述以空白结尾时要先 trim，否则会拼出三个连续换行，git 自己会把它规整掉，
 * 但我们存进 message 的与 git 存下来的就不是同一个字符串了。
 */
export function buildCommitMessage(
  subject: string,
  description: string,
  localOnly: boolean,
): string {
  const parts = [subject.trim()]
  const body = description.trim()
  if (body) parts.push(body)
  if (localOnly) parts.push(LOCAL_ONLY_TRAILER)
  return parts.join('\n\n')
}

/** graph 行右键菜单里的一项。 */
export type CommitAction =
  | 'new-branch'
  | 'new-tag'
  | 'checkout'
  | 'cherry-pick'
  | 'revert'
  | 'save-patch'
  | 'copy-hash'
  | 'copy-info'
  // 只在 SVN 混合仓库里有（使用报告 9.2）
  | 'local-only-on'
  | 'local-only-off'
  | 'local-only-split'
  // 带 `[组名]` 前缀的本地提交：打开按组提交框，预选这一组（计划 2026-12-17-svn-group-commit-pr1 Task 6）
  | 'group-commit'

export interface CommitMenuEntry {
  action: CommitAction
  label: string
  /** 置灰但保留位置——菜单项数量每行都一样，位置才有肌肉记忆。 */
  disabled?: boolean
  /** 非空时执行前先弹确认框，文案即此字符串。 */
  confirm?: string
}

export interface CommitMenuContext {
  /** 这条提交是不是当前 HEAD。 */
  isHead: boolean
  /**
   * 后端能力。不支持的项**整条去掉**，不是置灰。
   *
   * 与 `checkout` 那种「置灰但保留位置」的处理刻意不同：置灰表达的是
   * 「这一项此刻做不了」，而这里表达的是「这个概念在当前后端不存在」，
   * 留一个永远灰着的 `Cherry Pick` 只会让人反复去试。
   *
   * 这个字段**是必填的**。设成可选、默认全开的话，哪天新加一个调用点忘了传，
   * SVN 仓库上就会静默出现一个直连 git 的菜单项——而 `tsc` 覆盖 `src/`，
   * 必填能让它在编译期就报出来。
   */
  caps: Capabilities
}

/** 一次可以直接发出去的后端调用。 */
export interface CommitCommandPlan {
  command: string
  args: Record<string, unknown>
}

/** git 默认的 7 位缩写。短于 7 位的原样返回。 */
export function shortHash(id: string): string {
  return id.slice(0, 7)
}

/**
 * 「Copy commit info」的正文。
 *
 * 排版照着 `git show` 的头部走：贴进 issue 或聊天窗口时一眼能认出是什么。
 * hash 用完整的——缩写换个仓库、换个时间点都可能不再唯一。
 */
export function formatCommitInfo(commit: CommitNode): string {
  // git show 的 Date: 是作者时间；svn 节点时间未知时 time 是借来排序的，复制出去会被当成真实时间。
  // 两样都由 commitDateText 处理
  return [
    `commit ${commit.id}`,
    `Author: ${commitAuthorText(commit)}`,
    `Date:   ${commitDateText(commit)}`,
    '',
    commit.message,
  ].join('\n')
}

/**
 * 生成 graph 行的右键菜单。
 *
 * 返回的是**描述**而不是带回调的菜单项：这一层不碰 React、不碰 invoke，
 * 顺序、置灰条件和确认文案都能直接单测——这三样恰恰是最容易改坏的部分。
 */
export function commitMenu(commit: CommitNode, ctx: CommitMenuContext): CommitMenuEntry[] {
  const short = shortHash(commit.id)
  const all: CommitMenuEntry[] = [
    { action: 'new-branch', label: 'New Branch Here…' },
    { action: 'new-tag', label: 'New Tag Here…' },
    {
      action: 'checkout',
      label: `Checkout ${short}…`,
      // 已经站在这条提交上时没有可做的事，但保留位置
      disabled: ctx.isHead,
      // 游离 HEAD 是这里最容易让人懵的后果：界面看着切过去了，
      // 之后的提交却不属于任何分支，切走就找不回来了
      confirm: `Checkout ${short}?\n\nThis leaves HEAD detached — new commits won't belong to any branch.`,
    },
    {
      action: 'cherry-pick',
      label: `Cherry Pick ${short}…`,
      confirm: `Cherry-pick ${short} onto the current branch?\n\n${commit.message}`,
    },
    {
      action: 'revert',
      label: `Revert ${short}…`,
      confirm: `Revert ${short}?\n\nThis adds a new commit that undoes:\n${commit.message}`,
    },
    { action: 'save-patch', label: 'Save as Patch…' },
    { action: 'copy-hash', label: 'Copy Commit Hash' },
    { action: 'copy-info', label: 'Copy Commit Info' },
  ]

  // 逐项独立判断，不是「一关全关」——将来 SVN 后端可能只关掉其中一部分。
  const enabled: Record<string, boolean> = {
    'new-tag': ctx.caps.tags,
    'cherry-pick': ctx.caps.cherryPick,
    'save-patch': ctx.caps.patches,
  }
  const menu = all.filter((e) => enabled[e.action] ?? true)
  // 「仅本地」只在 SVN 混合仓库里有意义；SVN 节点和基线 commit 不是工作分支上的本地提交，改了也没用
  // （后端还会再查一遍是否在当前分支、是否已在基线里）
  if (ctx.caps.vcs === 'svn' && isLocalCommit(commit)) {
    if (commit.localOnly) {
      menu.push({ action: 'local-only-off', label: '取消「仅本地」…' })
      menu.push({ action: 'local-only-split', label: '拆出部分文件上服务器…' })
    } else {
      menu.push({ action: 'local-only-on', label: '标为「仅本地」…' })
      // 仅本地的提交不参与按组提交，不给入口
      const group = parseGroup(commit.message.split('\n')[0])
      if (group !== UNGROUPED) menu.push({ action: 'group-commit', label: `按组提交「${group}」…` })
    }
  }
  return menu
}

/** 工作分支上的本地提交：不是 SVN 节点，也不是基线 commit（单值或混合）。 */
function isLocalCommit(c: CommitNode): boolean {
  return c.svnRev === undefined && c.baselineRev === undefined && c.baselineFloor === undefined
}

/**
 * 把菜单项翻译成一次后端调用。
 *
 * 返回 `null` 表示这一项还缺参数（要先弹输入框或存盘框）或者根本不走后端
 * （复制类）——调用方自己处理，不要在这一层瞎猜。
 */
export function planCommitCommand(
  action: CommitAction,
  commit: CommitNode,
): CommitCommandPlan | null {
  switch (action) {
    case 'checkout':
      // 一律用完整 hash：短 hash 在大仓库里可能撞上，git 会拒绝
      return { command: 'checkout', args: { rev: commit.id } }
    case 'cherry-pick':
      return { command: 'cherry_pick', args: { rev: commit.id } }
    case 'revert':
      return { command: 'revert', args: { rev: commit.id } }
    default:
      return null
  }
}
