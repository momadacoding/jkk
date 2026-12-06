import { useCallback, useEffect, useRef, useState } from 'react'
import { useFocusTrap } from './useFocusTrap'
import { WarnGlyph } from './ConfirmDialog'
import type { UnfinishedSync } from '../engine/svnJournal'
import type { SvnConflict } from '../engine/svnConflicts'
import {
  abortLabel,
  continueFailure,
  describeRecovery,
  describeStrandedEdits,
  type RecoveryConflicts,
  type StrandedEdits,
} from '../engine/syncRecovery'
import { createSingleFlight } from '../engine/singleFlight'

export type RecoveryChoice = 'syncContinue' | 'syncAbort'

const ignoreEscape = () => {}

interface Props {
  unfinished: UnfinishedSync
  /** 执行所选的那一步。失败时抛错：框不关，显示原因（与 ConfirmDialog 出错时一样）。 */
  onChoose: (choice: RecoveryChoice) => Promise<void>
  /**
   * 读工作副本里的 SVN 冲突（`svnUpdateConflicts`）。组件不直接 invoke（AGENTS.md §7.5），
   * 做法同 `SvnConflictsRequest.load`。不传就不列冲突，只有原文。
   */
  loadConflicts?: () => Promise<SvnConflict[]>
  /**
   * 停住期间被别的程序改过的 git 管的文件（设计 2026-12-05 §5.5）。RepoTab 收到 `repo-changed` 时查
   * （`svnSyncStrandedEdits`），没有时为 null。
   */
  strandedEdits?: StrandedEdits | null
}

/**
 * 读冲突，同一时间只跑一轮（`createSingleFlight`，设计 2026-12-05 §5.4：要跑一遍全量 `svn status`）。
 * 跑着时又来的（窗口获焦、「继续」失败）等这一轮完再补跑一轮，拿到的总是触发之后的现场。
 */
function useConflictReader(loadConflicts: Props['loadConflicts']) {
  const [read, setRead] = useState<RecoveryConflicts>(null)
  const load = useRef(loadConflicts)
  load.current = loadConflicts
  const alive = useRef(true)
  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])
  const [flights] = useState(createSingleFlight)

  const reload = useCallback(async (): Promise<RecoveryConflicts> => {
    const r = await flights.run('conflicts', async (): Promise<RecoveryConflicts> => {
      const fn = load.current
      if (!fn) return null
      try {
        return await fn()
      } catch (err) {
        // 读失败不挡路：清单退回到原文里（详情展开），按钮照样能点
        console.warn('恢复框读 SVN 冲突失败：', err)
        return 'failed'
      }
    })
    if (alive.current) setRead(r)
    return r
  }, [flights])

  return { read, reload }
}

/**
 * 「更新」停在服务器原版上时的阻塞式恢复框（2026-11-30 事故）。
 *
 * 没有取消、关闭，Esc 也不关（用户 2026-11-30 确认不给「稍后处理」）：这时工作区不是用户的分支，
 * jkk 里也没有别的事能做，工具栏本来就被 `svnSyncBlockedReason` 禁用了。框只在记录清掉、或工作区
 * 回到分支上之后由调用方撤掉。
 *
 * 分三层（设计 2026-12-05 §5.4）：要做什么（停在冲突上时连冲突一起列出，窗口获焦时重读）、
 * 改动在哪（普通说明色）、详情（上次失败的原文，冲突停住时默认折叠）。
 */
export default function SyncRecoveryDialog({ unfinished, onChoose, loadConflicts, strandedEdits }: Props) {
  const boxRef = useRef<HTMLDivElement>(null)
  const [busy, setBusy] = useState<RecoveryChoice | null>(null)
  const [error, setError] = useState<string | null>(null)
  // Esc 故意什么都不做：这个框没有「关掉」这个出口（见组件说明）。显式传一个空回调，
  // 而不是省略：`dialogGuards.test.ts` 要求每个框都想清楚 Esc 做什么
  useFocusTrap(boxRef, ignoreEscape)
  const { read, reload } = useConflictReader(loadConflicts)
  const model = describeRecovery(unfinished, read)

  // 不论停住的原因都读：上次「继续」因为别的原因失败时，记录里的错误码变了，冲突却还在（2026-12-06
  // 真实窗口验证）。用户去 TortoiseSVN 解决、切回 jkk：窗口获焦时重读，列表随之变短
  useEffect(() => {
    void reload()
    // 切回来时上一次的错误（「还有 2 处冲突没处理」）可能已经不对了，与刚读到的清单打架：收起，
    // 原文还在「详情」里（独立 review L4）
    const onFocus = () => {
      setError(null)
      void reload()
    }
    window.addEventListener('focus', onFocus)
    return () => window.removeEventListener('focus', onFocus)
  }, [reload])

  const choose = async (choice: RecoveryChoice) => {
    if (busy) return
    setBusy(choice)
    setError(null)
    try {
      await onChoose(choice)
    } catch (err) {
      // 先重读，第 1 层刷新；又是冲突时错误只说还有几处（`continueFailure`）
      setError(continueFailure(err, await reload()))
    } finally {
      setBusy(null)
    }
  }
  // 框里正显示这次的错误时，详情折起来：两处是同一段原文（2026-12-06 真实窗口验证）
  const detailsOpen = !!model.lastFailure?.open && !error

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
          {/* 第 1 层、紧跟标题：正在发生的事比停住的原因更急——不先让那个程序停下，处理完冲突点「继续」也会被拦 */}
          {strandedEdits && strandedEdits.files.length > 0 && (
            <div className="dlg-warning recovery-edited" role="alert">
              {describeStrandedEdits(strandedEdits)}
            </div>
          )}
          {model.conflicts && model.conflicts.length > 0 && (
            <ul className="recovery-conflicts" aria-label="要处理的冲突">
              {model.conflicts.map((c) => (
                <li key={c.path}>
                  <div className="recovery-conflict-path">{c.path}</div>
                  <div className="recovery-conflict-note">{c.note}</div>
                </li>
              ))}
            </ul>
          )}
          <div className="recovery-wip">{model.wip}</div>
          {model.lastFailure && (
            // 默认开合变了（比如冲突读失败、要看原文了）就按新的默认重来
            <Details
              key={`${unfinished.lastError?.at}:${detailsOpen}`}
              title={`详情（上次失败 ${model.lastFailure.when}）`}
              message={model.lastFailure.message}
              defaultOpen={detailsOpen}
            />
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

/**
 * 可折叠的原文。开合由 state 管、关着时正文不渲染，理由同 `FollowReportDialog` 的 `Section`：
 * useFocusTrap 挑 Tab 落点时会挑中关着的 `<details>` 里的东西，`<summary>` 带 tabIndex 才进得了选择器。
 */
function Details({ title, message, defaultOpen }: { title: string; message: string; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <details className="recovery-details" open={open}>
      <summary
        tabIndex={0}
        onClick={(e) => {
          e.preventDefault()
          setOpen((o) => !o)
        }}
      >
        {title}
      </summary>
      {open && <div className="dialog-message">{message}</div>}
    </details>
  )
}
