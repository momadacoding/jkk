import { useEffect, useMemo, useRef, useState } from 'react'
import {
  GROUP_LABEL,
  rankEntries,
  rankFiles,
  type PaletteEntry,
} from '../engine/commandPalette'
import { inputSearchKey } from '../engine/commitSearch'
import { toErrorMessage } from '../engine/errors'
import type { FileHistoryTab } from '../engine/fileHistory'
import type { TreeListing } from '../engine/types'
import { useFocusTrap } from './useFocusTrap'

export interface CommandPaletteProps {
  entries: readonly PaletteEntry[]
  /** 本次运行里最近用过的条目 id，新的在前。 */
  recent: readonly string[]
  /** 进入第二步时调用一次；null 表示没有打开的仓库（这时也不会有 pick-file 条目）。 */
  listFiles: (() => Promise<TreeListing>) | null
  /** 第二步选中了文件。 */
  onPickFile: (path: string, tab: FileHistoryTab) => void
  /** 执行了某条（含选文件）：父组件据此记最近使用并关闭面板。 */
  onDone: (entryId: string) => void
  onClose: () => void
}

/** 列表最多渲染这么多条：面板是用来搜的，翻不到的再多打一个字就出来了。 */
const MAX_ROWS = 50
/** 第二步输入停下这么久才筛：20 万条路径逐键全量匹配，打字快时白算。 */
const FILE_FILTER_DELAY = 150

const TAB_TITLE: Record<FileHistoryTab, string> = { history: '文件历史', blame: 'Blame' }

type Step = { kind: 'entries' } | { kind: 'files'; entryId: string; tab: FileHistoryTab }

type Files =
  | { kind: 'idle' }
  | { kind: 'loading' }
  | { kind: 'loaded'; listing: TreeListing }
  | { kind: 'failed'; message: string }

interface Row {
  key: string
  label: string
  positions: number[]
  group?: string
  detail?: string
  disabledReason: string | null
}

/** 把命中的字符包进 `<mark>`。 */
function Highlight({ text, positions }: { text: string; positions: number[] }) {
  if (positions.length === 0) return <>{text}</>
  const hit = new Set(positions)
  const parts: JSX.Element[] = []
  let i = 0
  while (i < text.length) {
    const on = hit.has(i)
    let j = i
    while (j < text.length && hit.has(j) === on) j++
    const piece = text.slice(i, j)
    parts.push(on ? <mark key={i}>{piece}</mark> : <span key={i}>{piece}</span>)
    i = j
  }
  return <>{parts}</>
}

/**
 * 命令面板（Ctrl+P，设计 `docs/superpowers/specs/2026-12-13-command-palette-design.md`）。
 *
 * 一个普通弹框：点背景不关，关框只走 Esc（`useFocusTrap` 的回调；在第二步时先回第一步）。
 * 回车执行时先通知父组件关面板，下一拍再跑条目的动作——动作可能紧接着弹别的框
 * （设置、确认），面板还开着的话两层框会抢焦点（同 ContextMenu 的做法）。
 */
