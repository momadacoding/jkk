import { useCallback, useEffect, useRef, useState } from 'react'
import { useFocusTrap } from './useFocusTrap'
import { toErrorMessage } from '../engine/errors'

/**
 * 结局提示的分量：`attention` 是还要用户动手，`ok` 只是告知。
 * 不从哪个功能模块引类型：这是通用对话框，SVN 的 `OutcomeNotice.tone` 恰好与它同形。
 */
export type NoticeTone = 'ok' | 'attention'

export interface ConfirmRequest {
  title: string
  /** 标题下面那行说明。 */
  message: string
  /** 一行「标签 + 值」，比如 `Branch: origin/feat/x`；值前面画一个图标。 */
  detail?: { label: string; value: string }
  /** 红底警告条，用来说明这次操作的代价。 */
  warning?: string
  confirmLabel?: string
  /** 危险操作，确认按钮变红。 */
  danger?: boolean
  /**
   * 打开时焦点落在「取消」上，回车不会误确认。用于默认按钮必须是取消的场合
   * （spec §4.6：缺 merge driver 时合并前的确认）。
   */
  focusCancel?: boolean
  /**
   * 点确认后要跑的活。传了的话弹框会等它跑完再关，期间显示进度。
   *
   * 涉及网络的操作必须走这条路：`git push --delete` 到 GitHub 实测四五秒，
   * 确认完就关框的话界面上这几秒毫无动静，看着像卡死。抛出异常则留在原地
   * 显示错误，用户可以就地重试。
   *
   * `setMessage` 换掉标题下面的说明：有的内容要执行到一半才知道（更新到哪个 revision）。
   */
  action?: (setMessage: (message: string) => void) => Promise<void>
  /**
   * 不问，打开就执行 `action`：执行中只显示标题、说明和进度，没有图标和按钮（没有可选的东西）。
   * 成功自己关；失败与普通确认框一样停在原地，可以重试或关掉。
   */
  autoStart?: boolean
  /** 进度文案，配合 `action`。 */
  busyLabel?: string
  /**
   * 确认之外的第二个选择，排在确认按钮之前，默认焦点仍在确认上。点了之后调 `onSelect`，
   * 框关掉，`confirm()` 的结果是 false：调用方靠回调与取消区分。
   */
  alternative?: { label: string; onSelect: () => void }
  /**
   * 设了就是结局提示，不是确认：只有一个按钮（没有可取消的东西），图标按分量选。
   * 不设时照旧是确认框。
   */
  notice?: NoticeTone
}

interface Pending extends ConfirmRequest {
  resolve: (ok: boolean) => void
  /** 每个请求一个，做 `<Dialog>` 的 key，见 `useConfirm`。 */
  id: number
}

/** 弹框头部的警告图标。交付确认框（`DeliverDialog`）也用，两个框长得一样。 */
export function WarnGlyph() {
  return (
    <svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" strokeWidth="1.6">
      <path d="M12 4 2.5 20h19z" />
      <path d="M12 10v5M12 17.5v.5" />
    </svg>
  )
}

/** 结局提示 `ok` 的图标：只是告知，不该长得像警告。 */
export function CheckGlyph() {
  return (
    <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth="1.8">
      <path d="M5 12.5 10 17.5 19 7.5" />
    </svg>
  )
}

function iconClass(r: ConfirmRequest): string {
  if (r.notice) return `dlg-icon ${r.notice}`
  return r.danger ? 'dlg-icon danger' : 'dlg-icon'
}

function RemoteGlyph() {
  return (
    <svg className="dlg-glyph" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3">
      <path d="M4.5 12.5a3 3 0 0 1-.3-6 4 4 0 0 1 7.7-.6 2.8 2.8 0 0 1-.4 6.6z" />
    </svg>
  )
}

