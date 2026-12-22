import { useCallback, useEffect, useState } from 'react'
import { askConfirm } from '../engine/confirm'
import type { CommandContext } from '../engine/customCommands'
import type { CustomCommandsApi } from '../store/customCommandsStore'
import type { UpstreamInfo } from '../engine/types'
import {
  planToolbarAction,
  showsSvnDeliver,
  showsSvnUpdate,
  visibleToolbarActions,
  type ToolbarAction,
} from '../engine/toolbarActions'
import type { Capabilities } from '../engine/capabilities'
import { ContextMenu, useContextMenu, type MenuItem } from './ContextMenu'
import { CustomCommandBar } from './CustomCommandBar'
import { ActivityChip } from './FeedbackLayer'

interface ToolbarProps {
  /** 当前分支名，来自 state.head。 */
  branch: string
  upstream: UpstreamInfo | null
  /** 执行一次工具栏动作；由 RepoTab 负责 invoke 与刷新。 */
  onRun: (command: string, args: Record<string, unknown>) => Promise<unknown>
  /** 自定义命令的占位符取值来源；未打开仓库时 worktree 为 null。 */
  commandContext: CommandContext
  /** 后端能力。不支持远程的后端不渲染 fetch/pull/push。 */
  capabilities: Capabilities
  /** SVN 混合仓库的「更新」（sync_in）。预览、确认、执行都由 RepoTab 编排。 */
  onSvnUpdate?: () => Promise<void>
  /** SVN 混合仓库的「交付」（sync_out）。同上，由 RepoTab 编排。 */
  onSvnDeliver?: () => Promise<void>
  /**
   * SVN 混合仓库的「按组提交…」（计划 2026-12-17-svn-group-commit-pr1）。只打开框，预检、提交都在框里，
   * 所以不进 `ToolbarRunner` 的执行中状态。
   */
  onSvnGroupCommit?: () => void
  /** 非空时「更新」「交付」「按组提交…」都禁用，值作悬停说明（`svnSyncBlockedReason`）。 */
  svnBlockedReason?: string | null
  /**
   * 「SVN ▾」菜单里的「体检基线…」。原来是同步正常时常驻在顶部的一行，挪到这里：正常时界面上
   * 不该有让人以为出了事的东西（设计 2026-11-25 §7）。没传时不渲染这一项。
   */
  onCheckBaseline?: () => void
  /** 非空时「体检基线…」置灰，值作悬停说明（`manualCheckBlockedReason`）。 */
  checkBlockedReason?: string | null
  /** 「SVN ▾」菜单里的「TortoiseSVN 钩子…」。没传时不渲染这一项。 */
  onOpenHooks?: () => void
  /**
   * 「SVN ▾」菜单里的「纳入更多扩展名…」（计划 2026-12-03）。没传时不渲染这一项；同步没收尾时
   * （`svnBlockedReason` 非空）置灰：纳入会移动基线，与「更新」「交付」同一道门。
   */
  onOpenExtensions?: () => void
  /**
   * 外部的执行器（RepoTab 里调一次 `useToolbarRunner`，同时交给命令面板）。传了就用它：
   * 面板里执行 Push 时按钮同样显示执行中、同样置灰，两边不会并发。没传就用组件自己的。
   */
  runner?: ToolbarRunner
  /** 自定义命令（RepoTab 里只读一份，同时交给命令面板，两边列表一致）。 */
  customCommands: CustomCommandsApi
  /**
   * 停掉本仓库正在跑的远程命令（后端 `cancel_remote_ops`）。传了才在 Fetch / Pull / Push
   * 执行中显示「停止」。停下之后那次执行照常以错误结束，由执行它的一方报错、刷新。
   */
  /** 返回后端停到了几个；0 表示点得太早，命令还没到后端（见 `cancel_remote_ops`） */
  onCancel?: () => Promise<number>
  /** 「进行中」胶囊只显示这个仓库的事（仓库路径，同 `scopedFeedback`）。 */
  activityScope?: string
}

/** 会连远程、能被「停止」的动作。stash 是本地操作，不在其列。 */
const REMOTE_ACTIONS: ReadonlySet<ToolbarAction> = new Set(['fetch', 'pull', 'push'])

/** 工具栏动作的执行器：确认框、执行中状态、真正的调用。 */
export interface ToolbarRunner {
  busy: ToolbarAction | null
  updating: boolean
  delivering: boolean
  /** 含 Force push 的确认框；不同意就什么都不做。 */
  run: (action: ToolbarAction, ctrl: boolean) => Promise<void>
  svnUpdate: () => Promise<void>
  svnDeliver: () => Promise<void>
}

