import { useEffect, useMemo, useRef, useState } from 'react'
import { invoke } from '@/store/ipc'
import { readDiffFile } from '@/store/repoStore'
import { getDiffPrefs, useDiffOptionsKey } from '@/store/diffPrefsStore'
import { backendDiffOptions } from '@/engine/diffPrefs'
import { Panel, Group, Separator } from 'react-resizable-panels'
import { PANEL_GROUP_IDS } from '@/engine/layoutMemory'
import { usePanelLayout } from '@/store/layoutStore'
import type { CommitNode, DiffData, FileStatus, TreeListing } from '../engine/types'
import { historyTargetForCommit, type FileHistoryTarget } from '@/engine/fileHistory'
import { fileHistoryItems } from './fileHistoryItems'
import { revealItems } from './revealItems'
import { buildFileTree } from '../engine/fileTree'
import { commitAuthorText, commitDateText, deliveredNote, svnDiffGap } from '../engine/svnGraph'
import { rewrittenTime, rewrittenTitle } from '../engine/commitTime'
import { DiffView } from './DiffView'
import { countChanges } from '@/engine/diffEol'
import { useDiffPref } from '@/store/diffPrefsStore'
import { FileTree } from './FileTree'
import { FileContentView } from './FileContentView'
import { toErrorMessage } from '../engine/errors'
import { diffTargetFromScope } from '@/engine/externalTools'
import { ContextMenu, useContextMenu } from './ContextMenu'
import { externalDiffItems, type ExternalToolsMenu } from './externalToolItems'

type Tab = 'commit' | 'changes' | 'tree'

const NO_FILES: DiffData['files'] = []
const LOADING_NOTE = '正在读取这个提交的改动…'

/**
 * Commit 标签页的平铺列表最多画这么多行（第 73 条）。后端超过 `SUMMARY_FILE_LIMIT`（1000）个文件才只列文件，
 * 没超过的提交行数不会超过它，显示不变；5 万行的平铺列表光渲染就要卡好几秒，完整列表在 Changes 的树里。
 */
export const COMMIT_LIST_LIMIT = 1000

/**
 * 后端只列了文件（`summaryOnly`）时，右侧 diff 按选中的那一个文件单独读（`read_diff_file`）。
 * 写法同文件历史的 `EntryDiff`：只是开关变了时旧的留着、新的回来再换，换了文件才说正在读取。
 */
function FileDiffOnDemand({ repoPath, scope, file, oldFile }: {
  repoPath: string
  scope: string
  file: string
  oldFile: string | null
}) {
  const [diff, setDiff] = useState<DiffData | null>(null)
  const [error, setError] = useState<string | null>(null)
  // 只在要后端重读的开关变了时重读；选项在发请求那一刻取
  const optionsKey = useDiffOptionsKey()
  const shownFor = useRef<string | null>(null)

  useEffect(() => {
    let cancelled = false
    const target = JSON.stringify([repoPath, scope, file, oldFile])
    if (shownFor.current !== target) {
      shownFor.current = target
      setDiff(null)
    }
    setError(null)
    readDiffFile(repoPath, scope, file, oldFile, backendDiffOptions(getDiffPrefs()))
      .then((data) => { if (!cancelled) setDiff(data) })
      .catch((err) => { if (!cancelled) setError(toErrorMessage(err)) })
    return () => { cancelled = true }
    // `optionsKey` 只用来触发重读，选项本身在上面现取
  }, [repoPath, scope, file, oldFile, optionsKey])

  if (error) return <DiffView diff={{ files: [] }} note={`读取改动失败：${error}`} />
  if (!diff) return <div className="diff-note">正在读取这个文件的改动…</div>
  // 带上路径：树默认收起，选中的文件多半藏在没展开的目录里，看 diff 时得知道是哪个文件
  return <DiffView diff={diff} />
}

