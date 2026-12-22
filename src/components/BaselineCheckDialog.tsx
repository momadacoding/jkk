import { useRef } from 'react'
import { describeHealth, healthNeedsRebuild, type Health } from '../engine/svnInit'
import { elapsedText } from '../store/feedbackStore'
import { CheckGlyph, WarnGlyph } from './ConfirmDialog'
import { Spinner, useNow } from './FeedbackLayer'
import { useFocusTrap } from './useFocusTrap'

/**
 * 体检基线框的三段：核对中、有结论、没能核对。`visible` 为假是「放到后台」：还在跑，框收起，
 * 工具栏胶囊里看得到；做完由右下角提示的「查看」再打开。
 */
export type BaselineCheckState =
  | { phase: 'running'; started: number; visible: boolean }
  | { phase: 'done'; health: Health; visible: boolean }
  | { phase: 'failed'; message: string; visible: boolean }

interface Props {
  state: BaselineCheckState
  /** 「放到后台」：框收起，核对继续。 */
  onHide: () => void
  onClose: () => void
  /** 结论是「基线在撒谎」时的出路：接着走重建自己的确认框。 */
  onRebuild: () => void
  /** 只给测试和布局复现页用：固定「已用」显示的时间。 */
  now?: number
}

/**
 * 手动体检基线（计划 2026-12-22-ui-feedback Task 1）。
 *
 * 原来点下去以后要等服务器核对完才弹结论框，这几秒到几十秒里界面毫无变化（用户反馈「点了没有
 * 反馈」）。现在点下去立刻打开，框里转圈、计时，可以放到后台。结论文案只来自 `describeHealth`，
 * 与向导那边同一份，不另写一套。
 */
export function BaselineCheckDialog({ state, onHide, onClose, onRebuild, now }: Props) {
  const boxRef = useRef<HTMLDivElement>(null)
  // 核对中按 Esc 是「放到后台」：关掉只会让人以为取消了，其实还在跑
  useFocusTrap(boxRef, () => (state.phase === 'running' ? onHide() : onClose()))
  // 核对中每半秒重画，「已用 N 秒」才会走；测试给了固定的 now 就不走
  const ticking = useNow(state.phase === 'running' && now === undefined)

  if (state.phase === 'running') {
    return (
      <div className="dialog-overlay">
        <div ref={boxRef} className="dialog dialog-wide" role="dialog" aria-busy="true">
          <div className="dialog-body" tabIndex={0}>
            <div className="dlg-head">
              <span className="dlg-icon working"><Spinner size={20} /></span>
              <div>
                <div className="dialog-title">正在体检基线</div>
                <div className="dialog-message">
                  拿基线和 SVN 服务器逐个文件核对。文件多、网络慢时要几十秒，可以放到后台，接着用 jkk。
                </div>
              </div>
            </div>
            <div className="fb-check-live">
              <Spinner />
              <span>正在联系 SVN 服务器并核对文件…</span>
              <span className="fb-dim">已用 {elapsedText(state.started, now ?? ticking)}</span>
            </div>
            <div className="fb-bar"><i /></div>
          </div>
          <div className="dialog-actions">
            <button className="primary" autoFocus onClick={onHide}>放到后台</button>
          </div>
        </div>
      </div>
    )
  }

  if (state.phase === 'failed') {
    return (
      <div className="dialog-overlay">
        <div ref={boxRef} className="dialog dialog-wide" role="dialog">
          <div className="dialog-body" tabIndex={0}>
            <div className="dlg-head">
              <span className="dlg-icon attention"><WarnGlyph /></span>
              <div>
                <div className="dialog-title">没能完成体检</div>
                <div className="dialog-message">这次没核对成，不代表基线有问题。</div>
              </div>
            </div>
            <div className="dlg-warning">{state.message}</div>
          </div>
          <div className="dialog-actions">
            <button className="primary" autoFocus onClick={onClose}>知道了</button>
          </div>
        </div>
      </div>
    )
  }

  const n = describeHealth(state.health)
  // 报「基线在撒谎」时必须就地给出路：那个结论只在 revision 对得上时出现，
  // 而重建按钮挂在失同步横幅上，那时横幅不在（判据见 `healthNeedsRebuild`）
  const rebuild = healthNeedsRebuild(state.health)
  const error = n.tone === 'error'
  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog dialog-wide" role="dialog">
        <div className="dialog-body" tabIndex={0}>
          <div className="dlg-head">
            <span className={n.tone === 'ok' ? 'dlg-icon ok' : error ? 'dlg-icon danger' : 'dlg-icon attention'}>
              {n.tone === 'ok' ? <CheckGlyph /> : <WarnGlyph />}
            </span>
            <div>
              <div className="dialog-title">{n.title}</div>
              <div className="dialog-message">
                {error ? '下面这些文件，基线记的内容与服务器上的不一致：' : n.detail}
              </div>
            </div>
          </div>
          {/* `Lying` 的文件清单走红底警告条：「基线在撒谎」与普通说明不是一个分量 */}
          {error && <div className="dlg-warning">{n.detail}</div>}
        </div>
        <div className="dialog-actions">
          {rebuild && <button onClick={onClose}>先不管</button>}
          <button className="primary" autoFocus onClick={rebuild ? onRebuild : onClose}>
            {rebuild ? '重建基线' : '知道了'}
          </button>
        </div>
      </div>
    </div>
  )
}