/**
 * 工具栏按钮和命令面板共用的执行器。定义在这个文件里是有意的：原生确认框 `askConfirm`
 * 只许出现在 `Toolbar.tsx`（`dialogGuards.test.ts`），面板经由这里执行 Force push 才会照样被问一句。
 */
export function useToolbarRunner(opts: {
  branch: string
  onRun: (command: string, args: Record<string, unknown>) => Promise<unknown>
  onSvnUpdate?: () => Promise<void>
  onSvnDeliver?: () => Promise<void>
}): ToolbarRunner {
  const { branch, onRun, onSvnUpdate, onSvnDeliver } = opts
  const [busy, setBusy] = useState<ToolbarAction | null>(null)
  const [updating, setUpdating] = useState(false)
  const [delivering, setDelivering] = useState(false)

  /**
   * 变体只看触发那一下有没有按着 Ctrl（`e.ctrlKey`），不另记「Ctrl 按下了」的状态：
   * 按钮上看不出 Ctrl 状态，记下的状态一旦因为 keyup 丢失而卡住（按着 Ctrl 切走窗口、
   * keyup 被原生确认框吃掉），普通点击就会在毫不知情的情况下跑成变体。
   */
  const run = useCallback(async (action: ToolbarAction, ctrl: boolean) => {
    const plan = planToolbarAction(action, ctrl, branch)
    if (plan.confirm && !(await askConfirm(plan.confirm, 'Force push'))) return
    setBusy(action)
    try {
      await onRun(plan.command, plan.args)
    } finally {
      setBusy(null)
    }
  }, [branch, onRun])

  const svnUpdate = useCallback(async () => {
    if (!onSvnUpdate) return
    setUpdating(true)
    try {
      await onSvnUpdate()
    } finally {
      setUpdating(false)
    }
  }, [onSvnUpdate])

  const svnDeliver = useCallback(async () => {
    if (!onSvnDeliver) return
    setDelivering(true)
    try {
      await onSvnDeliver()
    } finally {
      setDelivering(false)
    }
  }, [onSvnDeliver])

  return { busy, updating, delivering, run, svnUpdate, svnDeliver }
}