function Dialog({ request, onDone }: { request: Pending; onDone: () => void }) {
  const confirmRef = useRef<HTMLButtonElement>(null)
  const cancelRef = useRef<HTMLButtonElement>(null)
  const boxRef = useRef<HTMLDivElement>(null)
  const bodyRef = useRef<HTMLDivElement>(null)
  // 第一次渲染就是执行中：先画出可点的按钮再变灰会闪一下
  const [busy, setBusy] = useState(!!request.autoStart && !!request.action)
  // StrictMode 会把挂载的 effect 跑两遍，更新不能执行两次
  const started = useRef(false)
  const [error, setError] = useState<string | null>(null)
  const [message, setMessage] = useState(request.message)

  /** 只有进度的样子，见 `autoStart`。 */
  const progressOnly = busy && !!request.autoStart

  const finish = (ok: boolean) => {
    request.resolve(ok)
    onDone()
  }
  // 活跑起来之后 Esc 不再关闭，关掉只会让用户以为取消了
  useFocusTrap(boxRef, () => { if (!busy) finish(false) })

  const run = async (action: NonNullable<ConfirmRequest['action']>) => {
    setBusy(true)
    setError(null)
    try {
      await action(setMessage)
      finish(true)
    } catch (err) {
      setError(toErrorMessage(err))
      setBusy(false)
    }
  }

  const accept = () => {
    if (busy) return
    if (request.action) void run(request.action)
    else finish(true)
  }

  // 焦点必须落进弹框里，回车和 Esc 才有着落
  useEffect(() => {
    if (request.autoStart && request.action) {
      // 按钮这时都禁用着，接不住焦点
      bodyRef.current?.focus()
      if (started.current) return
      started.current = true
      void run(request.action)
      return
    }
    if (request.focusCancel && cancelRef.current) cancelRef.current.focus()
    else confirmRef.current?.focus()
  }, [])

  return (
    // 遮罩只挡点击、不关框：点偏一下框就没了，关框只走按钮和 Esc（见 dialogGuards.test.ts）
    <div className="dialog-overlay">
      <div ref={boxRef} className={progressOnly ? 'dialog dialog-wide dialog-progress-only' : 'dialog dialog-wide'}>
        {/* 正文长短由调用方决定，只有这一块滚；按钮、错误、进度在外面，滚到哪都看得见。
            tabIndex：焦点默认在按钮上，不给的话键盘滚不动这里 */}
        <div ref={bodyRef} className="dialog-body" tabIndex={0}>
          <div className="dlg-head">
            {!progressOnly && (
              <span className={iconClass(request)}>
                {request.notice === 'ok' ? <CheckGlyph /> : <WarnGlyph />}
              </span>
            )}
            <div>
              <div className="dialog-title">{request.title}</div>
              <div className="dialog-message">{message}</div>
            </div>
          </div>

          {request.detail && (
            <div className="dlg-field">
              <span className="dlg-field-label">{request.detail.label}</span>
              <span className="dlg-value"><RemoteGlyph />{request.detail.value}</span>
            </div>
          )}

          {request.warning && <div className="dlg-warning">{request.warning}</div>}
        </div>

        {error && <div className="dlg-warning dialog-error" tabIndex={0}>{error}</div>}

        {busy && (
          <div className="dlg-progress">
            <span className="dlg-spinner" />
            {request.busyLabel ?? '处理中…'}
          </div>
        )}

        {!progressOnly && (
          <div className="dialog-actions">
            {!request.notice && <button ref={cancelRef} disabled={busy} onClick={() => finish(false)}>Cancel</button>}
            {request.alternative && (
              <button
                disabled={busy}
                onClick={() => {
                  request.alternative?.onSelect()
                  finish(false)
                }}
              >
                {request.alternative.label}
              </button>
            )}
            <button
              ref={confirmRef}
              className={request.danger ? 'primary danger' : 'primary'}
              disabled={busy}
              onClick={accept}
            >
              {busy ? '…' : request.confirmLabel ?? 'OK'}
            </button>
          </div>
        )}
      </div>
    </div>
  )
}

/**
 * 应用内的确认框，和 `usePrompt` 同一套用法与观感。
 *
 * 与 `engine/confirm.ts` 的 `askConfirm` 的分工：那个走 Tauri 的系统对话框，
 * 适合纯文本的是/否；这个能显示分支名、图标和警告条，跟删除分支那个框长得一样。
 */
export function useConfirm() {
  const [pending, setPending] = useState<Pending | null>(null)
  const seq = useRef(0)
  const current = useRef<Pending | null>(null)
  const waiting = useRef<Pending[]>([])

  const show = useCallback((p: Pending | null) => {
    current.current = p
    setPending(p)
  }, [])

  const confirm = useCallback(
    (request: ConfirmRequest) =>
      new Promise<boolean>((resolve) => {
        const p = { ...request, resolve, id: ++seq.current }
        // 已经有框开着就排队，不顶替：被顶掉的框 Promise 永远不结束，它的调用方（更新、提交）从此卡住；
        // `autoStart` 的框还会在用户回答别的问题时自己跑起来（PR 262 review 第 1、5 条）
        if (current.current) waiting.current.push(p)
        else show(p)
      }),
    [show],
  )

  // key 不能省：一个框带着 `action` 跑完、紧接着 `await confirm(...)` 弹下一个（更新结束后
  // 弹结局）时，`setPending(null)` 与 `setPending(下一个)` 被 React 18 合并成一次渲染，
  // `<Dialog>` 从没卸载——上一个框的 `busy` 原样带进新框，新框一出来就是「处理中…」、
  // 按钮禁用、Esc 与点遮罩也关不掉（2026-09-28 Phase 2c E2E 场景 2 实测）。
  // 每个请求一个 key，新框就是全新的组件，busy / error / 初始焦点都从头来。
  //
  // key 带 hook 自己的前缀：RepoTab 把几个弹框 hook 的 dialog 并排放在同一层，各自的编号都从 1 数，
  // 只写编号时两个框会撞 key，React 每渲染一次就多留一层旧框、关不掉（2026-12-01 jkk 0.10.6 现场）。
  // 新加弹框 hook 也要带前缀，tests/vitest/dialogKeys.test.tsx 盯着这一条。
  //
  // 关框只关自己（PR #49 Codex review #5），关掉之后轮到排队的下一个
  const dialog = pending ? (
    <Dialog
      key={`confirm-${pending.id}`}
      request={pending}
      onDone={() => {
        if (current.current?.id === pending.id) show(waiting.current.shift() ?? null)
      }}
    />
  ) : null

  return { confirm, dialog }
}
