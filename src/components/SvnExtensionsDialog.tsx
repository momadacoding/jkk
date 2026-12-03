import { useRef, useState } from 'react'
import {
  blockingLabel,
  parseExtensionsInput,
  previewLines,
  type ExtensionsPreview,
  type Listed,
} from '../engine/svnExtensions'
import { toErrorMessage } from '../engine/errors'
import { useFocusTrap } from './useFocusTrap'
import { Reveal } from './Reveal'

interface SvnExtensionsDialogProps {
  /** 现在的扩展名清单；`null` = 还没读到。 */
  current: string[] | null
  /** 读清单失败的原因（含收拾上一次没收尾的纳入失败）。有它时不能预览。 */
  loadError?: string | null
  /** 输入框的初始内容。 */
  initialText?: string
  /** 只读预览，见 `svnExtensionsPreview`。 */
  preview: (extensions: string[]) => Promise<ExtensionsPreview>
  /**
   * 纳入。resolve 之后由调用方关框、发起跟进；reject 的错误显示在框里（顶部红条被遮罩盖着）。
   * 收到的是预览里规范化过的清单，不是输入框里的原文。
   */
  append: (extensions: string[]) => Promise<void>
  onClose: () => void
}

function PathList({ title, list }: { title: string; list: Listed<string> }) {
  if (list.total === 0) return null
  return (
    <div className="deliver-files">
      <div className="deliver-group">{title}</div>
      <ul>
        {list.paths.map((p) => (
          <li key={p}>{p}</li>
        ))}
        {list.total > list.paths.length && <li>……共 {list.total} 个</li>}
      </ul>
    </div>
  )
}

/**
 * 「SVN ▾ → 纳入更多扩展名…」（计划 2026-12-03-svn-append-extensions）。
 *
 * 先预览、再纳入，两步分开：纳入会移动基线指针，用户要先看到会纳入多少文件、哪些本地改过。输入一改，
 * 之前的预览就作废，主按钮退回「预览」——确认的必须是眼前这份清单的结果。
 */
export function SvnExtensionsDialog({
  current,
  loadError = null,
  initialText = '',
  preview,
  append,
  onClose,
}: SvnExtensionsDialogProps) {
  const [text, setText] = useState(initialText)
  const [busy, setBusy] = useState<'preview' | 'append' | null>(null)
  const [result, setResult] = useState<{ key: string; preview: ExtensionsPreview } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const boxRef = useRef<HTMLDivElement>(null)
  // 纳入进行中关不掉：关了之后它失败的错误（包括「没能还原、要手工收拾」）就没地方显示了
  // （独立 review 第 M2 条）。预览中照关，它不写任何东西
  const appending = busy === 'append'
  const close = () => {
    if (!appending) onClose()
  }
  useFocusTrap(boxRef, close)

  const parsed = parseExtensionsInput(text)
  const key = parsed.join('\n')
  const shown = result !== null && result.key === key ? result.preview : null
  const blocked = shown !== null && shown.blocking.total > 0

  const canPreview = parsed.length > 0 && current !== null && busy === null

  const runPreview = async () => {
    if (!canPreview) return
    setBusy('preview')
    setError(null)
    try {
      setResult({ key, preview: await preview(parsed) })
    } catch (err) {
      setResult(null)
      setError(toErrorMessage(err))
    } finally {
      setBusy(null)
    }
  }

  const runAppend = async () => {
    if (!shown || blocked || busy) return
    setBusy('append')
    setError(null)
    try {
      await append(shown.added)
    } catch (err) {
      setError(toErrorMessage(err))
    } finally {
      setBusy(null)
    }
  }

  return (
    <div className="dialog-overlay">
      <div
        ref={boxRef}
        className="dialog dialog-wide"
        role="dialog"
        aria-label="纳入更多扩展名"
      >
        <div className="dialog-title">纳入更多扩展名</div>
        <div className="dialog-message">
          白名单目录里，扩展名在清单里的文件才归 jkk 管。现在的清单：
          {current !== null ? current.join('、') : loadError ? '读不出来' : '读取中…'}
        </div>
        {loadError && (
          <div className="dlg-warning" role="alert">
            {loadError}
          </div>
        )}
        <label className="dialog-message" htmlFor="svn-extensions-input">
          要追加的扩展名（用逗号或空格分隔，例如 .md, .cs.meta）：
        </label>
        <input
          id="svn-extensions-input"
          value={text}
          disabled={appending}
          autoFocus
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !shown) void runPreview()
          }}
        />
        {shown && (
          <>
            {previewLines(shown).map((line) => (
              <div key={line} className="dialog-message">
                {line}
              </div>
            ))}
            {/* 挡住追加的排在长清单前面：那是用户要先去处理的，不能埋在几百行文件名下面 */}
            {blocked ? (
              <div className="deliver-files">
                {/* 长句用字符串拼：JSX 文本里的换行会在中文之间留下一个空格 */}
                <div className="dlg-warning">
                  {'这些文件在 SVN 里被删除、丢失、替换或冲突了。现在纳入，跟进会把删掉的文件按 SVN 里的旧内容' +
                    '放回磁盘，冲突的也没法确定该是哪一版。请先在 TortoiseSVN 里提交或还原它们：'}
                </div>
                <ul>
                  {shown.blocking.paths.map((b) => (
                    <li key={b.path}>
                      {b.path}（{blockingLabel(b.status)}）
                    </li>
                  ))}
                  {shown.blocking.total > shown.blocking.paths.length && (
                    <li>……共 {shown.blocking.total} 个</li>
                  )}
                </ul>
              </div>
            ) : (
              <div className="dialog-message">
                {'纳入会按工作副本检出的 SVN 版本（不是你本地改过的内容）重建基线，磁盘上的文件不动，再把当前分支' +
                  '跟进到新基线。跟进移动不了的' +
                  '其他本地分支会在报告里列出：之后切回那些分支时，git 会删掉磁盘上已纳入、且没改过的这类文件，' +
                  'SVN 会把它们显示成丢失。'}
              </div>
            )}
            <PathList title="你本地改过的" list={shown.modified} />
            <PathList title="已 svn add、还没提交的" list={shown.svnAdded} />
          </>
        )}
        {error && (
          <Reveal className="dlg-warning" role="alert">
            {error}
          </Reveal>
        )}
        <div className="dialog-actions">
          <button onClick={close} disabled={appending}>
            取消
          </button>
          {shown ? (
            <button
              className="primary"
              disabled={blocked || busy !== null}
              onClick={() => void runAppend()}
            >
              {busy === 'append' ? '正在纳入…' : '纳入'}
            </button>
          ) : (
            <button
              className="primary"
              disabled={!canPreview}
              onClick={() => void runPreview()}
            >
              {busy === 'preview' ? '正在预览…' : '预览'}
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

export default SvnExtensionsDialog