export function Toolbar({
  branch,
  upstream,
  onRun,
  commandContext,
  capabilities,
  onSvnUpdate,
  onSvnDeliver,
  onSvnGroupCommit,
  svnBlockedReason = null,
  onCheckBaseline,
  checkBlockedReason = null,
  onOpenHooks,
  onOpenExtensions,
  runner,
  customCommands,
  onCancel,
  activityScope,
}: ToolbarProps) {
  // 两个都无条件调用（hook 不能按条件调）；传了外部执行器就只用外部那个
  const own = useToolbarRunner({ branch, onRun, onSvnUpdate, onSvnDeliver })
  const { busy, updating, delivering, run, svnUpdate, svnDeliver } = runner ?? own
  // 这一次执行已经点过「停止」：按钮置灰，不重复发。执行一结束就复位，下一次重新可点
  const [stopping, setStopping] = useState(false)
  useEffect(() => {
    if (busy === null) setStopping(false)
  }, [busy])
  const stoppable = busy !== null && REMOTE_ACTIONS.has(busy) && onCancel !== undefined
  const { menu: svnMenu, openAt: openSvnMenu, close: closeSvnMenu } = useContextMenu()
  const svnMenuItems: MenuItem[] = [
    ...(onCheckBaseline
      ? [{
          label: '体检基线…',
          onSelect: onCheckBaseline,
          disabled: checkBlockedReason !== null,
          title: checkBlockedReason ?? '拿基线和 SVN 服务器逐个文件核对',
        }]
      : []),
    ...(onOpenHooks ? [{ label: 'TortoiseSVN 钩子…', onSelect: onOpenHooks }] : []),
    ...(onOpenExtensions
      ? [{
          label: '纳入更多扩展名…',
          onSelect: onOpenExtensions,
          disabled: svnBlockedReason !== null,
          title: svnBlockedReason ?? '让白名单目录里更多扩展名的文件（如 .md）也归 jkk 管',
        }]
      : []),
  ]
  // 更新与交付同一时间只走一个（流程层的 running 也拦着，这里让按钮看得出来）
  const svnBusy = updating || delivering

  /** Pull 显示落后数、Push 显示领先数；没有上游就不显示。 */
  const badge = (action: ToolbarAction): number => {
    if (!upstream?.upstream) return 0
    if (action === 'pull') return upstream.behind
    if (action === 'push') return upstream.ahead
    return 0
  }

  return (
    <div className="toolbar">
      <span className="toolbar-branch" title={upstream?.upstream ?? 'no upstream'}>
        ⎇ {branch}
      </span>
      <span className="toolbar-sep" />
      {showsSvnUpdate(capabilities) && onSvnUpdate && (
        <button
          className="toolbar-button"
          disabled={busy !== null || svnBusy || svnBlockedReason !== null}
          title={svnBlockedReason ?? undefined}
          onClick={() => void svnUpdate()}
          data-action="svn-update"
        >
          {updating ? '…' : '更新'}
        </button>
      )}
      {showsSvnDeliver(capabilities) && onSvnDeliver && (
        <button
          className="toolbar-button"
          disabled={busy !== null || svnBusy || svnBlockedReason !== null}
          title={svnBlockedReason ?? undefined}
          onClick={() => void svnDeliver()}
          data-action="svn-deliver"
        >
          {delivering ? '…' : '交付'}
        </button>
      )}
      {showsSvnDeliver(capabilities) && onSvnGroupCommit && (
        <button
          className="toolbar-button"
          disabled={busy !== null || svnBusy || svnBlockedReason !== null}
          title={svnBlockedReason ?? '只把一组本地提交（说明以 [组名] 开头）改到的内容提交到 SVN'}
          onClick={onSvnGroupCommit}
          data-action="svn-group-commit"
        >
          按组提交…
        </button>
      )}
      {showsSvnUpdate(capabilities) && svnMenuItems.length > 0 && (
        <button
          className="toolbar-button"
          onClick={(e) => {
            // 菜单贴着按钮左下角弹出，不跟着鼠标落点
            const r = e.currentTarget.getBoundingClientRect()
            openSvnMenu(r.left, r.bottom, svnMenuItems)
          }}
          data-action="svn-menu"
        >
          SVN ▾
        </button>
      )}
      <ContextMenu menu={svnMenu} onClose={closeSvnMenu} />
      {visibleToolbarActions(capabilities).map((action) => {
        const plan = planToolbarAction(action, false, branch)
        const count = badge(action)
        // 按住 Ctrl 时按钮外观完全不变：文字一变按钮就变宽、后面的按钮挪位，鼠标停着不动
        // 按住 Ctrl 再点会点到旁边那个。Ctrl+点击做什么写在悬停说明里（plan.title）。
        // 执行中的「…」和名字叠在同一格里排版，转圈时按钮也不缩
        const shown = busy === action ? '…' : plan.label
        const texts = [plan.label, '…']
        return (
          <button
            key={action}
            className="toolbar-button"
            disabled={busy !== null}
            title={plan.title}
            onClick={(e) => void run(action, e.ctrlKey)}
            data-action={action}
          >
            <span className="toolbar-label">
              {texts.map((t) => (
                <span
                  key={t}
                  className={t === shown ? undefined : 'toolbar-label-ghost'}
                  aria-hidden={t === shown ? undefined : true}
                >
                  {t}
                </span>
              ))}
            </span>
            {count > 0 && (
              <span className="toolbar-badge">
                {action === 'pull' ? '↓' : '↑'}&thinsp;{count}
              </span>
            )}
          </button>
        )
      })}
      <span className="toolbar-spacer" />
      {/* 放在弹性空白之后：出现、消失都不会挪动左边任何按钮；离执行中的按钮远，双击不会误点 */}
      {stoppable && (
        <button
          className="toolbar-button toolbar-stop"
          disabled={stopping}
          title={'结束正在跑的 git。已经完成的部分不会撤销：\npush 可能已经到了远程，pull 可能已经取回'}
          onClick={() => {
            if (!onCancel) return
            setStopping(true)
            // 一个都没停到（点得太早，或请求失败）就恢复可点：不然命令真跑起来卡住时再也停不了
            onCancel().then(
              (n) => { if (n === 0) setStopping(false) },
              () => setStopping(false),
            )
          }}
          data-action="cancel-remote"
        >
          {stopping ? '停止中…' : '■ 停止'}
        </button>
      )}
      {/* 「进行中」胶囊（计划 2026-12-22-ui-feedback）：同样放在弹性空白之后，出现、消失不挪左边的按钮 */}
      <ActivityChip scope={activityScope} />
      <CustomCommandBar context={commandContext} custom={customCommands} />
    </div>
  )
}
