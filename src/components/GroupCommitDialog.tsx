import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react'
import { useFocusTrap } from './useFocusTrap'
import { Reveal } from './Reveal'
import { toErrorMessage } from '../engine/errors'
import {
  ACK_LABEL,
  buildGroups,
  commitBlockedReason,
  defaultMessage,
  DEPENDENCY_TITLE,
  describeBlocker,
  describeDependency,
  describeHint,
  describeOutcome,
  describeSyntaxIssue,
  expectFromPreview,
  groupLabel,
  NOT_RESTORED_TITLE,
  RETRY_TITLE,
  shortOid,
  stripGroup,
  syntaxOkText,
  UNCHECKED_PREFIX,
  type Blocker,
  type GroupCandidate,
  type GroupCommitExpect,
  type GroupCommitOutcome,
  type GroupCommitPreview,
  type NotRestored,
} from '../engine/svnGroupCommit'

/** 打开按组提交框需要的一切。命令由调用方（RepoTab）接好：框里只管显示与先后。 */
export interface GroupCommitRequest {
  /** 打开时预选的组（提交图右键某个带前缀的提交进来）。不存在就退回第一组。 */
  initialGroup?: string
  /** 横幅上「恢复」之后直接显示结果视图。 */
  outcome?: GroupCommitOutcome
  loadCandidates: () => Promise<GroupCandidate[]>
  preview: (commits: string[]) => Promise<GroupCommitPreview>
  /** 抛错时框留在确认视图显示错误，并重跑预检（多半是确认之后情况变了）。 */
  commit: (expect: GroupCommitExpect) => Promise<GroupCommitOutcome>
  /** 「先跟进」。跟进自己的冲突框、报告框照常弹；结束后（成败都）框重跑预检。 */
  follow: () => Promise<void>
  /** 没写回的文件的「对比」：分支版本对磁盘。没有可用的工具返回 null，不显示按钮。 */
  compare: (file: string) => { label: string; open: () => Promise<void> } | null
  /** 保存 LuaJIT 路径：后端校验后返回版本行；空串清除并返回 null。失败抛错（后端的话）。 */
  setLuajit: (luajit: string) => Promise<string | null>
  /** 「选择…」：系统的选文件框，取消返回 null。 */
  pickLuajit: () => Promise<string | null>
}

type Busy = 'commit' | 'follow' | null

/**
 * 每条阻断先列几个文件，其余折起。几条阻断各带上百个文件时，不折的话第一条就占满右栏，
 * 后面带「先跟进」的那条要滚很久才看得到。
 */
const BLOCKER_FILES_SHOWN = 8

/** 阻断下面列的那几行：语法问题按「文件 第几行 …」，其余是文件路径。 */
function blockerLines(b: Blocker, files: string[]): string[] {
  return b.kind === 'syntaxError' ? b.issues.map(describeSyntaxIssue) : files
}