interface CommitDetailViewProps {
  commit: CommitNode | null
  /** `null` = 这个提交的 diff 还没读回来（`currentDiff`）：说正在读取，不显示上一份。 */
  diff: DiffData | null
  /** 仓库路径，File Tree 标签要用它去读这个提交的整棵树。 */
  repoPath: string | null
  /**
   * 选中另一个提交：svn 节点详情里点开收着的本地提交、或「返回 rN」时用。
   * 必传——那几行是看收起的提交的唯一入口，不能渲染成点了没反应的按钮（2026-10-16 review）。
   */
  onSelectCommit: (id: string) => void
  /** `commit` 是收进这个 svn 节点、不在图上的本地提交时传入，顶上给「返回 rN」。 */
  backTo?: CommitNode | null
  /**
   * 这个提交在图上所在车道的分支（`formatLaneBranch` 的结果）。车道一多，光看图认不出
   * 选中的提交在哪条线上（2026-10-17 用户要求）。图外提交（stash、收进 svn 节点的）没有，传 null。
   */
  branch?: string | null
  /**
   * 这份 diff 是按哪个 scope 读出来的（`selectionDiffScope` 的结果），外部 diff 据此决定两侧。
   * 只认 `commit:` / `range:`；null 或别的值时右键菜单里没有对比项。
   */
  diffScope?: string | null
  /** 外部 diff 工具的菜单项。 */
  externalTools?: ExternalToolsMenu
  /** 文件右键菜单里的「File History」「Blame」；不传时没有这两项。 */
  onOpenFileHistory?: (target: FileHistoryTarget) => void
  /** 文件右键菜单里的「在文件管理器中打开」；不传时没有。三种菜单项都不传时文件没有右键菜单。 */
  onReveal?: (file: string) => void
}

/** 信息条上的分支一栏；三个标签页和 svn 节点共用，换标签页时不该消失。 */
function BranchTag({ branch }: { branch: string | null | undefined }) {
  if (!branch) return null
  return (
    <span className="commit-head-branch" title={`所在分支：${branch}`}>
      ⑂ {branch}
    </span>
  )
}

/** 头像里的字母。没有作者时用「?」：取「SVN 未返回」的「S」会像一个真实作者的首字母。 */
function avatarLetter(commit: CommitNode): string {
  return commit.author === '' ? '?' : commit.author.slice(0, 1).toUpperCase()
}

/** 提交信息条：头像、作者、短 hash、时间、标题。Fork 里三个标签共用这一条。 */
function CommitHeader({ commit, branch }: { commit: CommitNode; branch?: string | null }) {
  const subject = commit.message.split('\n')[0]
  const rewritten = rewrittenTime(commit)
  return (
    <>
      <div className="commit-head">
        <span className="commit-avatar">{avatarLetter(commit)}</span>
        <span className="commit-head-author">{commitAuthorText(commit)}</span>
        <span className="commit-head-sha">{commit.id.slice(0, 7)}</span>
        <span className="commit-head-date" title={rewrittenTitle(commit)}>{commitDateText(commit)}</span>
        <BranchTag branch={branch} />
        <span className="commit-head-subject" title={commit.message}>{subject}</span>
      </div>
      {/* 只在被重放过时出现：说清楚另一个时间是什么，不然和 git log 对不上的人不知道信哪个 */}
      {rewritten !== null && (
        <div className="commit-head-rewritten" title="跟进、rebase、cherry-pick、amend 会把提交时间改成当时；上面显示的是写下提交的时间">
          {`提交时间：${new Date(rewritten * 1000).toLocaleString()}`}
        </div>
      )}
    </>
  )
}