export function CommandPalette({ entries, recent, listFiles, onPickFile, onDone, onClose }: CommandPaletteProps) {
  const boxRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const [step, setStep] = useState<Step>({ kind: 'entries' })
  const [query, setQuery] = useState('')
  /** 进第二步前第一步的输入，Esc 回来时还原。 */
  const [savedQuery, setSavedQuery] = useState('')
  /** 第二步实际拿去筛的输入（防抖后）。 */
  const [fileQuery, setFileQuery] = useState('')
  const [files, setFiles] = useState<Files>({ kind: 'idle' })
  const [active, setActive] = useState(0)

  useEffect(() => {
    inputRef.current?.focus()
  }, [])

  /** Esc 和底部按钮共用：第二步时回第一步，第一步时关面板。 */
  const backOrClose = () => {
    if (step.kind === 'files') {
      setStep({ kind: 'entries' })
      setQuery(savedQuery)
      setActive(0)
      inputRef.current?.focus()
    } else {
      onClose()
    }
  }
  useFocusTrap(boxRef, backOrClose)

  useEffect(() => {
    if (step.kind !== 'files') return
    if (query === '') {
      setFileQuery('')
      return
    }
    const t = setTimeout(() => setFileQuery(query), FILE_FILTER_DELAY)
    return () => clearTimeout(t)
  }, [query, step.kind])

  const rows: Row[] = useMemo(() => {
    if (step.kind === 'entries') {
      return rankEntries(entries, query, recent, { limit: MAX_ROWS }).map(({ entry, match }) => ({
        key: entry.id,
        label: entry.label,
        positions: match?.positions ?? [],
        group: GROUP_LABEL[entry.group],
        detail: entry.detail,
        disabledReason: entry.disabledReason,
      }))
    }
    if (files.kind !== 'loaded') return []
    return rankFiles(files.listing.paths, fileQuery, MAX_ROWS).map(({ path, match }) => ({
      key: path,
      label: path,
      positions: match.positions,
      disabledReason: null,
    }))
  }, [step.kind, entries, query, recent, files, fileQuery])

  // 结果变了就回到第一条
  useEffect(() => setActive(0), [rows])

  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')
    // jsdom 没有 scrollIntoView
    el?.scrollIntoView?.({ block: 'nearest' })
  }, [active, rows])

  const loadFiles = () => {
    if (files.kind !== 'idle') return
    if (!listFiles) {
      setFiles({ kind: 'failed', message: '没有打开的仓库' })
      return
    }
    setFiles({ kind: 'loading' })
    listFiles().then(
      (listing) => setFiles({ kind: 'loaded', listing }),
      (err) => setFiles({ kind: 'failed', message: toErrorMessage(err) }),
    )
  }

  const execute = (index: number) => {
    if (step.kind === 'files') {
      // 防抖还没把输入同步到 fileQuery 时，rows 还是上一次的结果；
      // 打完字立刻回车的人要的是刚输入的那个，就地算一次第一名
      let path = rows[index]?.key
      if (query !== fileQuery) {
        if (files.kind !== 'loaded') return
        path = rankFiles(files.listing.paths, query, 1)[0]?.path
      }
      if (path === undefined) return
      onPickFile(path, step.tab)
      onDone(step.entryId)
      return
    }
    const row = rows[index]
    if (!row || row.disabledReason !== null) return
    const entry = entries.find((e) => e.id === row.key)
    if (!entry) return
    if (entry.action.kind === 'pick-file') {
      setSavedQuery(query)
      setQuery('')
      setFileQuery('')
      setStep({ kind: 'files', entryId: entry.id, tab: entry.action.tab })
      loadFiles()
      inputRef.current?.focus()
      return
    }
    const run = entry.action.run
    onDone(entry.id)
    setTimeout(run, 0)
  }

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    // isComposing 只在 nativeEvent 上（同 GraphView 的搜索框）
    if (e.nativeEvent.isComposing) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      const delta = e.key === 'ArrowDown' ? 1 : -1
      setActive((i) => Math.max(0, Math.min(rows.length - 1, i + delta)))
      return
    }
    const action = inputSearchKey({
      key: e.key,
      ctrlKey: e.ctrlKey,
      metaKey: e.metaKey,
      shiftKey: e.shiftKey,
      altKey: e.altKey,
      repeat: e.repeat,
      isComposing: e.nativeEvent.isComposing,
    })
    if (action === 'next' || action === 'prev') {
      e.preventDefault()
      execute(active)
    }
  }

  const footer = (() => {
    if (step.kind === 'files') {
      if (files.kind === 'loading') return '正在读取文件列表…'
      if (files.kind === 'failed') return files.message
      if (files.kind === 'loaded' && rows.length === 0 && fileQuery !== '') return '没有匹配的结果'
      if (files.kind === 'loaded' && files.listing.truncated) {
        return `文件太多，只列出了前 ${files.listing.paths.length} 个`
      }
      return null
    }
    return rows.length === 0 ? '没有匹配的结果' : null
  })()

  const activeKey = rows[active]?.key

  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog palette" role="dialog" aria-label="命令面板">
        {step.kind === 'files' && <div className="dialog-title">{TAB_TITLE[step.tab]} ─ 选文件</div>}
        <input
          ref={inputRef}
          className="palette-input"
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-list"
          aria-activedescendant={activeKey ? `palette-row-${active}` : undefined}
          placeholder={step.kind === 'files' ? '输入文件名或路径' : '搜仓库、分支、worktree、命令'}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={onKeyDown}
          spellCheck={false}
          autoComplete="off"
        />
        <div ref={listRef} id="palette-list" className="palette-list" role="listbox">
          {rows.map((row, i) => (
            <div
              key={row.key}
              id={`palette-row-${i}`}
              role="option"
              aria-selected={i === active}
              aria-disabled={row.disabledReason !== null}
              data-id={row.key}
              className={[
                'palette-item',
                i === active ? 'active' : '',
                row.disabledReason !== null ? 'disabled' : '',
              ].filter(Boolean).join(' ')}
              onMouseMove={() => setActive(i)}
              onClick={() => execute(i)}
            >
              {row.group && <span className="palette-group">{row.group}</span>}
              <span className="palette-label">
                <Highlight text={row.label} positions={row.positions} />
              </span>
              {row.disabledReason !== null ? (
                <span className="palette-reason">{row.disabledReason}</span>
              ) : (
                row.detail && <span className="palette-detail">{row.detail}</span>
              )}
            </div>
          ))}
        </div>
        {footer && <div className="palette-footer">{footer}</div>}
        {/* 点背景不关（全仓库弹框的约定），用鼠标的人得有个按钮能出去 */}
        <div className="dialog-actions palette-actions">
          <span className="palette-hint">↑↓ 选择 · Enter 执行 · Esc {step.kind === 'files' ? '返回' : '关闭'}</span>
          <button onClick={backOrClose}>{step.kind === 'files' ? '返回' : '关闭'}</button>
        </div>
      </div>
    </div>
  )
}
