import { useRef, useState } from 'react'
import { useFocusTrap } from './useFocusTrap'
import { WarnGlyph } from './ConfirmDialog'
import { toErrorMessage } from '../engine/errors'
import type { UnfinishedSync } from '../engine/svnJournal'
import { abortLabel, describeRecovery } from '../engine/syncRecovery'

export type RecoveryChoice = 'syncContinue' | 'syncAbort'

const ignoreEscape = () => {}

interface Props {
  unfinished: UnfinishedSync
  /** 执行所选的那一步。失败时抛错：框不关，显示原因（与 ConfirmDialog 出错时一样）。 */
  onChoose: (choice: RecoveryChoice) => Promise<void>
}

/**
 * 「更新」停在服务器原版上时的阻塞式恢复框（2026-11-30 事故）。
 *
 * 没有取消、关闭，Esc 也不关（用户 2026-11-30 确认不给「稍后处理」）：这时工作区不是用户的分支，
 * jkk 里也没有别的事能做，工具栏本来就被 `svnSyncBlockedReason` 禁用了。框只在记录清掉、或工作区
 * 回到分支上之后由调用方撤掉。
 */
export default function SyncRecoveryDialog({ unfinished, onChoose }: Props) {
  const boxRef = useRef<HTMLDivElement>(null)
  const [busy, setBusy] = useState<RecoveryChoice | null>(null)
  const [error, setError] = useState<string | null>(null)
  // Esc 故意什么都不做：这个框没有「关掉」这个出口（见组件说明）。显式传一个空回调，
  // 而不是省略：`dialogGuards.test.ts` 要求每个框都想清楚 Esc 做什么
  useFocusTrap(boxRef, ignoreEscape)
  const model = describeRecovery(unfinished)

  const choose = async (choice: RecoveryChoice) => {
    if (busy) return
    setBusy(choice)
    setError(null)
    try {
      await onChoose(choice)
    } catch (err) {
      setError(toErrorMessage(err))
    } finally {
      setBusy(null)
    }
  }

  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog dialog-wide" role="alertdialog" aria-label={model.title}>
        <div className="dialog-body" tabIndex={0}>
          <div className="dlg-head">
            <span className="dlg-icon danger">
              <WarnGlyph />
            </span>
            <div>
              <div className="dialog-title">{model.title}</div>
              <div className="dialog-message">{model.next}</div>
            </div>
          </div>
          <div className="dlg-warning">{model.wip}</div>
          {model.lastFailure && (
            <div className="dlg-field">
              <span className="dlg-field-label">上次失败（{model.lastFailure.when}）</span>
              <div className="dialog-message">{model.lastFailure.message}</div>
            </div>
          )}
        </div>

        {error && <div className="dlg-warning dialog-error" tabIndex={0}>{error}</div>}

        {busy && (
          <div className="dlg-progress">
            <span className="dlg-spinner" />
            {busy === 'syncContinue' ? '正在继续这次更新…' : '正在放弃这次更新…'}
          </div>
        )}

        <div className="dialog-actions">
          <button disabled={!!busy} onClick={() => void choose('syncAbort')}>
            {abortLabel(unfinished)}
          </button>
          <button
            className="primary"
            autoFocus
            disabled={!!busy}
            onClick={() => void choose('syncContinue')}
          >
            继续
          </button>
        </div>
      </div>
    </div>
  )
}
