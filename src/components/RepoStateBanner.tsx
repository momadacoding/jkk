import type { OperationControls } from '../engine/conflicts'

interface RepoStateBannerProps {
  /** `repoStateBanner` 算好的文案 */
  text: string
  /**
   * 跳到第一个冲突文件；`null` 表示没有冲突可跳，横幅只是一段文字。
   * 有冲突时横幅是最显眼的位置，只显示数字却点不动，用户还得自己去找（第 50 条）。
   */
  onOpenConflict: (() => void) | null
  /** `operationControls` 算好的 Continue / Abort；不传或 null 时不显示这两个按钮（第 51 条）。 */
  controls?: OperationControls | null
  /** 收尾命令在途：两个按钮都不可用，免得连点对同一个操作跑两次 */
  busy?: boolean
  onContinue?: () => void
  onAbort?: () => void
}

/** merge / rebase / cherry-pick / revert 进行中的顶部横幅。 */
export function RepoStateBanner({ text, onOpenConflict, controls, busy = false, onContinue, onAbort }: RepoStateBannerProps) {
  const label = onOpenConflict
    ? (
        <button
          type="button"
          className="banner-state-link"
          title="打开 Local Changes，选中第一个冲突文件"
          onClick={onOpenConflict}
        >
          {text}
        </button>
      )
    : <span>{text}</span>
  return (
    <div className="banner-state">
      {label}
      {controls && onContinue && onAbort && (
        <span className="banner-state-actions">
          <button
            type="button"
            disabled={busy || controls.continueBlocked !== null}
            title={controls.continueBlocked ?? controls.continueTitle}
            onClick={onContinue}
          >
            {controls.continueLabel}
          </button>
          <button
            type="button"
            className="danger"
            disabled={busy || controls.abortBlocked !== null}
            title={controls.abortBlocked ?? undefined}
            onClick={onAbort}
          >
            {controls.abortLabel}
          </button>
        </span>
      )}
    </div>
  )
}
