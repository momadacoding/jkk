import { useCallback, useEffect, useState } from 'react'
import { askConfirm } from '../engine/confirm'
import type { CommandContext } from '../engine/customCommands'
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

/**
 * 跟踪 Ctrl 是否按下。
 *
 * 必须在 blur 时强制复位：按着 Ctrl 切走窗口再切回来，keyup 事件不会送到
 * 本窗口，按钮会永久卡在变体状态上——用户会在毫不知情的情况下强推。
 */
export function useCtrlHeld(): boolean {
  const [held, setHeld] = useState(false)
  useEffect(() => {
    const down = (e: KeyboardEvent) => { if (e.key === 'Control') setHeld(true) }
    const up = (e: KeyboardEvent) => { if (e.key === 'Control') setHeld(false) }
    const reset = () => setHeld(false)
    window.addEventListener('keydown', down)
    window.addEventListener('keyup', up)
    window.addEventListener('blur', reset)
    return () => {
      window.removeEventListener('keydown', down)
      window.removeEventListener('keyup', up)
      window.removeEventListener('blur', reset)
    }
  }, [])
  return held
}

interface ToolbarProps {
  /** 当前分支名，来自 state.head。 */
  branch: string
  upstream: UpstreamInfo | null
  /** 执行一次工具栏动作；由 RepoTab 负责 invoke 与刷新。 */
  onRun: (command: string, args: Record<string, unknown>) => Promise<void>
  /** 自定义命令的占位符取值来源；未打开仓库时 worktree 为 null。 */
  commandContext: CommandContext
  /** 后端能力。不支持远程的后端不渲染 fetch/pull/push。 */
  capabilities: Capabilities
  /** SVN 混合仓库的「更新」（sync_in）。预览、确认、执行都由 RepoTab 编排。 */
  onSvnUpdate?: () => Promise<void>
  /** SVN 混合仓库的「交付」（sync_out）。同上，由 RepoTab 编排。 */
  onSvnDeliver?: () => Promise<void>
  /** 非空时「更新」「交付」都禁用，值作悬停说明（`svnSyncBlockedReason`）。 */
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
}

export function Toolbar({
  branch,
  upstream,
  onRun,
  commandContext,
  capabilities,
  onSvnUpdate,
  onSvnDeliver,
  svnBlockedReason = null,
  onCheckBaseline,
  checkBlockedReason = null,
  onOpenHooks,
  onOpenExtensions,
}: ToolbarProps) {
  const ctrl = useCtrlHeld()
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
  const [busy, setBusy] = useState<ToolbarAction | null>(null)
  const [updating, setUpdating] = useState(false)
  const [delivering, setDelivering] = useState(false)
  // 更新与交付同一时间只走一个（流程层的 running 也拦着，这里让按钮看得出来）
  const svnBusy = updating || delivering

  const run = useCallback(async (action: ToolbarAction) => {
    const plan = planToolbarAction(action, ctrl, branch)
    if (plan.confirm && !(await askConfirm(plan.confirm, 'Force push'))) return
    setBusy(action)
    try {
      await onRun(plan.command, plan.args)
    } finally {
      setBusy(null)
    }
  }, [ctrl, branch, onRun])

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
          onClick={() => {
            setUpdating(true)
            void onSvnUpdate().finally(() => setUpdating(false))
          }}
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
          onClick={() => {
            setDelivering(true)
            void onSvnDeliver().finally(() => setDelivering(false))
          }}
          data-action="svn-deliver"
        >
          {delivering ? '…' : '交付'}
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
        const plan = planToolbarAction(action, ctrl, branch)
        const count = badge(action)
        // 按钮上始终是普通动作的名字，按 Ctrl 只换色、在下方挂一个小标签（plan.tag）：
        // 文字不变按钮就不变宽，鼠标停着不动按住 Ctrl 再点，点到的还是原来那个按钮。
        // 执行中的「…」和名字叠在同一格里排版，转圈时按钮也不缩
        const name = planToolbarAction(action, false, branch).label
        const shown = busy === action ? '…' : name
        const texts = [name, '…']
        return (
          <button
            key={action}
            className={`toolbar-button${ctrl ? ' variant' : ''}`}
            disabled={busy !== null}
            title={plan.title ?? undefined}
            aria-label={plan.label}
            onClick={() => void run(action)}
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
            {plan.tag && (
              <span className="toolbar-keytip" aria-hidden>
                {plan.tag}
              </span>
            )}
          </button>
        )
      })}
      <span className="toolbar-spacer" />
      <CustomCommandBar context={commandContext} />
    </div>
  )
}