export function GroupCommitDialog({
  request,
  onClose,
}: {
  request: GroupCommitRequest
  onClose: () => void
}) {
  const [candidates, setCandidates] = useState<GroupCandidate[] | null>(null)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [groupName, setGroupName] = useState<string | null>(null)
  // 去掉勾的提交（按 oid）。换组时清空：新组默认全选
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(new Set())
  const [preview, setPreview] = useState<GroupCommitPreview | null>(null)
  const [previewError, setPreviewError] = useState<string | null>(null)
  const [message, setMessage] = useState('')
  // 用户自己改过说明之后，勾选变化不再覆盖它；换组时作废
  const [edited, setEdited] = useState(false)
  const [busy, setBusy] = useState<Busy>(null)
  const [error, setError] = useState<string | null>(null)
  const [outcome, setOutcome] = useState<GroupCommitOutcome | null>(request.outcome ?? null)
  // 展开了全部文件的阻断（按在 blockers 里的位置）。重新预检时清空：阻断可能已经换了
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(new Set())
  // 「我确认没有依赖」。每次重新预检都清空：警告可能变了
  const [acknowledged, setAcknowledged] = useState(false)
  const [hintsOpen, setHintsOpen] = useState(false)
  // LuaJIT 设置行的状态放在框里：保存成功会重新预检，「检查」区在预检回来之前整个收起，状态放在行里会丢
  const [luajitEdit, setLuajitEdit] = useState<LuajitEdit>(LUAJIT_CLOSED)
  const boxRef = useRef<HTMLDivElement>(null)
  // 只认最后一次预检：勾选点得快时，早发的请求晚回来会盖掉新的
  const previewSeq = useRef(0)

  // 提交跑起来之后 Esc 不关：关掉只会让人以为取消了，而 svn commit 可能已经发出
  useFocusTrap(boxRef, () => {
    if (busy !== 'commit') onClose()
  })

  useEffect(() => {
    if (request.outcome) return
    let live = true
    request
      .loadCandidates()
      .then((c) => {
        if (!live) return
        setCandidates(c)
        const groups = buildGroups(c)
        const pick = groups.find((g) => g.name === request.initialGroup) ?? groups[0]
        setGroupName(pick ? pick.name : null)
      })
      .catch((err) => {
        if (live) setLoadError(toErrorMessage(err))
      })
    return () => {
      live = false
    }
  }, [request])

  const groups = useMemo(() => (candidates ? buildGroups(candidates) : []), [candidates])
  const group = groups.find((g) => g.name === groupName) ?? null
  const selected = useMemo(
    () => (group ? group.commits.filter((c) => !excluded.has(c.oid)) : []),
    [group, excluded],
  )
  const selectedKey = selected.map((c) => c.oid).join(',')
  // 保存 LuaJIT 要等几秒，期间可以换组：回来后重新预检的必须是当时选着的，不是点「保存」那一刻的
  const selectedNow = useRef(selected)
  selectedNow.current = selected

  const runPreview = useCallback(
    (commits: string[]) => {
      const seq = ++previewSeq.current
      setPreview(null)
      setExpanded(new Set())
      setAcknowledged(false)
      setPreviewError(null)
      // 「检查」区会重新挂载：上次保存 LuaJIT 的错误留着的话，会再滚过去一次，把新的检查结果滚走
      setLuajitEdit((e) => (e.error === null ? e : { ...e, error: null }))
      if (commits.length === 0) return
      request
        .preview(commits)
        .then((p) => {
          if (seq === previewSeq.current) setPreview(p)
        })
        .catch((err) => {
          if (seq === previewSeq.current) setPreviewError(toErrorMessage(err))
        })
    },
    [request],
  )

  // 依赖只放 `selectedKey`：它已经概括了组与勾选，而 `group`、`selected` 每次渲染都是新对象，
  // 放进去会每次渲染都重跑一次走网络的预检
  useEffect(() => {
    if (groupName === null) return
    runPreview(selectedKey === '' ? [] : selectedKey.split(','))
  }, [groupName, selectedKey, runPreview])

  // 默认说明跟着组与勾选走，用户改过就不动
  const defaultText = group ? defaultMessage(group.name, selected) : ''
  useEffect(() => {
    if (!edited) setMessage(defaultText)
  }, [defaultText, edited])

  const chooseGroup = (name: string) => {
    if (busy || name === groupName) return
    setGroupName(name)
    setExcluded(new Set())
    setEdited(false)
    setError(null)
  }

  const toggle = (oid: string) => {
    if (busy) return
    setExcluded((prev) => {
      const next = new Set(prev)
      if (next.has(oid)) next.delete(oid)
      else next.add(oid)
      return next
    })
    setError(null)
  }

  const followFirst = async () => {
    setBusy('follow')
    setError(null)
    try {
      await request.follow()
    } finally {
      setBusy(null)
      runPreview(selected.map((c) => c.oid))
    }
  }

  const reason = commitBlockedReason(preview, selected.length, message, acknowledged)
  const ready = reason === null && busy === null

  const accept = async () => {
    if (!ready || !preview) return
    setBusy('commit')
    setError(null)
    try {
      const o = await request.commit(
        expectFromPreview(
          selected.map((c) => c.oid),
          preview,
          message,
          acknowledged,
        ),
      )
      setOutcome(o)
    } catch (err) {
      // 后端在动磁盘之前就拒了（状态变了、要重新确认、出现了阻断）：留在原地，按新情况重新检查
      setError(toErrorMessage(err))
      runPreview(selected.map((c) => c.oid))
    } finally {
      setBusy(null)
    }
  }

  if (outcome) return <ResultView outcome={outcome} request={request} onClose={onClose} boxRef={boxRef} />

  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog dialog-wide gc-dialog" role="dialog" aria-label="按组提交到 SVN">
        <div className="dialog-title">按组提交到 SVN</div>
        <div className="dialog-message">
          只把选中这一组改到的内容提交到 SVN；同一个文件里别的组的改动留在磁盘和分支上。
        </div>

        {loadError && <div className="dlg-warning">{loadError}</div>}
        {!loadError && candidates === null && (
          <div className="dlg-progress">
            <span className="dlg-spinner" />
            正在读取本地提交…
          </div>
        )}
        {candidates !== null && groups.length === 0 && (
          <div className="dlg-note">没有可以提交的本地提交：比基线新的提交都是仅本地或 merge 提交。</div>
        )}

        {group && (
          <div className="gc-body">
            <div className="gc-groups" role="radiogroup" aria-label="组">
              {groups.map((g) => (
                <button
                  key={g.name}
                  role="radio"
                  aria-checked={g.name === groupName}
                  className={`gc-group${g.name === groupName ? ' active' : ''}`}
                  disabled={busy !== null}
                  onClick={() => chooseGroup(g.name)}
                >
                  <span className="gc-group-name">{groupLabel(g.name)}</span>
                  <span className="gc-group-count">{g.commits.length}</span>
                  {g.localOnly.length > 0 && (
                    <span className="gc-group-local">仅本地 {g.localOnly.length}</span>
                  )}
                </button>
              ))}
            </div>

            <div className="gc-detail">
              {/* 检查排在最前：「能不能提交、为什么不能」是先要知道的，提交列表长时不能被挤到下面 */}
              <div className="gc-section-title">检查</div>
              {selected.length > 0 && !preview && !previewError && (
                <div className="gc-muted">正在检查…</div>
              )}
              {previewError && <div className="dlg-warning">{previewError}</div>}
              {preview && (
                <>
                  {preview.blockers.length === 0 ? (
                    <div className="gc-ok">✓ 文本依赖：没有冲突</div>
                  ) : (
                    <ul className="gc-blockers">
                      {preview.blockers.map((b, i) => {
                        const v = describeBlocker(b)
                        const lines = blockerLines(b, v.files)
                        const all = expanded.has(i)
                        const shown = all ? lines : lines.slice(0, BLOCKER_FILES_SHOWN)
                        const hidden = lines.length - shown.length
                        return (
                          <li key={`${b.kind}-${i}`} className="dlg-warning">
                            <div>{v.text}</div>
                            {/* 出口紧跟原因，排在文件清单前：清单再长也不用滚就点得到 */}
                            {v.action === 'follow' && (
                              <button
                                className="gc-follow"
                                disabled={busy !== null}
                                onClick={() => void followFirst()}
                              >
                                {busy === 'follow' ? '正在跟进…' : '先跟进'}
                              </button>
                            )}
                            {shown.length > 0 && (
                              <ul className="gc-files">
                                {/* 语法问题的说法可能重复（同一行两处），key 带上位置 */}
                                {shown.map((f, k) => (
                                  <li key={`${k}-${f}`}>{f}</li>
                                ))}
                              </ul>
                            )}
                            {hidden > 0 && (
                              <button
                                className="gc-link"
                                onClick={() => setExpanded((prev) => new Set(prev).add(i))}
                              >
                                展开其余 {hidden} 个
                              </button>
                            )}
                          </li>
                        )
                      })}
                    </ul>
                  )}
                  <DependencyChecks
                    preview={preview}
                    acknowledged={acknowledged}
                    onAcknowledge={setAcknowledged}
                    hintsOpen={hintsOpen}
                    onToggleHints={() => setHintsOpen((v) => !v)}
                    disabled={busy !== null}
                    luajitEdit={luajitEdit}
                    onLuajitEdit={setLuajitEdit}
                    setLuajit={request.setLuajit}
                    pickLuajit={request.pickLuajit}
                    onLuajitSaved={() => runPreview(selectedNow.current.map((c) => c.oid))}
                  />
                </>
              )}

              <div className="gc-section-title">
                {groupLabel(group.name)} · {group.commits.length} 个提交
              </div>
              <ul className="gc-commits">
                {group.commits.map((c) => (
                  <li key={c.oid}>
                    <label className="dlg-check">
                      <input
                        type="checkbox"
                        checked={!excluded.has(c.oid)}
                        disabled={busy !== null}
                        onChange={() => toggle(c.oid)}
                      />
                      <code>{shortOid(c.oid)}</code> {stripGroup(c.summary)}
                    </label>
                  </li>
                ))}
                {group.merges.map((c) => (
                  <li key={c.oid} className="gc-muted">
                    <code>{shortOid(c.oid)}</code> {stripGroup(c.summary)}（merge 提交，不能单独提交）
                  </li>
                ))}
                {group.localOnly.map((c) => (
                  <li key={c.oid} className="gc-muted">
                    <code>{shortOid(c.oid)}</code> {stripGroup(c.summary)}（仅本地，不参与）
                  </li>
                ))}
              </ul>

              <div className="gc-section-title">
                要提交的文件{preview ? ` ${preview.files.length}` : ''}
              </div>
              {preview && preview.files.length > 0 && (
                <ul className="gc-files">
                  {preview.files.map((f) => (
                    <li key={f.path}>
                      <span className="gc-status">{f.status}</span> {f.path}
                    </li>
                  ))}
                </ul>
              )}
            </div>

            {/* 说明不随右栏滚：它和提交按钮是一对，长清单时也要一眼看得到 */}
            <div className="gc-compose">
              <label className="gc-section-title" htmlFor="gc-message">提交说明</label>
              <textarea
                id="gc-message"
                className="gc-message"
                rows={4}
                value={message}
                disabled={busy !== null}
                placeholder="Ctrl+Enter 提交"
                onChange={(e) => {
                  setMessage(e.target.value)
                  setEdited(true)
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
                    e.preventDefault()
                    void accept()
                  }
                }}
              />
              <div className="dlg-note">提交那几秒先别让 agent、IDE 或热重载碰这些文件。</div>
            </div>
          </div>
        )}

        {error && <Reveal className="dlg-warning">{error}</Reveal>}
        {busy === 'commit' && (
          <Reveal className="dlg-progress">
            <span className="dlg-spinner" />
            正在提交…
          </Reveal>
        )}

        <div className="dialog-actions">
          {group && reason && busy === null && <span className="gc-reason">{reason}</span>}
          <button disabled={busy === 'commit'} onClick={onClose}>取消</button>
          {group && (
            <button className="primary danger" disabled={!ready} onClick={() => void accept()}>
              {busy === 'commit' ? '正在提交…' : '提交到 SVN'}
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

/**
 * 「检查」区里 L1 通过那一行、L2 的警告与提示、没查成的部分、LuaJIT 设置（计划 2026-12-20 PR2 Task 6）。
 * 阻断（含 L1 的语法错误）在上面的阻断清单里。
 */
function DependencyChecks({
  preview,
  acknowledged,
  onAcknowledge,
  hintsOpen,
  onToggleHints,
  disabled,
  luajitEdit,
  onLuajitEdit,
  setLuajit,
  pickLuajit,
  onLuajitSaved,
}: {
  preview: GroupCommitPreview
  acknowledged: boolean
  onAcknowledge: (v: boolean) => void
  hintsOpen: boolean
  onToggleHints: () => void
  disabled: boolean
  luajitEdit: LuajitEdit
  onLuajitEdit: (e: LuajitEdit) => void
  setLuajit: GroupCommitRequest['setLuajit']
  pickLuajit: GroupCommitRequest['pickLuajit']
  onLuajitSaved: () => void
}) {
  const syntaxBlocked = preview.blockers.some((b) => b.kind === 'syntaxError')
  const ok = syntaxBlocked ? null : syntaxOkText(preview)
  const showTool = preview.syntaxTool !== 'notNeeded' || preview.luajit !== null
  return (
    <>
      {ok && <div className="gc-ok">{ok}</div>}
      {preview.warnings.length > 0 && (
        <div className="gc-dep-warning" role="group" aria-label={DEPENDENCY_TITLE}>
          <div>
            ⚠ {DEPENDENCY_TITLE}（{preview.warnings.length}）
          </div>
          <ul className="gc-deps">
            {preview.warnings.map((w) => (
              <li key={`${w.name}\u0000${w.usedIn}`}>{describeDependency(w)}</li>
            ))}
          </ul>
          <label className="dlg-check">
            <input
              type="checkbox"
              checked={acknowledged}
              disabled={disabled}
              onChange={(e) => onAcknowledge(e.target.checked)}
            />
            {ACK_LABEL}
          </label>
        </div>
      )}
      {preview.hints.length > 0 && (
        <div className="gc-hints">
          <button className="gc-link" aria-expanded={hintsOpen} onClick={onToggleHints}>
            {hintsOpen ? '▾' : '▸'} 另有 {preview.hints.length} 处同名，多半无关
          </button>
          {hintsOpen && (
            <ul className="gc-deps">
              {preview.hints.map((h) => (
                <li key={`${h.name}\u0000${h.usedIn}`}>{describeHint(h)}</li>
              ))}
            </ul>
          )}
        </div>
      )}
      {preview.unchecked.map((u, i) => (
        <div key={`${u.layer}-${i}`} className="gc-unchecked">
          {UNCHECKED_PREFIX}
          {u.reason}
          {u.files.length > 0 && (
            <ul className="gc-files">
              {u.files.map((f) => (
                <li key={f}>{f}</li>
              ))}
            </ul>
          )}
        </div>
      ))}
      {showTool && (
        <LuajitSetting
          current={preview.luajit}
          disabled={disabled}
          edit={luajitEdit}
          onEdit={onLuajitEdit}
          setLuajit={setLuajit}
          pickLuajit={pickLuajit}
          onSaved={onLuajitSaved}
        />
      )}
    </>
  )
}

/** LuaJIT 设置行的状态（见框里 `luajitEdit` 的注释）。 */
interface LuajitEdit {
  open: boolean
  path: string
  saving: boolean
  error: string | null
  /** 保存成功后后端返回的版本行。 */
  version: string | null
}

const LUAJIT_CLOSED: LuajitEdit = { open: false, path: '', saving: false, error: null, version: null }

/** 「语法用 … 查 · 设置 LuaJIT…」，点开后在同一位置展开一行路径设置。 */
function LuajitSetting({
  current,
  disabled,
  edit,
  onEdit,
  setLuajit,
  pickLuajit,
  onSaved,
}: {
  current: string | null
  disabled: boolean
  edit: LuajitEdit
  onEdit: (e: LuajitEdit) => void
  setLuajit: GroupCommitRequest['setLuajit']
  pickLuajit: GroupCommitRequest['pickLuajit']
  onSaved: () => void
}) {
  const off = disabled || edit.saving
  // 异步回来时拿最新的状态改，不用闭包里那一份
  const latest = useRef(edit)
  latest.current = edit
  const patch = (p: Partial<LuajitEdit>) => onEdit({ ...latest.current, ...p })

  const save = async (value: string) => {
    patch({ saving: true, error: null, version: null })
    try {
      const v = await setLuajit(value)
      patch({ saving: false, version: v, path: v === null ? '' : latest.current.path })
      onSaved()
    } catch (err) {
      patch({ saving: false, error: toErrorMessage(err) })
    }
  }

  return (
    <div className="gc-luajit">
      <div className="gc-muted">
        {current ? `语法用 LuaJIT 查（${current}）` : '语法用 tree-sitter 查'}
        {' · '}
        <button
          className="gc-link gc-inline"
          disabled={off}
          onClick={() =>
            onEdit(edit.open ? LUAJIT_CLOSED : { ...LUAJIT_CLOSED, open: true, path: current ?? '' })
          }
        >
          {current ? '更改 LuaJIT…' : '设置 LuaJIT…'}
        </button>
      </div>
      {edit.open && (
        <>
          <div className="gc-luajit-edit">
            <input
              className="gc-luajit-path"
              aria-label="LuaJIT 路径"
              value={edit.path}
              disabled={off}
              placeholder="luajit 可执行文件的完整路径"
              onChange={(e) => patch({ path: e.target.value })}
            />
            <button
              disabled={off}
              onClick={() => {
                patch({ error: null })
                pickLuajit()
                  .then((p) => {
                    if (p !== null) patch({ path: p })
                  })
                  .catch((err) => patch({ error: toErrorMessage(err) }))
              }}
            >
              选择…
            </button>
            <button
              className="primary"
              disabled={off || edit.path.trim() === ''}
              onClick={() => void save(edit.path)}
            >
              {edit.saving ? '正在检查…' : '保存'}
            </button>
            {current && (
              <button disabled={off} onClick={() => void save('')}>
                清除
              </button>
            )}
          </div>
          {edit.version && <div className="gc-ok">{edit.version}</div>}
          {/* 上面有警告、提示时设置行常停在可视区底边，错误不滚过来就看不到 */}
          {edit.error && <Reveal className="dlg-warning">{edit.error}</Reveal>}
          <div className="dlg-note">
            只在项目运行在 LuaJIT 上时设置：jkk 不会自己用 PATH 上的 luajit，Lua 5.3 起的写法会被它判成错误。
          </div>
        </>
      )}
    </div>
  )
}

function ResultView({
  outcome,
  request,
  onClose,
  boxRef,
}: {
  outcome: GroupCommitOutcome
  request: GroupCommitRequest
  onClose: () => void
  boxRef: RefObject<HTMLDivElement>
}) {
  const v = describeOutcome(outcome)
  const [compareError, setCompareError] = useState<string | null>(null)
  const title =
    outcome.kind === 'committed' ? `${v.title}（${outcome.files.length} 个文件）` : v.title
  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog dialog-wide gc-dialog" role="dialog" aria-label={title}>
        <div className={`dialog-title gc-result-${v.tone}`}>{title}</div>
        <div className="dialog-message">{v.detail}</div>
        {v.svnMessage && <pre className="gc-svn-message">{v.svnMessage}</pre>}
        <NotRestoredList
          title={RETRY_TITLE}
          note="磁盘上现在还是只含这一组改动的版本，别在这时提交它们；完整的内容在分支上。"
          files={outcome.notRestored.filter((f) => f.retry)}
          request={request}
          onError={setCompareError}
        />
        <NotRestoredList
          title={NOT_RESTORED_TITLE}
          note="它们完整的内容在分支上；磁盘上现在是别人（agent、IDE）改过的版本，请对比之后自己决定留哪一份。"
          files={outcome.notRestored.filter((f) => !f.retry)}
          request={request}
          onError={setCompareError}
        />
        {compareError && <Reveal className="dlg-warning">{compareError}</Reveal>}
        <div className="dialog-actions">
          <button className="primary" autoFocus onClick={onClose}>关闭</button>
        </div>
      </div>
    </div>
  )
}

/** 结果视图里一段没写回的文件，带「对比」（分支版本对磁盘）。 */
function NotRestoredList({
  title,
  note,
  files,
  request,
  onError,
}: {
  title: string
  note: string
  files: NotRestored[]
  request: GroupCommitRequest
  onError: (message: string | null) => void
}) {
  if (files.length === 0) return null
  return (
    <>
      <div className="dlg-warning">
        {title}。{note}
      </div>
      <ul className="gc-not-restored">
        {files.map((f) => {
          const tool = request.compare(f.path)
          return (
            <li key={f.path}>
              <span className="gc-path">{f.path}</span>
              <span className="gc-muted">{f.reason}</span>
              {tool && (
                <button
                  onClick={() => {
                    onError(null)
                    tool.open().catch((err) => onError(toErrorMessage(err)))
                  }}
                  title={`在 ${tool.label} 中对比分支版本与磁盘`}
                >
                  对比
                </button>
              )}
            </li>
          )
        })}
      </ul>
    </>
  )
}
