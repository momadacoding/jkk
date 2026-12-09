import type { Capabilities } from './capabilities'

export type ToolbarAction = 'fetch' | 'pull' | 'push' | 'stash'

/** 工具栏按钮的完整顺序。顺序即肌肉记忆，不要改。 */
const ALL_ACTIONS: ToolbarAction[] = ['fetch', 'pull', 'push', 'stash']

/**
 * 按后端能力裁剪工具栏按钮，保持原顺序。
 *
 * `fetch` / `pull` / `push` 都直连 git remote，且**没有**进 `trait Vcs` 的接缝。
 * SVN 工作副本上它们要么报「没有远程」，要么对着一个别人留下的 remote 真的动起来。
 * `stash` 是本地 git 操作，两种模式下都留着（§16 Phase 1 验收）。
 */
export function visibleToolbarActions(caps: Capabilities): ToolbarAction[] {
  return ALL_ACTIONS.filter((a) => caps.remotes || a === 'stash')
}

export interface ToolbarPlan {
  /** 动作的名字（`Fetch` / `Fetch all`）。按钮上始终显示普通动作的；变体的写进悬停说明。 */
  label: string
  /** 要 invoke 的 Tauri 命令名。 */
  command: string
  /** 除 path 之外的参数。 */
  args: Record<string, unknown>
  /** 非空时先弹确认框，文案即此字符串。 */
  confirm: string | null
  /**
   * 按钮的悬停说明，按不按 Ctrl 都一样。按住 Ctrl 时按钮外观不变——文字一变按钮就变宽，
   * 鼠标下面就换成了别的按钮——所以变体只能靠这里写出「Ctrl+点击」做什么来发现。
   */
  title: string
}

/** 悬停说明：第一行普通点击做什么，第二行 Ctrl+点击 做哪个变体。 */
const tip = (plain: string, variant: string, variantDoes: string) =>
  `${plain}\nCtrl+点击：${variant}，${variantDoes}`

/**
 * 把「哪个按钮 + 有没有按 Ctrl」翻译成一次具体的后端调用。
 *
 * 抽成纯函数是为了可测：本仓库没有 jsdom，组件跑不起来，
 * 但这段分支逻辑恰恰是最容易写错的部分。
 */
export function planToolbarAction(
  action: ToolbarAction,
  ctrl: boolean,
  branch: string,
): ToolbarPlan {
  switch (action) {
    case 'fetch':
      return {
        label: ctrl ? 'Fetch all' : 'Fetch',
        command: 'fetch',
        args: { all: ctrl },
        confirm: null,
        title: tip('从远程取回新提交，不动本地分支', 'Fetch all', '取回所有远程和 tag'),
      }
    case 'pull':
      return {
        label: ctrl ? 'Pull (rebase)' : 'Pull',
        command: 'pull',
        args: { rebase: ctrl },
        confirm: null,
        title: tip('拉取上游的新提交到当前分支', 'Pull (rebase)', '用 rebase 接上上游'),
      }
    case 'push':
      return {
        label: ctrl ? 'Force push' : 'Push',
        command: 'push',
        args: { force: ctrl },
        // 工具栏上唯一可能覆盖远程历史的动作，值得拦一道
        confirm: ctrl
          ? `Force-push ${branch}? This can overwrite commits on the remote.`
          : null,
        title: tip('推送当前分支到上游', 'Force push', '强制推送，推之前先确认'),
      }
    case 'stash':
      // 默认连新增文件一起收（第 99 号 issue）：「收起改动」就该是全部改动，落下的新增文件
      // 切分支、修 bug 时很容易混进别的提交。Ctrl 留给少数只想收已跟踪文件的时候
      return {
        label: ctrl ? 'Stash tracked' : 'Stash',
        command: 'stash_push',
        args: { message: null, includeUntracked: !ctrl },
        confirm: null,
        title: tip(
          '收起所有改动，包括新增文件；被 .gitignore 忽略的不收',
          'Stash tracked',
          '只收已跟踪文件，新增文件留在磁盘上',
        ),
      }
  }
}

/**
 * 「更新」（sync_in）按钮只在 SVN 混合仓库上出现。
 *
 * 它不进 `ToolbarAction`：那一组是「一个 invoke 走完」的 git 远程操作，
 * 而更新要先预览、再确认、结局可能是冲突，由 RepoTab 编排。
 */
export function showsSvnUpdate(caps: Capabilities): boolean {
  return caps.vcs === 'svn'
}

/** 「交付」（sync_out）按钮，与「更新」同一条件（由 RepoTab 编排，不进 `ToolbarAction`）。 */
export function showsSvnDeliver(caps: Capabilities): boolean {
  return caps.vcs === 'svn'
}
