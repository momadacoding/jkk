/**
 * 统一操作反馈的两个可见部分（计划 2026-12-22-ui-feedback）：
 * - `ActivityChip`：工具栏右端的「进行中」胶囊。没有活时不占位；做完闪一下勾。
 * - `ToastLayer`：右下角的结局提示。整个应用挂一份（`App.tsx`）。
 * 状态都在 `store/feedbackStore.ts`。
 */
import { useEffect, useState, useSyncExternalStore } from 'react'
import { clip, elapsedText, feedback, inScope, type FeedbackSnapshot } from '../store/feedbackStore'
import { basename, samePath } from '../engine/path'

function useFeedback(): FeedbackSnapshot {
  return useSyncExternalStore(feedback.subscribe, feedback.snapshot)
}

/** 有事在跑时每半秒重画一次，「已用 N 秒」才会走。 */
export function useNow(running: boolean): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!running) return
    setNow(Date.now())
    const t = window.setInterval(() => setNow(Date.now()), 500)
    return () => window.clearInterval(t)
  }, [running])
  return now
}

export function Spinner({ size = 12 }: { size?: number }) {
  return <span className="fb-spin" style={{ width: size, height: size }} aria-hidden />
}

function CheckMark() {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden>
      <path d="M3 8.5 6.5 12 13 4.5" />
    </svg>
  )
}

/** `scope`：这个工具栏所在标签的仓库路径，只显示它的事。 */
export function ActivityChip({ scope }: { scope?: string }) {
  const snap = useFeedback()
  const jobs = snap.jobs.filter((j) => inScope(j, scope))
  const done = snap.done && inScope(snap.done, scope) ? snap.done.text : null
  const now = useNow(jobs.length > 0)
  const [open, setOpen] = useState(false)
  useEffect(() => {
    if (jobs.length === 0) setOpen(false)
  }, [jobs.length])

  if (jobs.length === 0) {
    if (!done) return null
    return (
      <span className="fb-chip done" role="status">
        <CheckMark />
        {done}
      </span>
    )
  }
  const first = jobs[0]
  return (
    <span className="fb-chip-wrap" aria-live="polite">
      <button
        className="fb-chip"
        title="正在进行的操作"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        // 焦点离开胶囊就收起列表；点列表里的字不算离开（列表本身可聚焦）
        onBlur={(e) => {
          if (!e.currentTarget.parentElement?.contains(e.relatedTarget as Node | null)) setOpen(false)
        }}
        data-testid="activity-chip"
      >
        <Spinner />
        {jobs.length === 1 ? (
          <>
            <b>{first.label}</b>
            <span className="fb-dim">{elapsedText(first.started, now)}</span>
          </>
        ) : (
          <b>{jobs.length} 项进行中</b>
        )}
      </button>
      {open && (
        <div className="fb-pop" tabIndex={-1}>
          {jobs.map((j) => (
            <div key={j.id} className="fb-pop-row">
              <Spinner />
              <div>
                <div>{j.label}</div>
                {j.detail && <div className="fb-dim">{j.detail}</div>}
              </div>
              <span className="fb-dim">{elapsedText(j.started, now)}</span>
            </div>
          ))}
        </div>
      )}
    </span>
  )
}

/**
 * `activeScope`：当前标签的仓库路径。别的标签的提示在文字前面带上仓库名；点它的动作（比如「查看」）
 * 先切到那个标签，不然框开在藏起来的标签里，看起来又是「点了没反应」（独立 review 第 2 条）。
 */
export function ToastLayer({
  activeScope,
  onActivateScope,
}: {
  activeScope?: string
  /** 切到这个仓库的标签；返回 false 表示标签已经关了。 */
  onActivateScope?: (scope: string) => boolean
}) {
  const { toasts } = useFeedback()
  return (
    <div className="fb-toasts" aria-live="polite">
      {toasts.map((t) => {
        // 没有当前标签（全关了）也算「别处」：不然会去动已经卸载的标签，点了没反应
        const elsewhere = t.scope !== undefined && (activeScope === undefined || !samePath(t.scope, activeScope))
        return (
        <div key={t.id} className={`fb-toast ${t.tone}`} role={t.tone === 'error' ? 'alert' : 'status'}>
          <span className="fb-toast-icon" aria-hidden>
            {t.tone === 'ok' ? <CheckMark /> : t.tone === 'error' ? '!' : 'i'}
          </span>
          <div className="fb-toast-body">
            <div>
              {elsewhere && <span className="fb-toast-repo">{basename(t.scope!)} · </span>}
              {t.text}
            </div>
            {t.sub && <div className="fb-toast-sub">{clip(t.sub)}</div>}
          </div>
          {t.action && (
            <button
              className="fb-toast-action"
              onClick={() => {
                feedback.dismiss(t.id)
                // 标签已经关了：动作作用在已卸载的标签上，点了等于没点，要说出来
                if (elsewhere && !t.action?.standalone && onActivateScope && !onActivateScope(t.scope!)) {
                  feedback.toast({ tone: 'info', text: `${basename(t.scope!)} 的标签已经关了，打开它再看` })
                  return
                }
                t.action?.run()
              }}
            >
              {t.action.label}
            </button>
          )}
          <button className="fb-toast-x" title="关闭" aria-label="关闭" onClick={() => feedback.dismiss(t.id)}>
            ×
          </button>
        </div>
        )
      })}
    </div>
  )
}

/**
 * 复制统一走这里：写剪贴板，再给一条「已复制…」。原来各处的复制都没有反馈，
 * 只有失同步横幅里那一个按钮自己闪「已复制」。
 */
export async function copyWithToast(text: string, what: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text)
    feedback.toast({ tone: 'ok', text: `已复制${what}`, sub: text })
  } catch {
    feedback.toast({ tone: 'error', text: `没能复制${what}`, sub: '系统剪贴板不可用', ttl: 6000 })
  }
}