export function CommitDetailView({
  commit, diff, repoPath, onSelectCommit, backTo, branch, diffScope = null, externalTools, onOpenFileHistory, onReveal,
}: CommitDetailViewProps) {
  const [tab, setTab] = useState<Tab>('commit')
  const [picked, setPicked] = useState<string | null>(null)
  const [listing, setListing] = useState<TreeListing | null>(null)
  const [listError, setListError] = useState<string | null>(null)
  // Changes 页与 File Tree 页各记各的分割：一个看 diff、一个看整文件，合适的宽度不一样
  const changesLayout = usePanelLayout(PANEL_GROUP_IDS.commitChanges)
  const treeLayout = usePanelLayout(PANEL_GROUP_IDS.commitTree)
  const { menu, open, close } = useContextMenu()
  const loading = diff === null
  const files = diff?.files ?? NO_FILES
  // 读失败时 files 是空的：不说明的话就成了「这个提交没有改动」（第 72 条）
  const failedNote = diff?.error ? `读取改动失败：${diff.error}` : null
  // 文件太多，后端只列了文件：没有 hunk 也没有行数，右侧按选中文件单独读（第 73 条）
  const summaryOnly = diff?.summaryOnly === true

  // 文件历史 / Blame 从这个提交出发；svn 节点按它的本地基线提交算，见 `historyTargetForCommit`
  const historyItems = (path: string, status: FileStatus | null) =>
    commit
      ? fileHistoryItems(onOpenFileHistory, (tab) => historyTargetForCommit(path, commit, status, tab))
      : []

  // 改动列表里的文件右键：外部 diff 的两侧由 diff scope 决定，改名时左边用旧路径
  const fileContextMenu = (path: string, e: React.MouseEvent) => {
    const file = files.find((f) => f.path === path)
    const target = diffTargetFromScope(diffScope, path, file?.oldPath ?? null)
    const items = [
      ...historyItems(path, file?.status ?? null),
      ...revealItems(onReveal, path),
      ...(externalTools && target ? externalDiffItems(externalTools, target) : []),
    ]
    if (items.length === 0) return
    open(e, items)
  }

  // File Tree 里的文件都在这个提交里，不会是删除
  const treeContextMenu = (path: string, e: React.MouseEvent) => {
    const items = [...historyItems(path, null), ...revealItems(onReveal, path)]
    if (items.length === 0) return
    open(e, items)
  }

  // 增删行数与右侧 diff 同一口径：忽略空白由后端做、已经反映在 hunk 里；忽略换行符在前端做，这里也要算上
  const ignoreEol = useDiffPref('ignoreEol')
  const fileStats = useMemo(
    () =>
      files.slice(0, COMMIT_LIST_LIMIT).map((f) => ({
        path: f.path,
        status: f.status,
        ...countChanges(f.hunks, ignoreEol && !f.binary),
      })),
    [files, ignoreEol],
  )

  const changesTree = useMemo(
    () => buildFileTree(files.map((f) => ({ path: f.path, status: f.status }))),
    [files],
  )

  const fullTree = useMemo(
    () => buildFileTree((listing?.paths ?? []).map((path) => ({ path, status: null }))),
    [listing],
  )

  // 选中项从当前 diff 推出来而不是存起来：换一个提交时上一个选中的文件多半
  // 不在新 diff 里，存着的话右边会空白，还得再写一个 effect 去清它。
  const activePath = picked && files.some((f) => f.path === picked)
    ? picked
    : files[0]?.path ?? null

  // 只留选中的那个文件，但「上下文被后端退回默认」的标记要跟着带过去：它说的是整次读取，
  // 丢掉的话「整个文件」开着、界面却只有 3 行上下文，也没有任何说明（真实窗口实测）
  const contextNarrowed = diff?.contextNarrowed
  const activeDiff: DiffData = useMemo(
    () => ({ files: files.filter((f) => f.path === activePath), contextNarrowed }),
    [files, activePath, contextNarrowed],
  )
  const activeFile = activeDiff.files[0] ?? null

  // 只列了文件时按选中的文件单独读；读不了（没有仓库路径或 scope）就说明，不显示一个空的 diff
  const diffPane = !summaryOnly ? <DiffView diff={activeDiff} showPath={false} />
    : !activeFile ? <DiffView diff={{ files: [] }} />
    : repoPath && diffScope
      ? <FileDiffOnDemand repoPath={repoPath} scope={diffScope} file={activeFile.path} oldFile={activeFile.oldPath} />
      : <div className="diff-note">这个提交的文件太多，没有一次读出改动，这里也读不到单个文件。</div>

  // 改动列表与 diff 的分栏；diff 还没读回来时整块换成一句说明
  // 读失败的说明放进 DiffView：工具栏还在，开关调成了读不出来的样子时能在这里调回去
  const changesSplit = failedNote ? <DiffView diff={{ files: [] }} note={failedNote} />
    : loading ? <div className="diff-note">{LOADING_NOTE}</div> : (
    <div className="commit-split">
      <Group orientation="horizontal" {...changesLayout}>
        <Panel id="files" defaultSize="30%" minSize="15%" maxSize="60%">
          {/* 上千个文件全展开光渲染就要卡住，同 File Tree 标签页默认收起 */}
          <FileTree
            nodes={changesTree}
            selectedPath={activePath}
            onSelect={setPicked}
            defaultOpen={!summaryOnly}
            onContextMenu={fileContextMenu}
          />
        </Panel>
        <Separator className="separator-v" />
        <Panel id="diff" minSize="30%">
          {diffPane}
        </Panel>
      </Group>
      <ContextMenu menu={menu} onClose={close} />
    </div>
  )

  const commitId = commit?.id ?? null
  useEffect(() => {
    if (tab !== 'tree' || !repoPath || !commitId) return
    let cancelled = false
    setListError(null)
    invoke<TreeListing>('list_tree', { path: repoPath, rev: commitId })
      .then((data) => { if (!cancelled) setListing(data) })
      .catch((err) => { if (!cancelled) { setListing(null); setListError(toErrorMessage(err)) } })
    return () => { cancelled = true }
  }, [tab, repoPath, commitId])

  if (!commit) {
    return <div className="commit-detail commit-detail-empty">Select a commit</div>
  }

  // svn 节点。
  //
  // spec §11 的前端改动表写着「svn 节点的 diff 走 `svn diff -c N`」，但 §16 的
  // 分期表把它列在 **Phase 4**。不过前后两版都有本地基线时（交付或更新录下的），
  // 两版基线之差本地就能算（`commitDiffScope` 的 `range:`），这里直接显示；
  // 否则如实说明，而不是给一个空白的文件列表——空白会让人以为这个 revision 什么都没改。
  if (commit.vcs === 'svn') {
    const prevRev = commit.parents[0]?.replace(/^svn:/, '')
    const delivered = deliveredNote(commit)
    return (
      <div className="commit-detail">
        <div className="commit-head">
          <span className="commit-avatar">{avatarLetter(commit)}</span>
          <span className="commit-head-author">{commitAuthorText(commit)}</span>
          <span className="commit-head-sha">r{commit.svnRev}</span>
          <span className="commit-head-date">{commitDateText(commit)}</span>
          <BranchTag branch={branch} />
        </div>
        {/* 三样全空是 SVN 把这条藏起来了，不是谁提交了一条空说明：说清楚，免得以为数据坏了 */}
        {commit.timeUnknown && commit.author === '' && commit.message === '' ? (
          <p className="commit-detail-note">
            SVN 只返回了 revision 号，没有作者、时间和说明。常见原因是这个 revision 改的路径你没有读权限。
          </p>
        ) : (
          <pre className="commit-detail-message">{commit.message}</pre>
        )}
        {delivered && (
          <div className="commit-delivered">
            <div className="commit-delivered-title">
              {delivered.length > 1
                ? `这次交付包含 ${delivered.length} 个本地提交：`
                : '这次交付来自本地提交：'}
            </div>
            {/* 这些提交不在图上，这里是唯一的入口：点开看它自己的改动（2026-10-16 用户要求） */}
            {delivered.map((d) => (
              <button
                key={d.id}
                type="button"
                className="commit-delivered-item"
                title="查看这个提交自己的改动"
                onClick={() => onSelectCommit(d.id)}
              >
                <span className="commit-delivered-sha">{d.id.slice(0, 7)}</span> {d.message}
              </button>
            ))}
          </div>
        )}
        {commit.diffBase ? (
          <>
            <p className="commit-detail-note">相对 r{prevRev} 的变化（只含 git 管理的文件）。</p>
            {changesSplit}
          </>
        ) : (
          // 不猜是谁的提交：交付之后同事紧跟着提交时，自己交付的 revision 也没在本机记过（2026-10-16 review）
          <p className="commit-detail-note">
            {svnDiffGap(commit) === 'prev'
              ? `本机没有记下前一个 revision（r${prevRev}）的内容，算不出这一版改了什么。`
              : `本机没有记下 r${commit.svnRev} 的内容，算不出它改了什么。`}
            看文件差异要联网（<code>svn diff -c {commit.svnRev}</code>），属于 Phase 4，本期还没做。
            {delivered && '上面的本地提交可以点开，看各自的改动。'}
          </p>
        )}
      </div>
    )
  }

  return (
    <div className="commit-detail">
      <div className="commit-detail-tabs">
        {backTo && (
          <button
            type="button"
            className="commit-detail-back"
            onClick={() => onSelectCommit(backTo.id)}
          >
            ← 返回 r{backTo.svnRev}
          </button>
        )}
        <button className={tab === 'commit' ? 'active' : ''} onClick={() => setTab('commit')}>Commit</button>
        <button className={tab === 'changes' ? 'active' : ''} onClick={() => setTab('changes')}>
          Changes{files.length > 0 ? ` (${files.length})` : ''}
        </button>
        <button className={tab === 'tree' ? 'active' : ''} onClick={() => setTab('tree')}>File Tree</button>
      </div>

      <CommitHeader commit={commit} branch={branch} />

      {tab === 'commit' && (
        <div className="commit-info">
          <div className="commit-info-row">
            <span className="commit-info-label">SHA</span>
            <span className="commit-info-sha">{commit.id}</span>
          </div>
          <div className="commit-info-row">
            <span className="commit-info-label">PARENTS</span>
            <span className="commit-info-sha">
              {commit.parents.length > 0 ? commit.parents.map((p) => p.slice(0, 7)).join(' ') : '(none)'}
            </span>
          </div>
          <div className="commit-full-message">{commit.message}</div>
          <div className="commit-files">
            {loading && <div className="diff-note">{LOADING_NOTE}</div>}
            {failedNote && <div className="diff-note">{failedNote}</div>}
            {summaryOnly && (
              <div className="diff-note">
                这个提交改了 {files.length} 个文件，太多了，没有一次读出改动，也没有统计增删行数；
                在 Changes 标签页点开哪个文件就读哪个。
                {files.length > COMMIT_LIST_LIMIT && ` 下面只列前 ${COMMIT_LIST_LIMIT} 个，完整列表在 Changes 标签页。`}
              </div>
            )}
            {fileStats.map((f) => (
              <div key={f.path} className="commit-file-row">
                <span className={`commit-file-status ${f.status}`}>{f.status.slice(0, 1).toUpperCase()}</span>
                <span className="commit-file-path">{f.path}</span>
                {/* 没读内容就没有行数，写 +0/-0 会让人以为文件没改 */}
                {!summaryOnly && <span className="file-stats">+{f.additions}/-{f.deletions}</span>}
              </div>
            ))}
          </div>
        </div>
      )}

      {tab === 'changes' && changesSplit}

      {tab === 'tree' && (
        <div className="commit-split">
          <Group orientation="horizontal" {...treeLayout}>
            <Panel id="tree" defaultSize="30%" minSize="15%" maxSize="60%">
              {listError ? (
                <div className="diff-note">{listError}</div>
              ) : (
                <>
                  {listing?.truncated && (
                    <div className="ft-truncated">文件太多，只显示前 {listing.paths.length} 条</div>
                  )}
                  {/* 整仓文件树可能上万条，默认收起，展开哪层由用户决定 */}
                  <FileTree
                    nodes={fullTree}
                    selectedPath={picked}
                    onSelect={setPicked}
                    defaultOpen={false}
                    onContextMenu={treeContextMenu}
                  />
                </>
              )}
            </Panel>
            <Separator className="separator-v" />
            <Panel id="content" minSize="30%">
              {/* 这里看的是文件在这个提交下的样子，不是它改了什么——那是 Changes 的事 */}
              <FileContentView repoPath={repoPath} rev={commit.id} path={picked} />
            </Panel>
          </Group>
          <ContextMenu menu={menu} onClose={close} />
        </div>
      )}
    </div>
  )
}
