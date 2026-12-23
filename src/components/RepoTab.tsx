import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { invoke } from '@/store/ipc'
import { perfSpan } from '@/store/perf'
import { listen } from '@tauri-apps/api/event'
import { Panel, Group, Separator } from 'react-resizable-panels'
import { PANEL_GROUP_IDS } from '@/engine/layoutMemory'
import { usePanelLayout } from '@/store/layoutStore'
import { GraphView } from './GraphView'
import { parseSearch } from '../engine/commitSearch'
import { searchPathNote } from '../engine/searchPaths'
import { isUnbornHead, unbornGraphHint } from '../engine/workdir'
import { useSearchPaths } from '../store/searchPathsStore'
import { BranchView } from './BranchView'
import { TagView } from './TagView'
import { WorktreeView } from './WorktreeView'
import { CommitDetailView } from './CommitDetailView'
import { LocalChangesView } from './LocalChangesView'
import { FileHistoryView } from './FileHistoryView'
import {
  graphSelectionFor,
  historyTargetForWorkdir,
  workdirHistoryInfo,
  type FileHistoryTab,
  type FileHistoryTarget,
} from '@/engine/fileHistory'
import { repoScopeEntries, type RepoPaletteProvider } from '@/engine/paletteEntries'
import { planCustomCommand } from '@/engine/customCommands'
import { useRegisterWhileActive } from './useRegisterWhileActive'
import { Toolbar, useToolbarRunner } from './Toolbar'
import { useCustomCommands } from '../store/customCommandsStore'
import { runGitOp } from './gitOpRunner'
import { StashView } from './StashView'
import {
  useRepoStore,
  useRepoEffects,
  checkRemoteDeletable,
  forgetGoneRemoteBranch,
  svnInitHybrid,
  svnPreflightCheck,
  svnRebuildBaseline,
  svnExtensions,
  svnExtensionsPreview,
  svnAppendExtensions,
  svnCheckBaseline,
  svnGetUser,
  svnMigrateEol,
  svnRestoreLocalOnly,
  svnLocalOnlyFiles,
  svnSetLocalOnly,
  svnSplitLocalOnly,
  svnPendingRestores,
  svnBaselineMismatch,
  svnDismissPendingRestores,
  svnSetUser,
  svnResolveConflict,
  svnUpdateConflicts,
  tsvnHooksRegister,
  tsvnHooksStatus,
  tsvnHooksUnregister,
  listHeadFiles,
} from '../store/repoStore'
import { useSvnConflictsDialog } from './SvnConflictsDialog'
import type { SvnConflict } from '../engine/svnConflicts'
import TsvnHooksDialog from './TsvnHooksDialog'
import SvnExtensionsDialog from './SvnExtensionsDialog'
import { toErrorCode, toErrorMessage } from '../engine/errors'
import type { ConflictSide, TakeSideResult } from '../engine/conflictView'
import type { HookHealth, TsvnHooksStatus } from '../engine/tsvnHooks'
import { createSvnSyncFlow } from './svnSyncFlow'
import { reportAutoFollowBlocked } from '@/store/attentionStore'
import { createSvnSyncOutFlow } from './svnSyncOutFlow'
import type { SyncActionBusy } from './svnFlowShared'
import { createGroupCommitFlow } from './svnGroupCommitFlow'
import { useDeliverDialog } from './DeliverDialog'
import { GroupCommitDialog, type GroupCommitRequest } from './GroupCommitDialog'
import { parseGroup } from '../engine/svnGroupCommit'
import { useFollowReportDialog } from './FollowReportDialog'
import { useFollowConflictDialog } from './FollowConflictDialog'
import { SplitLocalOnlyDialog, type SplitLocalOnlyRequest } from './SplitLocalOnlyDialog'
import { describeLocalOnlyEditDone, describeLocalOnlyToggle, type LocalOnlyEditOutcome } from '../engine/localOnlyEdit'
import {
  autoFollowKey,
  describeAutoFollowDone,
  describeRestoreSkips,
  driftDiffTarget,
  heldBackFor,
  keepOnNewFollow,
  type AutoFollowSkip,
  type AutoRetry,
  type FollowConflictFile,
  type FollowReport,
  type HeldBackPin,
  type PendingRestore,
} from '../engine/svnFollow'
import { readAppSettings } from '@/store/appSettingsStore'
import SvnInitWizard from './SvnInitWizard'
import BaselineBanner from './BaselineBanner'
import { RepoStateBanner } from './RepoStateBanner'
import { baselineMap, findDelivered, selectionDiffScope } from '../engine/svnGraph'
import { describeToolExit, toolFor } from '@/engine/externalTools'
import { currentDiff } from '@/engine/currentDiff'
import {
  runBranchDeletion,
  type BranchDeletionStep,
  type DeleteBranchTargets,
} from '@/engine/deleteBranchTargets'
import {
  changesRows,
  changesDiffScope,
  emptyFileSelection,
  firstConflictSelection,
  reconcileSelection,
  type FileSelection,
} from '@/engine/fileSelection'
import {
  openExternalDiff,
  openExternalMerge,
  openSvnConflictMerge,
  revealInFileManager,
  useExternalToolExit,
  useExternalTools,
} from '@/store/externalToolsStore'
import type { ExternalToolsMenu } from './externalToolItems'
import { computeLaneBranches, formatLaneBranch } from '../engine/laneBranch'
import { describeHealth, describePinned, type Health } from '../engine/svnInit'
import { MIGRATE_EOL_WARNING } from '../engine/svnSync'
import { svnSyncBlockedReason } from '@/engine/svnJournal'
import { needsRecovery } from '../engine/syncRecovery'
import { useStrandedEdits } from './useStrandedEdits'
import SyncRecoveryDialog from './SyncRecoveryDialog'
import {
  manualCheckBlockedReason,
  mismatchAckAfterCheck,
  mismatchCheckApplies,
  MISMATCH_DEBOUNCE_MS,
  type BaselineMismatch,
} from '../engine/svnMismatch'
import { createSingleFlight } from '@/engine/singleFlight'
import { samePath } from '../engine/path'
import { branchOfWorktree, worktreeOfBranch } from '../engine/sidebarLink'
import { isProtectedBaseline, visibleSections } from '../engine/capabilities'
import { describeDiscard } from '../engine/discardConfirm'
import { countConflicts, operationControls, repoStateBanner, type OperationControls } from '../engine/conflicts'
import { usePrompt } from './PromptDialog'
import { MergeDriverBanner } from './MergeDriverBanner'
import { useAutoFetch } from './useAutoFetch'
import type { TabStatus } from '../engine/autoFetch'
import { mergeRiskConfirm, triggersMerge } from '@/engine/mergeDrivers'
import { useConfirm } from './ConfirmDialog'
import { BaselineCheckDialog, type BaselineCheckState } from './BaselineCheckDialog'
import { copyWithToast } from './FeedbackLayer'
import { feedback, scopedFeedback } from '../store/feedbackStore'
import { defaultWorktreeName, worktreeNameProblem } from '../engine/worktreeName'
import { open as openFileDialog, save } from '@tauri-apps/plugin-dialog'
import type { CommitNode, Worktree } from '../engine/types'
import { commitBeforeFollowWarning } from '@/engine/svnCommitGuard'
import {
  commitMenu,
  formatCommitInfo,
  planCommitCommand,
  shortHash,
  type CommitAction,
} from '../engine/commitActions'

/** `history` = 某个文件的历史与 Blame（决策 D3），从文件右键菜单进，侧边栏两项都不高亮。 */
type ViewMode = 'commits' | 'changes' | 'history'

/** 确认框上按钮的文字，照抄菜单项的动词，点下去做什么一目了然。 */
const CONFIRM_LABELS: Partial<Record<CommitAction, string>> = {
  checkout: 'Checkout',
  'cherry-pick': 'Cherry Pick',
  revert: 'Revert',
}

/** 确认框转圈时、做完提示时用的动词（计划 2026-12-22-ui-feedback Task 3）。 */
const COMMIT_ACTION_VERBS: Partial<Record<CommitAction, string>> = {
  checkout: '切换到',
  'cherry-pick': '拣选',
  revert: '还原',
}

function LocalChangesIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2">
      <path d="M3.5 1.5h6l3 3v10h-9z" />
      <path d="M8 7v4M6 9h4" />
    </svg>
  )
}

function AllCommitsIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.2">
      <circle cx="5" cy="4" r="1.6" />
      <circle cx="5" cy="12" r="1.6" />
      <path d="M5 5.6v4.8M5 4h6" />
    </svg>
  )
}

function SidebarNav({ mode, changeCount, onChange }: { mode: ViewMode; changeCount: number; onChange: (m: ViewMode) => void }) {
  return (
    <div className="sidebar-nav">
      <div
        className={mode === 'changes' ? 'sidebar-nav-item selected' : 'sidebar-nav-item'}
        onClick={() => onChange('changes')}
      >
        <LocalChangesIcon />
        <span>Local Changes{changeCount > 0 ? ` (${changeCount})` : ''}</span>
      </div>
      <div
        className={mode === 'commits' ? 'sidebar-nav-item selected' : 'sidebar-nav-item'}
        onClick={() => onChange('commits')}
      >
        <AllCommitsIcon />
        <span>All Commits</span>
      </div>
    </div>
  )
}

interface RepoTabProps {
  /** 本标签打开的仓库/worktree 路径。 */
  repoPath: string
  /** 这个标签是不是当前显示的那个（所有标签都保持挂载）。 */
  active: boolean
  /** 所有标签已打开的路径，用于标记「已打开」。 */
  openPaths: string[]
  onOpenInNewTab: (path: string) => void
  /**
   * 这个目录已经被删掉了，开着它的标签该关掉；返回是否真有标签被关掉。
   *
   * 删 worktree 影响的是**别的**标签（当前标签自己的 worktree 删不了：侧边栏
   * 禁着按钮，删分支那条路也被「不能删 HEAD 所在分支」挡住），所以只能由
   * App 来关。
   */
  onRepoRemoved: (path: string) => void
  /** 活动时把命令面板要的条目和执行函数登记给 App；不活动或卸载时登记 null。 */
  onPaletteProvider?: (provider: RepoPaletteProvider | null) => void
  /** 把标签栏要显示的状态（落后数、上次自动 Fetch）按 `repoPath` 报给 App；没显示的标签也报。 */
  onTabStatus?: (path: string, status: TabStatus) => void
}

/**
 * 一个标签页的全部内容。
 *
 * 每个实例持有自己的 `useRepoStore`，所以标签之间的 commits / 选中 / staging
 * 互不影响；`repo-changed` 事件在 store 内按路径过滤。
 */
export function RepoTab({
  repoPath, active, openPaths, onOpenInNewTab, onRepoRemoved, onPaletteProvider, onTabStatus,
}: RepoTabProps) {
  const {
    state, openRepo, refreshHead, refreshHeadInfo, refreshGraph, refreshStatus, refreshWorktrees, refreshMergeDrivers,
    refreshDiff, refreshUpstream, refreshStashes, refreshPullRequests,
    refreshSvnSync, svnSyncMark, applyFollowedSync, refreshSvnEol, refreshSvnSyncState, refreshSvnBranchesBehind, checkSvnSyncIfChanged, checkSvnSyncIfHeadMoved, noteOwnCommit, checkSvnSyncOnFocus, freshSvnSync, markSvnFollowOnBlur, fetchSvnLog, refreshSvnAudit, auditSvnIfDue, noteRepoChanged,
    selectCommit, clearError, reportError, wantedDiffScope, refreshChanges: refreshChangesIn, afterIndexWrite,
  } = useRepoStore()
  const [repoState, setRepoState] = useState<string>('normal')
  // 侧边栏分区按后端能力裁剪。SVN 混合仓库下 tag / worktree 整块不渲染
  // ——`create_tag` 与整个 commands/worktree.rs 都还没进接缝，仍直接跑 git CLI。
  const sections = visibleSections(state.capabilities)
  const [viewMode, setViewMode] = useState<ViewMode>('commits')
  // 文件历史视图看哪个文件；`seq` 每次打开递增，当 key 用：再从别处打开同一个文件也要从头读、回到打开时的选中
  const [fileHistory, setFileHistory] = useState<{ target: FileHistoryTarget; seq: number } | null>(null)
  // 从哪个视图进的文件历史，「← 返回」回到那里
  const [historyReturn, setHistoryReturn] = useState<'commits' | 'changes'>('commits')
  const openFileHistory = useCallback((target: FileHistoryTarget) => {
    setFileHistory((cur) => ({ target, seq: (cur?.seq ?? 0) + 1 }))
    if (viewMode !== 'history') setHistoryReturn(viewMode)
    setViewMode('history')
  }, [viewMode])
  // 面板分割比例记在所有仓库标签共用的存档里：拖宽侧边栏是对「这个应用」的偏好，不是对某个仓库的
  const mainLayout = usePanelLayout(PANEL_GROUP_IDS.repoMain)
  const commitsLayout = usePanelLayout(PANEL_GROUP_IDS.repoCommits)
  // 「本地改动」的选中放在这里而不是 `LocalChangesView` 里：右侧 diff 按选中文件所在的区读
  // （Unstaged 读暂存区对比工作区，Staged 读 HEAD 对比暂存区，第 65 条），读哪个区要在
  // 渲染时就算出来——等子组件挂载后再报上来的话，第一次渲染会先读错一个区
  const [changesSelection, setChangesSelection] = useState<FileSelection>(emptyFileSelection)
  // 点冲突横幅的请求计数，见 `LocalChangesView` 的 `revealSeq`。离开本地改动就归零：
  // 之后从侧边栏切回来重新挂载时，不该再展开、滚动、抢焦点一次
  const [conflictRevealSeq, setConflictRevealSeq] = useState(0)
  useEffect(() => {
    if (viewMode !== 'changes') setConflictRevealSeq(0)
  }, [viewMode])
  // 每次 store 更新都会重渲染，文件可能上万个：只在选中或状态变了时重算
  const changesScope = useMemo(
    () => changesDiffScope(changesSelection, state.status),
    [changesSelection, state.status],
  )
  // 操作之后的刷新回调要拿最新的选中算区，闭包里那份是点击那一刻的
  const changesSelectionRef = useRef(changesSelection)
  changesSelectionRef.current = changesSelection
  // 状态变了就把选中对齐后存回去（文件被整份暂存时跟到 Staged）。渲染时读哪个区已经按对齐后的
  // 那份算了，这里只是存档：不存的话 a.txt 之后再被改动、两边都有时，选中会跳回 Unstaged。
  // 放在选中的持有者这里而不是 LocalChangesView：在提交图视图里它没挂载，状态照样会变
  useEffect(() => {
    // 按行对齐（文件夹行 `目录/` 也在里面）：只用文件列表的话，选中的文件夹会被当成不在了清掉
    const paths = changesRows(state.status)
    // 没变时 reconcileSelection 返回同一个对象，setState 不会触发渲染
    setChangesSelection((s) => reconcileSelection(s, paths.unstaged, paths.staged))
  }, [state.status])
  const [selectedBranch, setSelectedBranch] = useState<string | null>(null)
  const [selectedTag, setSelectedTag] = useState<string | null>(null)
  /** 选中的 worktree 的路径。不存名字：名字是目录名，不同位置的同名目录会撞。 */
  const [selectedWorktree, setSelectedWorktree] = useState<string | null>(null)
  // 侧边栏单击定位的请求计数，见 GraphView 的 `revealSeq`
  const [revealSeq, setRevealSeq] = useState(0)
  // 提交图搜索框里的原文。放在这里而不是 GraphView 里：切到 Local Changes / 文件历史时
  // GraphView 会被卸载，回来时搜索词还得在
  const [graphSearch, setGraphSearch] = useState('')
  // 搜索时按需读每一行的改动路径。结果跟着仓库走，同样放在这里：GraphView 卸载再回来不用重读
  const graphSearching = parseSearch(graphSearch).length > 0
  const searchPaths = useSearchPaths(repoPath, state.commits, graphSearching, state.capabilities.vcs === 'svn')
  const searchPathNoteText = searchPathNote(searchPaths.status)

  /** 选中并把 graph 滚到这个提交；选中没变（再点同一个分支）时也要重新滚。 */
  const revealCommit = useCallback((hash: string) => {
    selectCommit(hash)
    setRevealSeq((n) => n + 1)
  }, [selectCommit])
  const { prompt, dialog: promptDialog } = usePrompt()
  const { confirm, dialog: confirmDialog } = useConfirm()
  const { deliver, dialog: deliverDialog } = useDeliverDialog()
  const { showFollowReport, dialog: followReportDialog } = useFollowReportDialog()
  const { showFollowConflict, dialog: followConflictDialog } = useFollowConflictDialog()
  const { showSvnConflicts, dialog: svnConflictsDialog } = useSvnConflictsDialog()
  // 跟进执行中（svnSyncFlow 写），横幅上的按钮据此禁用
  const [following, setFollowing] = useState(false)
  // 未收尾横幅上执行中的那颗按钮（更新、交付两个流程写）：rebase 冲突时的「继续」不弹框，进度在按钮上
  const [syncActionBusy, setSyncActionBusy] = useState<SyncActionBusy | null>(null)
  // 自动跟进（事故分析 6.12）：没自动的原因（按现场 key 记，过时的不显示）与完成后的提示
  const [autoSkip, setAutoSkip] = useState<(AutoFollowSkip & { key: string }) | null>(null)
  const [autoFollowed, setAutoFollowed] = useState<FollowReport | null>(null)
  // 上一次部分自动跟进留下的文件：横幅一直按原因列着，不随提示收起（使用报告 2026-11-23）
  const [heldPin, setHeldPin] = useState<HeldBackPin | null>(null)
  // 「N 个文件缺 Local-Only 补丁」横幅（计划 2026-11-12-auto-restore-local-only 的 C）
  const [pendingRestores, setPendingRestores] = useState<PendingRestore[]>([])
  const [restoreBusy, setRestoreBusy] = useState(false)
  /** 「拆出部分文件上服务器」弹框；`null` 时不显示。 */
  const [splitRequest, setSplitRequest] = useState<SplitLocalOnlyRequest | null>(null)
  // 只认最后一次查询的结果：状态刷新很密，早发的请求晚回来会盖掉新的（review L5）
  const pendingSeq = useRef(0)
  const svnTab = state.capabilities.vcs === 'svn'
  const refreshPendingRestores = useCallback(async () => {
    const seq = ++pendingSeq.current
    let list: PendingRestore[] = []
    if (svnTab) {
      try {
        list = await svnPendingRestores(repoPath)
      } catch (err) {
        // 只是提醒：读不出来就不挂，不进错误条
        console.warn('读待放回的 Local-Only 补丁失败：', err)
      }
    }
    if (seq === pendingSeq.current) setPendingRestores(list)
  }, [svnTab, repoPath])
  // 跟着状态刷新：跟进、放回、用户自己改文件之后「本地改动」都会变。清单为空时后端不碰 git
  useEffect(() => {
    void refreshPendingRestores()
  }, [refreshPendingRestores, state.status])
  // 「jkk 与 TortoiseSVN 看法不一致」横幅（设计 2026-11-25 §6）。同「缺 Local-Only 补丁」：跟着
  // 「本地改动」刷新查，只认最后一次查询的结果
  const [mismatch, setMismatch] = useState<BaselineMismatch | null>(null)
  // 体检报「基线没问题」时的那组文件（`mismatchKey`）：同一组不再挂（§6.2）
  const [mismatchAck, setMismatchAck] = useState<string | null>(null)
  const mismatchSeq = useRef(0)
  // 同一时刻只跑一个查询，在跑时再来的只补跑一次（每次查询都起一个 svn 进程，2026-11-25 独立 review）
  const mismatchFlight = useRef(createSingleFlight())
  const mismatchApplies = mismatchCheckApplies(
    svnTab,
    state.svnSync,
    state.svnEol,
    state.svnSyncState,
  )
  useEffect(() => {
    const seq = ++mismatchSeq.current
    // 前提不成立时这条判据会误报（`mismatchCheckApplies`）；没有本地改动时必然为空，省一次 IPC
    const empty = state.status.staged.length === 0 && state.status.unstaged.length === 0
    if (!mismatchApplies || empty) {
      setMismatch(null)
      return
    }
    // 防抖：编辑停下来再查（`MISMATCH_DEBOUNCE_MS`）。期间又刷新了就由新的这一轮接手
    const timer = window.setTimeout(() => {
      mismatchFlight.current.run('mismatch', () => svnBaselineMismatch(repoPath)).then(
        (m) => {
          if (seq === mismatchSeq.current) setMismatch(m)
        },
        (err) => {
          // 只是提醒：读不出来就不挂，不进错误条
          console.warn('判定 jkk 与 TortoiseSVN 是否一致失败：', err)
          if (seq === mismatchSeq.current) setMismatch(null)
        },
      )
    }, MISMATCH_DEBOUNCE_MS)
    return () => window.clearTimeout(timer)
  }, [mismatchApplies, repoPath, state.status])
  // 试过的现场：同一个现场只试一次（见 `autoFollowKey`）。放 ref：effect 里读写，不该引起渲染。
  // 流程（svnSyncFlow）也写它：部分跟进后剩下的现场直接记成试过；被 SVN 冲突拦下的现场放掉，
  // 判定下一次写回时再试
  const autoTried = useRef<string | null>(null)
  // 同一现场被「录制期间文件被改了」拦下的次数，流程据此定时再试（`filesChangedRetry`）。理由同 `autoTried`
  const autoRetry = useRef<AutoRetry | null>(null)
  // 流程在下面 loading 的提前 return 之后才建出来，effect 经这个 ref 调它
  const autoFollowRef = useRef<((key: string) => boolean) | null>(null)
  // 应用内「提交」从提交前的检查到 commit 结束（review 中-3）：提交前的检查会刷新判定，effect 不能在
  // 这时发起自动跟进，否则跟进的 index.lock / 分支 CAS 与 `git commit` 交错。提交结束时 `autoNudge`
  // 加一，让 effect 再看一次（用户在提醒框里取消提交时 HEAD 不变，判定也不会再写回）
  const committing = useRef(false)
  const [autoNudge, setAutoNudge] = useState(0)
  // TortoiseSVN 钩子（C1h）：健康状态给横幅；注册框开着时是读到的状态
  const [hooksHealth, setHooksHealth] = useState<HookHealth | null>(null)
  /** 体检基线框（计划 2026-12-22-ui-feedback Task 1）。null 是没在体检、框也没开。 */
  const [baselineCheck, setBaselineCheck] = useState<BaselineCheckState | null>(null)
  /** 体检做完那一刻框是不是放到后台了：在 setState 外面读，提示不能在 updater 里发（StrictMode 会调两次）。 */
  const baselineCheckRef = useRef(baselineCheck)
  baselineCheckRef.current = baselineCheck
  /** 本标签的「进行中」与提示，都记上这个仓库（计划 2026-12-22-ui-feedback）。 */
  const fb = useMemo(() => scopedFeedback(feedback, repoPath), [repoPath])
  const [hooksDialog, setHooksDialog] = useState<TsvnHooksStatus | null>(null)
  const [hooksBusy, setHooksBusy] = useState(false)
  const [hooksError, setHooksError] = useState<string | null>(null)
  // 「纳入更多扩展名」框：`null` = 没开；开着时清单可能还在读（`current: null`）
  const [extensionsDialog, setExtensionsDialog] = useState<{
    current: string[] | null
    error?: string
  } | null>(null)
  // 「更新」或「交付」流程是否在走（svnSyncFlow / svnSyncOutFlow 共用一个：两个确认框会
  // 互相顶替，PR #49 Codex review #5）。hook 必须排在下面 loading 的提前 return 之前
  const syncFlowRunning = useRef(false)
  // 交付对话框的提交信息草稿：没交付成功时关掉框，下次打开还在（spec §13）
  const deliverDraft = useRef('')
  // 按组提交框（计划 2026-12-17-svn-group-commit-pr1 Task 6）；`null` 时不显示。打开它的函数要用到
  // 早退之后才建出来的跟进流程，右键菜单（早退之前的 useCallback）经 ref 转交
  // `id` 做 key：横幅上「恢复」时框可能正开着，换成结果视图要重新挂载，不能沿用旧框的状态
  const [groupCommit, setGroupCommit] = useState<{ id: number; request: GroupCommitRequest } | null>(null)
  const groupCommitSeq = useRef(0)
  const groupCommitRef = useRef<(group?: string) => void>(() => {})

  /**
   * 应用发起会触发合并的操作之前，重新检查 merge driver（spec §4.6）。
   *
   * 只在「完全没配」时弹危险确认框，默认按钮是取消；返回 false 时调用方不再继续。
   * 用刚查到的结果，不用 state 里的旧值：用户可能刚改完 git 配置。
   * 检查本身失败（invoke 抛错）时放行并报错——检查未完成不等于有风险，拦住会让合并做不了。
   */
  const guardMerge = useCallback(async (): Promise<boolean> => {
    const path = state.path
    if (!path) return false
    try {
      const request = mergeRiskConfirm(await refreshMergeDrivers(path))
      return request ? await confirm(request) : true
    } catch (err) {
      reportError(err)
      return true
    }
  }, [state.path, refreshMergeDrivers, confirm, reportError])

  useRepoEffects(
    state,
    { refreshHeadInfo, refreshGraph, refreshStatus, refreshWorktrees, refreshMergeDrivers, refreshDiff, refreshUpstream, refreshStashes, checkSvnSyncIfChanged, checkSvnSyncIfHeadMoved, checkSvnSyncOnFocus, markSvnFollowOnBlur, refreshSvnSyncState, refreshSvnBranchesBehind, auditSvnIfDue, noteRepoChanged, wantedDiffScope, reportError },
    // 文件历史视图自己读数据；这里按要回去的那个视图读，返回时不用再等一次
    viewMode === 'history' ? historyReturn : viewMode,
    changesScope,
    active,
  )

  /**
   * 自动跟进用的 merge driver 检查：与 `guardMerge` 同一个判据，但不弹框，有风险就返回原因。
   * 检查本身失败时不自动（`guardMerge` 在这时放行，是因为有人在场点了按钮）。
   */
  const mergeRiskForAuto = useCallback(async (): Promise<string | null> => {
    const path = state.path
    if (!path) return '仓库还没打开完。'
    try {
      const request = mergeRiskConfirm(await refreshMergeDrivers(path))
      return request ? `${request.message}${request.warning}点「跟进」会先请你确认。` : null
    } catch (err) {
      return `没能检查 merge driver 的配置（${toErrorMessage(err)}）。点「跟进」照样可以完成。`
    }
  }, [state.path, refreshMergeDrivers])

  // 判定写回 ExternallyAdvanced 就自动跟进一次（事故分析 6.12）。只在当前标签：报告与提示要有人看得见，
  // 切回来时 effect 会再跑。有流程在走时不记现场，那个流程收尾刷新判定之后 svnSync 会再变
  useEffect(() => {
    if (!active || state.capabilities.vcs !== 'svn' || committing.current) return
    const key = autoFollowKey(state.svnSync, state.headHash)
    if (!key || autoTried.current === key) return
    if (autoFollowRef.current?.(key)) autoTried.current = key
  }, [active, state.capabilities.vcs, state.svnSync, state.headHash, autoNudge])

  // 横幅上「没有自动跟进」的那行原因：只认当前现场的（`autoFollowKey`），现场变了旧原因就不作数
  const autoSkipNow =
    autoSkip && autoSkip.key === autoFollowKey(state.svnSync, state.headHash) ? autoSkip : null
  const autoFollowBlocked = autoSkipNow?.message ?? null
  // 同一行原因也挂到任务栏和托盘上（使用报告 9.5）：人不在看这个窗口时横幅没人看见。
  // 原因行没了就撤；标签关掉时也撤，不留一个没有出处的角标
  useEffect(() => {
    reportAutoFollowBlocked(repoPath, autoFollowBlocked)
  }, [repoPath, autoFollowBlocked])
  useEffect(() => () => reportAutoFollowBlocked(repoPath, null), [repoPath])

  useEffect(() => {
    openRepo(repoPath)
  }, [openRepo, repoPath])

  useEffect(() => {
    if (!state.path) return
    const path = state.path
    let cancelled = false
    // 先 await unwatch 再 watch，否则两个命令的先后顺序不确定
    void (async () => {
      await invoke('unwatch_repo', { path })
      if (cancelled) return
      await invoke('watch_repo', { path })
    })()
    return () => {
      cancelled = true
      void invoke('unwatch_repo', { path })
    }
  }, [state.path])

  // merge / rebase 横幅要跟着仓库变化走，否则冲突开始或解决后横幅会一直是旧值
  useEffect(() => {
    const path = state.path
    if (!path) return
    // 换仓库时先清掉上一个仓库的状态；之后单次读取失败则保留上一次读到的值
    // ——文件事件密集时 Repository::open 偶发失败，不能让进行中的 merge 横幅凭空消失
    setRepoState('normal')
    const read = () => {
      void invoke<string>('repo_state', { path }).then(setRepoState).catch(() => {})
    }
    read()
    let unlisten: (() => void) | undefined
    void listen<string>('repo-changed', (e) => { if (samePath(e.payload, path)) read() })
      .then((fn) => { unlisten = fn })
    return () => { unlisten?.() }
  }, [state.path])

  // 更新停在恢复框上时，有没有别的程序在改 git 管的文件（设计 2026-12-05 §5.5）
  const strandedEdits = useStrandedEdits(
    state.capabilities.vcs === 'svn' && needsRecovery(state.svnSyncState) ? state.path : null,
  )

  /**
   * 写操作之后刷新「本地改动」，按刷新后的状态与最新的选中算读哪个区（store 的 `refreshChanges`）。
   * `touched`：只改了 index 的 Stage / Unstage 传刚操作的路径，状态只重读这几个路径。
   */
  const refreshChanges = useCallback(
    (path: string, touched?: string[]) => refreshChangesIn(path, () => changesSelectionRef.current, touched),
    [refreshChangesIn],
  )

  // 性能记录模式下整体一个 `commit` span，各步一个子 span（设计 §4.4）。函数体没有重新缩进
  const handleCommit = useCallback((msg: string, amend: boolean): Promise<boolean> => perfSpan('commit', async () => {
    const path = state.path
    if (!path) return false
    // 跟进（自动的或按钮的）正拿着索引锁、要 CAS 分支：这时提交只会撞锁或让跟进中途回退（review 中-3）
    if (following) {
      reportError('正在跟进 SVN 侧的新内容，等它做完再提交。写好的说明留着。')
      return false
    }
    committing.current = true
    try {
      // 事故分析 6.6：SVN 带进来的内容还没跟进就提交，会被记成「你的提交」（11-05 的快照提交）。
      // 结论先刷一次：TortoiseSVN 刚更新完时 state 里的可能还是旧的（review 第 4 条）
      if (state.capabilities.vcs === 'svn') {
        const staged = (state.status?.staged ?? []).map((f) => f.path)
        if (staged.length > 0) {
          const warning = commitBeforeFollowWarning(staged, await perfSpan('commit.freshSvnSync', () => freshSvnSync(path)))
          // 等用户回答的时间单独一段，免得把整段 commit 的耗时撑大还看不出来
          if (warning && !(await perfSpan('commit.confirm', () => confirm({ ...warning, focusCancel: true })))) return false
        }
      }
      try {
        await perfSpan('commit.invoke', () => invoke('commit', { path, message: msg, amend }))
      } catch (err) {
        reportError(err)
        // 没提交上（hook 拒绝、同步进行中……）：写好的说明留着（review 第 6 条）
        return false
      }
      // 提交已经成功：刷新失败不影响「说明可以清空」。
      // 几项并发、状态不排在读图后面（H5）：提交写了 refs，监听约半秒后会发起一轮全量状态读取。串行的话
      // 状态读取排在读图后面，多半撞上监听那一轮、要等它读完再补读一轮，提交要等两轮全量状态。
      // 和读图同时发的话监听那轮排到它后面补跑，提交只等自己这一轮
      await Promise.all([
        // 普通提交叠在原来的 HEAD 上，第二档的结论不变：记下新 HEAD，监听随后就不再跑那两次秒级的
        // svn status（H1）。amend 换了父提交，照常校验。要赶在监听（去抖 300 ms）之前；它只读一次 HEAD
        // （libgit2，毫秒级），排在状态前面不拖慢状态
        // 三项各一个子 span：并发之后时间线上看得出谁在等谁（性能记录模式，决策日志 D4）
        state.capabilities.vcs === 'svn' && !amend
          ? perfSpan('commit.noteOwnCommit', () => noteOwnCommit(path)).catch(() => undefined)
          : undefined,
        perfSpan('commit.refreshChanges', () => refreshChanges(path)).catch(reportError),
        perfSpan('commit.refreshGraph', () => refreshGraph(path)).catch(reportError),
        // 第 74 条：这次提交可能刚结束 merge / cherry-pick / revert。不等监听：按钮还叫「提交合并」、
        // 还写着「Staged 为空也可以提交」的话，用户会照着再点一次
        repoState !== 'normal'
          ? invoke<string>('repo_state', { path }).then(setRepoState).catch(() => undefined)
          : undefined,
      ])
      return true
    } finally {
      committing.current = false
      setAutoNudge((n) => n + 1)
    }
  }, { staged: state.status?.staged.length ?? 0, amend }, (committed) => committed), [state.path, state.capabilities.vcs, state.status, following, freshSvnSync, noteOwnCommit, confirm, refreshGraph, refreshChanges, reportError, repoState])

  /** 返回命令成没成（`runGitOp`）；没跑（没打开仓库、合并前确认没过）也是 false。 */
  const runAndRefresh = useCallback(async (cmd: string, args: Record<string, unknown>, refresh: () => Promise<void>): Promise<boolean> => {
    if (!state.path) return false
    // stash apply / pop 也会调用 merge driver（Task 10 实测）
    if (triggersMerge(cmd) && !(await guardMerge())) return false
    return runGitOp({ invoke, clearError, reportError }, cmd, { path: state.path, ...args }, refresh)
  }, [state.path, clearError, reportError, guardMerge])

  /**
   * Stage / Unstage。不走 `runAndRefresh`：它在命令失败时不刷新，原来有文件监听兜底，而本应用自己写的
   * index 现在不再触发监听（6.13 方案 B）。`git add` 可能写进去一部分再以非 0 退出（比如有一个路径
   * 刚被忽略），所以失败也要刷新，而且按全量读：不知道哪些路径真的变了（独立 review 第 3 条）。
   */
  const writeIndex = useCallback(async (cmd: 'stage' | 'unstage', paths: string[]) => {
    const path = state.path
    if (!path) return
    let ok = true
    try {
      await invoke(cmd, { path, paths })
    } catch (err) {
      ok = false
      reportError(err)
    }
    try {
      await refreshChanges(path, ok ? paths : undefined)
    } catch (err) {
      reportError(err)
    }
    afterIndexWrite(path)
  }, [state.path, reportError, refreshChanges, afterIndexWrite])

  /** 工具栏动作：跑完把所有受影响的状态刷一遍。 */
  /** `guarded`：调用方已经问过合并风险（提交右键菜单先问再开转圈的确认框，独立 review 第 4 条）。 */
  const runToolbar = useCallback(async (command: string, args: Record<string, unknown>, guarded = false): Promise<boolean> => {
    const path = state.path
    if (!path) return false
    const before = state.headHash
    if (!guarded && triggersMerge(command) && !(await guardMerge())) return false
    return runGitOp({ invoke, clearError, reportError }, command, { path, ...args }, async () => {
      // fetch/pull/push/stash 会同时影响图、状态、上游计数和 stash 列表
      const after = await refreshHead(path)
      // HEAD 动了才把选中挪过去：pull 会动，fetch/push/stash 不会，
      // 不加这个判断的话点 Fetch 也会把你正在看的提交拽走
      await refreshGraph(path, after, after !== before)
      await refreshStatus(path)
      await refreshUpstream(path)
      await refreshStashes(path)
      // 只有这三个动作会改变「分支有没有 PR」的答案：push 常常紧跟着开 PR，
      // fetch/pull 则可能带回别人刚开的。stash / cherry-pick 之类不碰远端，
      // 让它们也发一次网络请求纯属浪费。不 await——徽章晚一两秒出现无所谓，
      // 但不能让 push 的反馈被 gh 拖住。
      if (command === 'fetch' || command === 'pull' || command === 'push') {
        void refreshPullRequests(path)
      }
    })
  }, [state.path, state.headHash, refreshHead, refreshGraph, refreshStatus, refreshUpstream, refreshStashes, refreshPullRequests, clearError, reportError, guardMerge])

  /**
   * 二进制冲突整个取一边（第 51 条）。不走 `runAndRefresh`：失败也要刷新——`checkout` 成功、紧接着的
   * `add` 撞上 index.lock 时，工作区已经换了内容、路径还是冲突，列表不刷就停在旧样子（review 第 7 条）。
   * 后端说工作区和 HEAD 不同（`take_side_overwrite`）时不报错，交回去让界面先确认。
   */
  const handleTakeSide = useCallback(async (file: string, side: ConflictSide, overwrite: boolean): Promise<TakeSideResult> => {
    const path = state.path
    if (!path) return 'done'
    let result: TakeSideResult = 'done'
    try {
      await invoke('resolve_take_side', { path, file, side, overwrite })
    } catch (err) {
      if (toErrorCode(err) === 'take_side_overwrite') result = 'needsConfirm'
      else reportError(err)
    }
    await refreshChanges(path).catch(reportError)
    return result
  }, [state.path, reportError, refreshChanges])

  /** 横幅上的 Continue / Abort 在途（第 51 条）。state 管按钮置灰，ref 挡同一帧里的第二次点击 */
  const [finishing, setFinishing] = useState(false)
  const finishingRef = useRef(false)

  /**
   * 横幅上的 Continue / Abort（第 51 条）。`expected` 带上界面看到的状态，后端与执行时的状态核对。
   *
   * 不论成败都全量刷新：rebase 的 Continue 可能已经重放了几个提交、再停在下一个冲突上，
   * HEAD、图、状态都变了。停在下一个冲突上不是错误（后端回 `stopped`），横幅会显示新的冲突数。
   */
  const finishOperation = useCallback(async (kind: 'continue' | 'abort', controls: OperationControls) => {
    const path = state.path
    if (!path || finishingRef.current) return
    // 在任何 await 之前占住：`guardMerge` 要走一趟 IPC，晚占的话双击的第二下会钻过去，
    // 对同一个操作跑两次 `--continue`（review 第 1 条）
    finishingRef.current = true
    setFinishing(true)
    const before = state.headHash
    try {
      if (kind === 'abort' && !(await confirm(controls.abortConfirm))) return
      // 接着重放后面的提交时，那些提交也会经过 merge driver（第 51 条）
      if (kind === 'continue' && controls.replaysMore && !(await guardMerge())) return
      try {
        await invoke(kind === 'continue' ? 'continue_operation' : 'abort_operation', { path, expected: repoState })
      } catch (err) {
        reportError(err)
      }
      const after = await refreshHead(path)
      await Promise.all([
        refreshGraph(path, after, after !== before).catch(reportError),
        refreshChanges(path).catch(reportError),
        invoke<string>('repo_state', { path }).then(setRepoState).catch(() => undefined),
      ])
    } catch (err) {
      reportError(err)
    } finally {
      finishingRef.current = false
      setFinishing(false)
    }
  }, [state.path, state.headHash, repoState, confirm, guardMerge, reportError, refreshHead, refreshGraph, refreshChanges])

  /**
   * 改完「仅本地」标记之后：图上的 commit 都换了 OID，重画并选中改写后的那一个（不是分支末端：改的可能是
   * 下面第 30 个，跳到末端就看不到结果了，独立 review 第 4 条）；别的分支上也有这个 commit 时说一声。
   * 后端结束时补发的 `repo-changed` 也会刷，这里不等它，免得选中项停在已经不在图上的旧 commit 上。
   */
  const afterLocalOnlyEdit = useCallback(async (path: string, done: LocalOnlyEditOutcome) => {
    await refreshGraph(path, done.commit, true)
    const notice = describeLocalOnlyEditDone(done)
    if (notice) await confirm({ ...notice, confirmLabel: '知道了', notice: 'attention' })
  }, [refreshGraph, confirm])

  /**
   * graph 行右键菜单的调度。
   *
   * 菜单长什么样由 `engine/commitActions` 决定，这里只负责补齐它拿不到的东西：
   * 输入框、存盘框、确认框和真正的 invoke。会动工作区的三项（checkout /
   * cherry-pick / revert）复用 `runToolbar` 的刷新语义——它们和 pull 一样会挪 HEAD。
   */
  const handleCommitAction = useCallback(async (action: CommitAction, commit: CommitNode) => {
    const path = state.path
    if (!path) return
    const short = shortHash(commit.id)
    try {
      switch (action) {
        case 'copy-hash':
          // 复制完整 hash：短 hash 贴到别的仓库或以后可能不再唯一
          await copyWithToast(commit.id, '完整提交号')
          return
        case 'copy-info':
          await copyWithToast(formatCommitInfo(commit), '提交信息')
          return
        case 'new-branch': {
          const name = await prompt({
            title: 'New Branch',
            message: `在 ${short} 上创建分支`,
            confirmLabel: 'Create',
          })
          if (!name) return
          await fb.track('新建分支', async () => {
            await invoke('create_branch', { path, name, startPoint: commit.id })
            await refreshGraph(path)
          }, { ok: `已在 ${short} 上新建分支 ${name}` })
          return
        }
        case 'new-tag': {
          const name = await prompt({
            title: 'New Tag',
            message: `在 ${short} 上创建标签`,
            confirmLabel: 'Create',
          })
          if (!name) return
          await fb.track('新建标签', async () => {
            await invoke('create_tag', { path, name, rev: commit.id })
            await refreshGraph(path)
          }, { ok: `已在 ${short} 上新建标签 ${name}` })
          return
        }
        case 'local-only-on':
        case 'local-only-off': {
          const on = action === 'local-only-on'
          const box: { done: LocalOnlyEditOutcome | null } = { done: null }
          // 走 action：改写要拿同步锁、逐个建 commit，大分支上要一会儿，确认完就关框的话界面上没动静
          await confirm({
            ...describeLocalOnlyToggle(commit, on),
            busyLabel: '正在改写…',
            action: async () => {
              box.done = await svnSetLocalOnly(path, commit.id, on)
            },
          })
          if (box.done) await afterLocalOnlyEdit(path, box.done)
          return
        }
        case 'group-commit':
          groupCommitRef.current(parseGroup(commit.message.split('\n')[0]))
          return
        case 'local-only-split': {
          const files = await fb.track('读取改动的文件', () => svnLocalOnlyFiles(path, commit.id))
          setSplitRequest({
            label: `${short} ${commit.message.split('\n')[0]}`,
            files,
            split: async (paths) => {
              const done = await svnSplitLocalOnly(path, commit.id, paths)
              // 框随后自己关；结局提示排在它后面。拆分已经成了，刷新失败只进错误条（独立 review 第 2 条）
              void afterLocalOnlyEdit(path, done).catch(reportError)
            },
          })
          return
        }
        case 'save-patch': {
          const file = await save({
            title: 'Save as Patch',
            defaultPath: `${short}.patch`,
            filters: [{ name: 'Patch', extensions: ['patch'] }],
          })
          if (!file) return
          await fb.track('保存补丁', () => invoke('save_patch', { path, rev: commit.id, out: file }), {
            ok: { tone: 'ok', text: '补丁已保存', sub: file },
          })
          return
        }
        default: {
          const plan = planCommitCommand(action, commit)
          const entry = commitMenu(commit, {
            isHead: commit.id === state.headHash,
            caps: state.capabilities,
          }).find((e) => e.action === action)
          if (!plan || !entry?.confirm) return
          const verb = COMMIT_ACTION_VERBS[action] ?? '执行'
          // 合并风险先问：它和下面的确认框共用一个框位，放进 action 里问会把转圈的框换掉
          if (triggersMerge(plan.command) && !(await guardMerge())) return
          let done = false
          const ok = await confirm({
            title: entry.label.replace(/…$/, ''),
            message: entry.confirm,
            confirmLabel: CONFIRM_LABELS[action] ?? 'OK',
            // 框留着、确认键转圈，做完再关：原来确认完框就关，之后几秒看不出在干活。
            // 失败时 runToolbar 已经报到错误条上，这里只是不说「已完成」
            busyLabel: `正在${verb} ${short}…`,
            action: async () => {
              done = await runToolbar(plan.command, plan.args, true)
            },
          })
          if (!ok || !done) return
          fb.toast({
            tone: 'ok',
            text: action === 'checkout' ? `已切换到 ${short}` : `已${verb} ${short}`,
            sub: commit.message.split('\n')[0],
          })
        }
      }
    } catch (err) {
      reportError(err)
    }
  }, [state.path, state.headHash, prompt, confirm, runToolbar, refreshGraph, reportError, afterLocalOnlyEdit, guardMerge, fb])

  /**
   * 丢弃改动。这是界面上少数不可逆的操作之一，必须先确认。
   *
   * 未跟踪文件在 git 里没有任何副本，删了就找不回来了——确认框要把它们和
   * 「能从 git 恢复」的那些分开列出来，否则用户没法判断这次点下去的代价。
   */
  const handleDiscard = useCallback(async (paths: string[], staged: boolean) => {
    const path = state.path
    if (!path || paths.length === 0) return
    // Unstaged 区里 status 为 added 的就是未跟踪文件
    const picked = new Set(paths)
    const gone = staged
      ? []
      : state.status.unstaged.filter((f) => picked.has(f.path) && f.status === 'added').map((f) => f.path)
    // 走应用内确认框：原生框的布局不归我们管，几百个文件时布局测试也量不到它
    if (!(await confirm(describeDiscard(paths, gone, staged)))) return

    try {
      await invoke('discard', { path, paths, staged })
      await refreshChanges(path)
    } catch (err) {
      reportError(err)
    }
  }, [state.path, state.status.unstaged, confirm, refreshChanges, reportError])

  /**
   * 删除分支，可选连远程和 worktree 一起删。确认在 `DeleteBranchDialog` 里做过了。
   * 顺序和预检的理由见 `runBranchDeletion`。
   *
   * **失败不在这里吞掉，抛给确认框。** 那个框会留在原地把错误显示出来，用户
   * 就地就能重试；丢进顶部横幅的话框已经关了，还得重新右键走一遍。
   */
  const handleDeleteBranch = useCallback(async (
    name: string,
    targets: DeleteBranchTargets,
    onStepDone: (step: BranchDeletionStep) => void,
  ) => {
    const path = state.path
    if (!path) return
    await runBranchDeletion(targets, onStepDone, {
      checkRemote: ({ remote, branch }) => checkRemoteDeletable(path, remote, branch),
      deleteWorktree: async (worktreePath, force) => {
        // 第一次不带 force：worktree 里有未提交的东西时要拦下来，这层保护和从侧边栏
        // 删是一致的。错误抛给确认框显示，用户看过之后再点一次才带 force
        await invoke('delete_worktree', { path, worktreePath, force })
        // 就在这一步之后关，而不是等整套删完：后面的远程/本地分支还可能失败，
        // 那时候目录已经没了，标签不关照样是个死标签，侧边栏那一栏同理。
        // 不等这次刷新：它既不该拦住后面的步骤，也不该拖住这一步的进度上报
        onRepoRemoved(worktreePath)
        void refreshWorktrees(path).catch(reportError)
      },
      deleteRemote: ({ remote, branch }) => invoke<void>('delete_remote_branch', { path, remote, branch }),
      deleteLocal: () => invoke<void>('delete_branch', { path, name }),
      forgetGoneRemote: ({ remote, branch }) => forgetGoneRemoteBranch(path, remote, branch),
    })
    // 到这里已经全删完了：刷新失败不能再抛给确认框，它会显示成删除失败，让用户去重试
    await refreshGraph(path).catch(reportError)
    await refreshUpstream(path).catch(reportError)
  }, [state.path, refreshGraph, refreshUpstream, refreshWorktrees, onRepoRemoved, reportError])

  /**
   * 删除一个 worktree。确认在 `DeleteWorktreeDialog` 里做过了。
   *
   * **失败不在这里吞掉，抛给确认框**：它会留在原地显示错误，并把「有未提交
   * 改动」那种失败升级成「仍要删除」。丢进顶部横幅的话框已经关了，用户还得
   * 重新走一遍才能确认。
   */
  const handleDeleteWorktree = useCallback(async (worktreePath: string, force: boolean) => {
    const path = state.path
    if (!path) return
    await invoke('delete_worktree', { path, worktreePath, force })
    // 目录已经不在了，开着它的标签必须跟着关：留着的话文件监听挂在空处、
    // 刷新一路报错，那个死路径还会被存进会话，下次启动一直判成「还原不完整」
    onRepoRemoved(worktreePath)
    await refreshWorktrees(path)
  }, [state.path, refreshWorktrees, onRepoRemoved])

  /**
   * 检出一个远程分支。后端会建一条跟踪它的本地分支——直接检出远程引用会进
   * 游离 HEAD，那不是用户点这一下想要的。
   */
  const handleCheckoutRemote = useCallback(async (remoteBranch: string) => {
    const path = state.path
    if (!path) return
    const before = state.headHash
    try {
      await invoke('checkout_remote_branch', { path, remoteBranch })
      const after = await refreshHead(path)
      // HEAD 动了就把选中跟过去，否则图还停在原来的位置
      await refreshGraph(path, after, after !== before)
      await refreshStatus(path)
      await refreshUpstream(path)
    } catch (err) {
      reportError(err)
    }
  }, [state.path, state.headHash, refreshHead, refreshGraph, refreshStatus, refreshUpstream, reportError])

  /**
   * 删除远程分支。确认在 `BranchView` 的确认框里做过了。
   *
   * 同 `handleDeleteBranch`：失败抛给确认框，它会留在原地显示错误让用户重试。
   */
  const handleDeleteRemote = useCallback(async (remoteBranch: string) => {
    const path = state.path
    if (!path) return
    await invoke('delete_remote_ref', { path, remoteBranch })
    // 远程引用没了，图上的标签和上游计数都要跟着变
    await refreshGraph(path)
    await refreshUpstream(path)
  }, [state.path, refreshGraph, refreshUpstream])

  /**
   * 单击分支：只选中并把 graph 定位到它的 tip，不碰工作区。
   *
   * 检出着它的 worktree 一并高亮；没有就清掉 worktree 的旧选中，免得两边各亮一个不相干的。
   */
  const handleSelectBranch = useCallback((name: string, hash: string) => {
    setSelectedBranch(name)
    setSelectedWorktree(worktreeOfBranch(state.worktrees, state.refs, name, hash)?.path ?? null)
    setViewMode('commits') // 否则在 Local Changes 视图下点分支毫无反馈
    revealCommit(hash)
  }, [revealCommit, state.worktrees, state.refs])

  /**
   * 单击 tag：只选中并把 graph 定位到它指向的提交，不碰工作区。
   *
   * load_graph 现在会把 tag 也当 revwalk 起点，正常情况下目标提交一定在图里；
   * 但提交数超过上限被截断时仍可能落空。同 `handleSelectWorktree`：宁可明说
   * 原因，也不要留一个悬空的 selectedId 让详情面板莫名空白。
   */
  const handleSelectTag = useCallback((name: string, hash: string) => {
    setSelectedTag(name)
    setViewMode('commits')
    if (!state.commits.some((c) => c.id === hash)) {
      reportError(`tag "${name}" 指向的提交 (${hash.slice(0, 7)}) 不在当前提交图中`)
      return
    }
    revealCommit(hash)
  }, [revealCommit, state.commits, reportError])

  /**
   * 双击 tag：检出到它指向的提交。这会进入游离 HEAD，是 git 的正常语义。
   *
   * rev 用全限定的 `refs/tags/<name>`：同时存在同名分支时短名有歧义，
   * git 会优先选分支，那就检出到了完全不同的地方。
   */
  const handleCheckoutTag = useCallback((name: string) => {
    // 双击一定先触发两次 onClick，所以 handleSelectTag 可能刚报过
    // 「不在当前提交图中」——那条提示对紧接着的 checkout 不成立（checkout 走
    // git，不受图的 5000 条上限影响），留着会变成一条自相矛盾的红条。
    clearError()
    void runAndRefresh('checkout', { rev: `refs/tags/${name}` }, async () => {
      const before = state.headHash
      const after = await refreshHead(state.path!)
      await refreshGraph(state.path!, after, after !== before)
      await refreshStatus(state.path!)
      // 检出 tag 会进游离 HEAD，此时不再有上游。不刷的话工具栏会继续显示
      // 原分支的 ↑↓，看着像这个游离 HEAD 还在跟踪某个远程分支。
      await refreshUpstream(state.path!)
    })
  }, [runAndRefresh, clearError, state.headHash, state.path, refreshHead, refreshGraph, refreshStatus, refreshUpstream])

  /** 单击 worktree：把 graph 定位到它的 HEAD，同样不碰工作区。它检出的本地分支一并高亮。 */
  const handleSelectWorktree = useCallback((wt: Worktree) => {
    const { head: headHash, name } = wt
    setSelectedWorktree(wt.path)
    setSelectedBranch(branchOfWorktree(state.refs, wt))
    setViewMode('commits')
    // 还没有提交（空仓库、orphan 分支）：图上本来就没有它，不是错误。主工作区的图上有空态提示
    if (isUnbornHead(headHash)) return
    // 游离 HEAD 指向的提交可能不在任何分支上，也就不在这张图里。
    // 直接选中会留下一个悬空的 selectedId——详情面板空白且毫无解释，
    // 所以先确认它在图上，不在就明说原因。
    if (!state.commits.some((c) => c.id === headHash)) {
      reportError(`worktree "${name}" 的 HEAD (${headHash.slice(0, 7)}) 不在当前提交图中`)
      return
    }
    revealCommit(headHash)
  }, [revealCommit, state.commits, state.refs, reportError])

  /**
   * 文件历史 / Blame 里的「在提交图中定位」。
   *
   * 混合仓库里基线提交被接合成了 `svn:N` 节点，按它找；交付过的本地提交收在 svn 节点里，
   * 选中它即可（详情显示它自己，图定位到收着它的节点，同 svn 节点详情里点开它）。
   * 都不在（超过 5000 条上限、只在别的起点上）时同 `handleSelectWorktree`：明说原因，不留悬空的选中。
   */
  const revealFromHistory = useCallback((id: string) => {
    const graphId = graphSelectionFor(id, state.commits, state.capabilities.vcs === 'svn' ? state.gitCommits : null)
    if (!graphId) {
      reportError(`提交 ${id.slice(0, 7)} 不在当前提交图中`)
      return
    }
    setViewMode('commits')
    revealCommit(graphId)
  }, [state.capabilities.vcs, state.gitCommits, state.commits, revealCommit, reportError])

  // stash 提交不被任何分支引用，所以不在 load_graph 的输出里。选中一条 stash 时
  // 从它自己的元数据现搭一个 CommitNode，否则详情面板只会显示 "Select a commit"——
  // diff 明明已经取回来了，却因为查不到提交而整片空白。
  // 收进 svn 节点的本地提交也不在图上：详情里点开它时显示它自己，并能返回那个 svn 节点
  const delivered = useMemo(
    () => findDelivered(state.commits, state.selectedId),
    [state.commits, state.selectedId],
  )
  const detailCommit = useMemo(() => {
    const fromGraph = state.commits.find((c) => c.id === state.selectedId)
    if (fromGraph) return fromGraph
    if (delivered) return delivered.commit
    const stash = state.stashes.find((s) => s.hash === state.selectedId)
    if (!stash) return null
    return {
      id: stash.hash,
      parents: stash.parents,
      author: stash.author,
      time: stash.time,
      message: stash.message,
    }
  }, [state.commits, state.stashes, state.selectedId, delivered])

  // 车道归属对全量历史算一次，点提交时只查表；输入与 GraphView 的布局相同，报的就是图上那条线
  const laneBranches = useMemo(
    () => computeLaneBranches(state.commits, state.refs),
    [state.commits, state.refs],
  )
  const detailLane = detailCommit ? laneBranches.get(detailCommit.id) : undefined
  const detailBranch = detailLane ? formatLaneBranch(detailLane) : null

  // 提交详情的 diff 按哪个 scope 读的，与 `useRepoEffects` 的算法相同；外部 diff 据此定两侧
  const commitScope = selectionDiffScope(state.commits, state.selectedId)
  const externalTools = useExternalTools()
  // 跟进报告的「对比」在报告框渲染时读最新的（见 `compareDrift`）
  const toolsConfigRef = useRef(externalTools.config)
  toolsConfigRef.current = externalTools.config
  const statePathRef = useRef(state.path)
  statePathRef.current = state.path
  useEffect(() => {
    if (externalTools.error) reportError(externalTools.error)
  }, [externalTools.error, reportError])
  const externalToolsMenu: ExternalToolsMenu = {
    config: externalTools.config,
    onDiff: (toolId, target) => {
      if (!state.path) return
      openExternalDiff(state.path, toolId, target).catch(reportError)
    },
    onMerge: (toolId, file) => {
      if (!state.path) return
      openExternalMerge(state.path, toolId, file).catch(reportError)
    },
    onEditConfig: () => { externalTools.openConfig().catch(reportError) },
  }
  const revealFile = (file: string) => {
    if (!state.path) return
    revealInFileManager(state.path, file).catch(reportError)
  }
  // 工具里可能改了工作区文件（Unstaged 那一侧是真文件），退出后刷新这个仓库的状态和 diff
  useExternalToolExit(state.path, (exit) => {
    const path = state.path
    if (!path) return
    // 文件历史视图下按要回去的那个视图刷新，同 `useRepoEffects`
    if ((viewMode === 'history' ? historyReturn : viewMode) === 'changes') {
      void refreshChanges(path).catch(reportError)
    } else {
      void refreshStatus(path).catch(reportError)
      if (commitScope) void refreshDiff(path, commitScope).catch(reportError)
    }
    const problem = describeToolExit(exit)
    if (problem) reportError(`${exit.file}：${problem}`)
  })

  // TortoiseSVN 钩子（C1h）：打开 SVN 仓库时读一次健康状态，失效时横幅提示；每次跟进之后再读
  // 一次（后端跟进前查过，界面要跟上）。不放在焦点事件里：这个命令要跑 `svn info`。
  // 读失败只写 console：这只是附加的精确模式，不该占住顶部的错误横幅
  const isSvnRepo = state.capabilities.vcs === 'svn'
  const refreshHooksHealth = () =>
    tsvnHooksStatus(repoPath)
      .then((s) => setHooksHealth(s.supported ? s.health : null))
      .catch((err) => console.warn('读不出 TortoiseSVN 钩子状态：', err))
  useEffect(() => {
    if (!isSvnRepo || !state.path) return
    const path = state.path
    let live = true
    tsvnHooksStatus(path)
      .then((s) => {
        if (live) setHooksHealth(s.supported ? s.health : null)
      })
      .catch((err) => console.warn('读不出 TortoiseSVN 钩子状态：', err))
    return () => {
      live = false
    }
  }, [isSvnRepo, state.path])

  const openHooks = async () => {
    try {
      setHooksError(null)
      setHooksDialog(await fb.track('读取 TortoiseSVN 钩子', () => tsvnHooksStatus(repoPath)))
    } catch (err) {
      reportError(err)
    }
  }
  const registerHooks = async (blockLeaks: boolean) => {
    setHooksBusy(true)
    setHooksError(null)
    try {
      setHooksHealth(await tsvnHooksRegister(repoPath, blockLeaks))
      setHooksDialog(null)
    } catch (err) {
      // 框开着：顶部红条被遮罩盖住，错误要显示在框内
      setHooksError(toErrorMessage(err))
    } finally {
      setHooksBusy(false)
    }
  }
  const unregisterHooks = async () => {
    const ok = await confirm({
      title: '撤销 TortoiseSVN 钩子',
      message: '从 TortoiseSVN 的设置里删掉 jkk 为这个仓库挂的钩子。你自己或管理员的钩子不受影响。',
      confirmLabel: '撤销',
    })
    if (!ok) return
    setHooksBusy(true)
    setHooksError(null)
    try {
      await tsvnHooksUnregister(repoPath)
      setHooksHealth({ state: 'notRegistered' })
      setHooksDialog(null)
    } catch (err) {
      // 从失效横幅发起时框没开，错误走顶部红条
      if (hooksDialog) setHooksError(toErrorMessage(err))
      else reportError(err)
    } finally {
      setHooksBusy(false)
    }
  }

  // 工具栏与命令面板共用：同一份执行中状态（不并发、两边都置灰）、同一份自定义命令列表。
  // 必须放在下面的早退之前（hook 不能按条件调用）；SVN 两个流程在早退之后才建出来，经 ref 转交
  const svnFlowRef = useRef<{ update?: () => Promise<void>; deliver?: () => Promise<void> }>({})
  const runSvnUpdate = useCallback(async () => { await svnFlowRef.current.update?.() }, [])
  const runSvnDeliver = useCallback(async () => { await svnFlowRef.current.deliver?.() }, [])
  const toolbarRunner = useToolbarRunner({
    branch: state.head,
    onRun: runToolbar,
    onSvnUpdate: runSvnUpdate,
    onSvnDeliver: runSvnDeliver,
  })
  const customCommands = useCustomCommands()
  // 后台自动 Fetch：fetch 改了 .git/ 之后 watcher 会刷新 upstream，落后数就跟着更新
  const autoFetch = useAutoFetch(
    state.path,
    state.capabilities.vcs === 'git' && state.capabilities.remotes,
    toolbarRunner.busy !== null,
  )
  useEffect(() => {
    onTabStatus?.(repoPath, { upstream: state.upstream, autoFetch })
  }, [onTabStatus, repoPath, state.upstream, autoFetch])
  /**
   * 工具栏「停止」：后端按仓库路径停掉正在跑的 fetch / pull / push。被停的那次 `runToolbar` 自己以
   * `git_cancelled` 结束，报错、刷新都在那边（`runGitOp`），这里只发请求。
   * 返回停到了几个，工具栏据此决定「停止」要不要恢复可点。
   */
  const cancelRemote = useCallback(async (): Promise<number> => {
    const path = state.path
    if (!path) return 0
    try {
      return await invoke<number>('cancel_remote_ops', { path })
    } catch (e) {
      reportError(e)
      return 0
    }
  }, [state.path, reportError])

  // 命令面板（Ctrl+P）：App 拿着一个稳定的对象，三个函数每次调用都转给 render 末尾刚写进 ref 的实现，
  // 所以拿到的总是最新的分支、执行中状态。同样必须在早退之前；仓库还没读完时实现为空，面板只有仓库组
  const paletteImplRef = useRef<RepoPaletteProvider | null>(null)
  const paletteProvider = useMemo<RepoPaletteProvider>(() => ({
    entries: () => paletteImplRef.current?.entries() ?? [],
    listFiles: () => paletteImplRef.current?.listFiles() ?? Promise.reject(new Error('仓库还没有读完')),
    openFile: (path: string, tab: FileHistoryTab) => paletteImplRef.current?.openFile(path, tab),
  }), [])
  useRegisterWhileActive(active, onPaletteProvider, paletteProvider)

  if (state.loading && state.commits.length === 0) return <div style={{ padding: 16 }}>Loading...</div>

  // 「有 `.svn` 无 `.git`」不是错误，是一个还没走的流程（spec §6.1）。
  // 显示成一条红色横幅只会让用户以为仓库坏了——这里直接给他初始化向导。
  // ⚠️ 这里用 `repoPath` 而不是 `state.path`：后者只在 `open_repo` **成功**时才写入，
  // 而走到这条分支恰恰是因为它失败了。
  if (state.errorCode === 'svn_not_initialized') {
    return (
      <div className="repo-tab">
        <SvnInitWizard
          repoPath={repoPath}
          onCancel={clearError}
          // 建完**不要**立刻重开：`openRepo` 的第一条语句同步清掉 errorCode，
          // 上面那个条件立刻为假、向导被卸载，完成页一帧都画不出来。
          // 等用户在完成页看完体检结果与 pinned 说明、点「关闭」再重开。
          onFinish={() => void openRepo(repoPath)}
          onPreflight={(whitelist, extensions) => svnPreflightCheck(repoPath, whitelist, extensions)}
          onInit={(whitelist, extensions, respectGitignore, acknowledged) =>
            svnInitHybrid(repoPath, whitelist, extensions, respectGitignore, acknowledged)
          }
        />
      </div>
    )
  }

  /**
   * 重建基线（NB-6 的入口之一）。
   *
   * **必须先过确认对话框。** 它会移动 `svn/base` 指针——虽然不碰工作目录、
   * 也不动工作分支（R1–R5 全程如此），但那是一个用户应当知情的状态变更，
   * 而且旧基线只能从 reflog 找回来。
   */
  const handleRebuildBaseline = async () => {
    await confirm({
      title: '重建基线',
      message: '把白名单内的内容按**服务器上当前 revision** 的样子录成一个新的基线 commit。',
      warning:
        '不会修改工作目录里的任何文件，也不会推进你的工作分支——' +
        '分支要不要跟进新基线，由你之后自己决定。' +
        '你未提交的 SVN 改动不影响重建：那些文件会按服务器上的版本录进基线，' +
        '磁盘上的改动原样保留。',
      confirmLabel: '重建',
      busyLabel: '正在重建…',
      // 走 action 而不是「确认后自己跑」：重建要发 svn diff 体检（网络），
      // 确认完就关框的话那几秒界面上毫无动静，看着像卡死。
      action: async () => {
        await svnRebuildBaseline(repoPath)
        await refreshSvnSync(repoPath)
        void fetchSvnLog(repoPath)
        void refreshSvnAudit(repoPath)
      },
    })
  }

  /** 切分支之后：选中要跟到新分支的 tip 上，否则图停在旧位置。 */
  const refreshAfterCheckout = async () => {
    const before = state.headHash
    const after = await refreshHead(state.path!)
    await refreshGraph(state.path!, after, after !== before)
    await refreshStatus(state.path!)
  }

  // 「更新」「跟进」与横幅上的继续 / 放弃。流程在 `svnSyncFlow.ts`，这里只注入依赖
  const showReport = (report: FollowReport, refreshed?: Promise<void>) =>
    showFollowReport({
      report,
      readUser: () => svnGetUser(repoPath),
      saveUser: (user) => svnSetUser(repoPath, user),
      // 写了磁盘：「本地改动」要跟着变（watcher 也会刷，这里不等它）
      restoreLocalOnly: async (paths) => {
        // 报告不等跟进之后的刷新就弹出来了：放回要写工作区，等那一轮读状态和 `svn status` 跑完再动，
        // 否则会撞上索引锁被拒，或者让扫描读到写了一半的文件（独立 review 第 2 条）。按钮这时显示进行中
        await refreshed
        const outcome = await svnRestoreLocalOnly(repoPath, paths)
        // 刷新失败不能吞掉已经写成的结果：再点一次只会看到误导的跳过原因（PR 159 review 第 8 条）
        try {
          await refreshStatus(repoPath)
        } catch (err) {
          console.warn('放回 Local-Only 补丁后刷新状态失败：', err)
        }
        return outcome
      },
      compare: compareDrift(report),
    })
  /**
   * 报告里「对不上」的文件的「对比」：SVN 版本（新基线）在左、分支版本在右。这个文件没有可用的对比工具
   * 就没有按钮。
   *
   * 工具配置与仓库路径都按报告框渲染时的最新值读（ref），不按点「跟进」那一刻的：那一刻配置可能正好
   * 重读失败是 null，报告里就一个按钮都没有（独立 review 建议 3）。路径与工具退出的监听用同一个
   * `state.path`，退出后的刷新与报错才对得上（nit 5）。
   */
  const compareDrift = (report: FollowReport) => {
    const range = report.driftRange
    if (!range) return undefined
    return (file: string) => {
      const cfg = toolsConfigRef.current
      const path = statePathRef.current
      if (!cfg || !path) return null
      const tool = toolFor(cfg, file, 'diff')
      if (!tool) return null
      return {
        label: tool.label,
        open: () => openExternalDiff(path, tool.id, driftDiffTarget(range, file)),
      }
    }
  }
  /**
   * 跟进冲突框里每个文件的「对比」（设计 2026-11-25-follow-resolve-with-disk §5）。工具配置与路径按框渲染时的
   * 最新值读，理由同 {@link compareDrift}。没有可用的工具就返回 `null`，框里退回文本预览。
   */
  const compareConflict = (f: FollowConflictFile) => {
    const cfg = toolsConfigRef.current
    const path = statePathRef.current
    const target = f.compare
    if (!cfg || !path || !target) return null
    const tool = toolFor(cfg, f.path, 'diff')
    if (!tool) return null
    return { label: tool.label, open: () => openExternalDiff(path, tool.id, target) }
  }
  /**
   * SVN 冲突列表里一个文件的外部合并工具：按工具配置的规则选（`.prefab` 可以配成 UnityYAMLMerge）。
   * 工具配置与路径按框渲染时的最新值读，理由同 {@link compareDrift}。
   */
  const mergeSvnConflict = (c: SvnConflict) => {
    const cfg = toolsConfigRef.current
    const path = statePathRef.current
    if (!cfg || !path) return null
    const tool = toolFor(cfg, c.path, 'merge')
    if (!tool) return null
    return { label: tool.label, open: () => openSvnConflictMerge(path, tool.id, c.path) }
  }
  /**
   * 查一遍工作副本里的 SVN 冲突，有才弹冲突列表（设计 2026-11-28-update-conflict-resolve-in-jkk §3.2）。
   * 不等、不抛：要跑一遍全量 `svn status`，流程已经走完了，不拖住它；查失败只记 console。
   * 解决之后 wc.db 变了，监听补发的 `repo-changed` 会刷新同步状态，这里不另刷。
   */
  const offerSvnConflicts = () => {
    const path = repoPath
    void svnUpdateConflicts(path)
      .then((initial) => {
        // 查的这几秒里用户又发起了一次同步（它的确认框正开着）：不弹在它上面抢焦点（独立 review）。
        // 那次同步走完会再查一次
        if (initial.length === 0 || syncFlowRunning.current) return
        return showSvnConflicts({
          initial,
          load: () => svnUpdateConflicts(path),
          resolve: (file, choice) => svnResolveConflict(path, file, choice),
          merge: mergeSvnConflict,
        })
      })
      .catch((err) => console.warn('读 SVN 冲突失败：', err))
  }
  const handleRestorePending = async () => {
    setRestoreBusy(true)
    try {
      const outcome = await svnRestoreLocalOnly(
        repoPath,
        pendingRestores.map((p) => p.path),
      )
      const skipped = describeRestoreSkips(outcome)
      if (skipped) reportError(skipped)
      try {
        await refreshStatus(repoPath)
      } catch (err) {
        console.warn('放回 Local-Only 补丁后刷新状态失败：', err)
      }
    } catch (err) {
      reportError(err)
    } finally {
      setRestoreBusy(false)
      await refreshPendingRestores()
    }
  }
  const handleDismissPending = async () => {
    try {
      await svnDismissPendingRestores(
        repoPath,
        pendingRestores.map((p) => p.path),
      )
    } catch (err) {
      reportError(err)
    }
    await refreshPendingRestores()
  }
  const {
    handleSvnUpdate,
    handleSyncAction,
    handleRecovery,
    handleFollow,
    handleCheckoutBehind,
    handleAutoFollow,
  } = createSvnSyncFlow({
    running: syncFlowRunning,
    repoPath,
    syncState: () => state.svnSyncState,
    confirm,
    guardMerge,
    clearError,
    reportError,
    refreshSvnSyncState,
    refreshSvnSync,
    svnSyncMark,
    applyFollowedSync,
    fetchSvnLog,
    setFollowing,
    setSyncActionBusy,
    refreshHooksHealth: () => void refreshHooksHealth(),
    refreshAfterFollow: async () => {
      // 三路同时发，不一项等一项（使用报告 10.5）。读图排在读 HEAD 后面：接 SVN 历史时要拿新的 HEAD 当
      // 「还被指着」的起点（`repoStore` 的 `merge`），先写回图的话游离 HEAD 上的提交会被当成已交付藏起来
      const results = await Promise.allSettled([
        refreshHead(repoPath).then(() => refreshGraph(repoPath)),
        refreshStatus(repoPath),
        refreshSvnBranchesBehind(repoPath),
      ])
      // 全部落定才返回：一项先失败就返回的话，流程以为刷新完了、放开自动跟进，另外几项却还在写 state
      const failed = results.find((r) => r.status === 'rejected')
      if (failed) throw failed.reason
    },
    showFollowReport: showReport,
    showFollowConflict: (model, run) =>
      showFollowConflict({ model, run, compare: compareConflict }),
    checkoutBranch: async (name) => {
      await invoke('checkout', { path: repoPath, rev: name })
      await refreshAfterCheckout()
    },
    mergeRiskForAuto,
    autoFollowEnabled: async () => {
      try {
        return (await readAppSettings()).svnAutoFollow
      } catch {
        return true
      }
    },
    autoTried,
    autoRetry,
    // 都现读：流程跑了几秒，闭包里的 state 还是发起时的。`freshSvnSync` 比一次 wc.db 戳、从 ref 取最新的
    // 结论。跟进带回了判定（`applyFollowedSync`）时没有新记戳，比的是跟进前那次检测的戳：跟进期间 wc.db
    // 变过（TortoiseSVN 又提交了、changelist 补挂）就会跑一遍全量检测，没变就是带回的那份结论
    sceneAfterFollow: async () => ({
      head: await refreshHead(repoPath),
      sync: await freshSvnSync(repoPath),
    }),
    // 同提交结束时那一下：让上面的 effect 再看一次
    nudgeAutoFollow: () => setAutoNudge((n) => n + 1),
    wait: (ms) => new Promise((resolve) => window.setTimeout(resolve, ms)),
    setAutoFollowSkip: setAutoSkip,
    showAutoFollowed: setAutoFollowed,
    clearAutoFollowed: () => setAutoFollowed(keepOnNewFollow),
    setHeldBack: setHeldPin,
    offerSvnConflicts,
    // 新增文件的暂存在不带 `--index` 的 stash apply 之后还在（2026-12-22 真实窗口实测），不用提示
    stagedPaths: () => state.status.staged.filter((f) => f.status !== 'added').map((f) => f.path),
  })
  autoFollowRef.current = handleAutoFollow

  // 「SVN ▾ → 纳入更多扩展名…」（计划 2026-12-03）。状态在组件前部（hook 不能排在提前 return 之后）
  const openExtensions = () => {
    setExtensionsDialog({ current: null })
    svnExtensions(repoPath)
      .then((current) => setExtensionsDialog((d) => (d ? { current } : d)))
      // 打开时会先收拾上一次没收尾的纳入，收拾不了的原因要让人看见，不能一直「读取中…」
      .catch((err) =>
        setExtensionsDialog((d) => (d ? { current: null, error: toErrorMessage(err) } : d)),
      )
  }
  /**
   * 纳入：后端写配置、换 exclude、重建基线（失败时原样还原，错误由框显示）。成功后关框，接着走现成的「跟进」：
   * 当前分支此刻落后新基线，冲突框、报告框、落后分支提示都在那条流程里。
   */
  const appendExtensions = async (extensions: string[]) => {
    await svnAppendExtensions(repoPath, extensions)
    setExtensionsDialog(null)
    try {
      await refreshSvnSync(repoPath)
    } catch (err) {
      reportError(err)
      return
    }
    await handleFollow()
    void fetchSvnLog(repoPath)
    void refreshSvnAudit(repoPath)
  }

  // 「交付」与横幅上交付那一组按钮。`running` 与更新共用
  const { handleSvnDeliver, handleSyncOutAction } = createSvnSyncOutFlow({
    running: syncFlowRunning,
    draft: deliverDraft,
    repoPath,
    syncState: () => state.svnSyncState,
    deliver,
    confirm,
    guardMerge,
    clearError,
    reportError,
    refreshSvnSyncState,
    refreshSvnSync,
    fetchSvnLog,
    setSyncActionBusy,
    offerSvnConflicts,
  })

  // 「按组提交…」与横幅上的「恢复」（计划 2026-12-17-svn-group-commit-pr1 Task 6）。`running` 与更新、交付共用
  const { openGroupCommit, handleGroupCommitContinue } = createGroupCommitFlow({
    running: syncFlowRunning,
    repoPath,
    guardMerge,
    clearError,
    reportError,
    refreshSvnSyncState,
    refreshSvnSync,
    fetchSvnLog,
    setSyncActionBusy,
    follow: handleFollow,
    // HEAD 版本对磁盘。跟进之后 HEAD 变了，但树与提交前的 HEAD 相同（跟进只换这一组的提交），对比的仍是同一份。
    // 工具配置与路径按框渲染时的最新值读，理由同 compareDrift
    compare: (file) => {
      const cfg = toolsConfigRef.current
      const path = statePathRef.current
      if (!cfg || !path) return null
      const tool = toolFor(cfg, file, 'diff')
      if (!tool) return null
      return {
        label: tool.label,
        open: () => openExternalDiff(path, tool.id, { kind: 'worktree', from: 'HEAD', file }),
      }
    },
    show: (request) => setGroupCommit({ id: ++groupCommitSeq.current, request }),
    pickFile: async () => {
      const picked = await openFileDialog({ directory: false, multiple: false, title: '选择 LuaJIT 可执行文件' })
      return typeof picked === 'string' ? picked : null
    },
  })
  groupCommitRef.current = (group) => void openGroupCommit(group)

  /**
   * 走一次行尾迁移：装规则 + 重录基线（spec §7.3.0）。
   *
   * **必须先过确认框**，和重建基线同等分量——它就是一次重建，会移动
   * `svn/base` 指针，旧基线只能从 reflog 找回来。
   *
   * 文案不复用 `handleRebuildBaseline` 那一份：那边说的是「为什么要重建」，
   * 这边要回答的是「为什么突然要我重建」——用户没做任何事，横幅自己冒出来的。
   *
   * 但「按下去会发生什么」那一段**必须**来自 `svnSync.ts` 的同一个常量，不再
   * 在这里另写一遍：原先两处各写一遍，后端行为改了只改到一处，确认框就对用户
   * 说了反话（2026-09-25 PR #45 review）。
   */
  const handleMigrateEol = async () => {
    await confirm({
      title: '重建基线以对齐行尾',
      message:
        '这个仓库建库时还没有关掉 git 的行尾转换，基线里记的内容与磁盘上的字节对不上。',
      warning: MIGRATE_EOL_WARNING,
      confirmLabel: '重建',
      busyLabel: '正在重建…',
      action: async () => {
        await svnMigrateEol(repoPath)
        await refreshSvnEol(repoPath)
        await refreshSvnSync(repoPath)
        void fetchSvnLog(repoPath)
        void refreshSvnAudit(repoPath)
      },
    })
  }

  /**
   * 手动体检当前基线（NB-6 的入口之二）。
   *
   * `check_current_baseline` 是 `Lying`（基线撒谎）**唯一真正可达的入口**
   * ——初始化与重建路径上的体检失败会直接中止流程，用户看不到那个结论。
   */
  const handleCheckBaseline = async () => {
    // 已经在核对：把框亮出来，不发第二次（原来连点几下就并发几次核对）
    if (baselineCheck?.phase === 'running') {
      setBaselineCheck({ ...baselineCheck, visible: true })
      return
    }
    // 标签重新挂载过、组件状态丢了，但上一次核对还没回来：不发第二次（第二轮 review 第 3 条）
    if (fb.running('体检基线')) {
      fb.toast({ tone: 'info', text: '体检基线还在进行，做完会在这里告诉你' })
      return
    }
    // 点下去那一刻横幅上的那组文件：体检报没问题、而且都覆盖到了才记下，同一组不再提示
    // （设计 2026-11-25 §6.2，判据见 `mismatchAckAfterCheck`）
    const shown = mismatch?.files ?? []
    // 框先开、再联网：原来要等核对完才弹框，这几秒到几十秒里界面毫无变化
    setBaselineCheck({ phase: 'running', started: Date.now(), visible: true })
    const job = fb.start('体检基线', '拿基线和 SVN 服务器逐个文件核对')
    let health: Health
    try {
      health = await svnCheckBaseline(repoPath)
    } catch (err) {
      fb.end(job)
      const hidden = baselineCheckRef.current?.visible === false
      setBaselineCheck({ phase: 'failed', message: toErrorMessage(err), visible: !hidden })
      // 放到后台的：框不自己弹出来（可能在别的标签里），给一条不自动消失的提示（第二轮 review 第 2 条）
      if (hidden) {
        fb.toast({
          tone: 'error',
          text: '没能完成体检基线',
          action: { label: '查看', run: () => setBaselineCheck((c) => (c ? { ...c, visible: true } : c)) },
        })
      }
      return
    }
    const ack = mismatchAckAfterCheck(health, shown)
    if (ack !== null) setMismatchAck(ack)
    // 复用向导那边的同一份翻译，不另写一套——两份文案迟早说出不同的话。
    const n = describeHealth(health)
    fb.end(job, '体检完成')
    const visible = baselineCheckRef.current?.visible ?? true
    setBaselineCheck({ phase: 'done', health, visible })
    // 放到后台的：右下角给结论，点「查看」打开框；有问题的（error / warn）不自动消失
    if (!visible) {
      fb.toast({
        tone: n.tone === 'ok' ? 'ok' : 'error',
        text: n.title,
        action: { label: '查看', run: () => setBaselineCheck((c) => (c ? { ...c, visible: true } : c)) },
        ttl: n.tone === 'ok' ? 8000 : 0,
      })
    }
  }

  // HEAD 落在 baseline commit 上时（用户可以 checkout 到 svn/base），
  // 那个 oid 已经被接合从图上删掉了。换算成 `svn:N` 才找得到对应行 ——
  // 否则 HEAD 标记不画、侧边栏单击「定位」滚不过去。
  const graphHeadHash =
    state.capabilities.vcs === 'svn'
      ? baselineMap(state.gitCommits).get(state.headHash) ?? state.headHash
      : state.headHash

  // pinned 模式的残余风险，spec §6.5.3 第 3 条要求**常驻说明**：
  // 别的工具在项目根跑递归 update 会把这些目录退回被钉住的 revision，
  // 而工作副本看起来是干净的。只在向导里显示一次不算常驻。
  const pinnedNotice = describePinned(state.pinned)
  // 打开仓库时 `openRepo` 在第一帧之前就读了同步状态，所以重开 jkk 时恢复框直接出现，不先闪横幅
  const recovering =
    state.capabilities.vcs === 'svn' &&
    needsRecovery(state.svnSyncState) &&
    state.svnSyncState &&
    !('readError' in state.svnSyncState)
      ? state.svnSyncState.unfinished
      : null
  const conflictCount = countConflicts(state.status.unstaged)
  const stateBanner = repoStateBanner(repoState, conflictCount)
  const stateControls = operationControls(
    repoState,
    conflictCount,
    state.capabilities.vcs === 'svn' ? svnSyncBlockedReason(state.svnSyncState) : null,
  )
  // 点横幅：切到 Local Changes 并选中第一个冲突文件，右侧随之显示它的冲突说明（第 50 条）
  const conflictSelection = stateBanner ? firstConflictSelection(state.status) : null
  const openFirstConflict = conflictSelection
    ? () => {
        setChangesSelection(conflictSelection)
        setViewMode('changes')
        setConflictRevealSeq((n) => n + 1)
      }
    : null

  // 交给上面（早退之前）的执行器：这两个流程在早退之后才建出来
  svnFlowRef.current = { update: handleSvnUpdate, deliver: handleSvnDeliver }

  /** 检出本地分支：侧边栏双击和命令面板共用。落后于基线的分支先走提示（`handleCheckoutBehind`）。 */
  const checkoutLocal = (name: string) => {
    if (state.svnBranchesBehind.includes(name)) void handleCheckoutBehind(name)
    else void fb.track(`切换到 ${name}`, () => runAndRefresh('checkout', { rev: name }, refreshAfterCheckout), {
      ok: (done) => (done ? `已切换到 ${name}` : null),
    })
  }

  /**
   * 删 stash：不弹确认，删完给「撤销」（计划 2026-12-22-ui-feedback Task 4）。
   *
   * 原来点 ✕ 不问就删、删完也不说。改成先问一句也行，但删 stash 是常事，每次都问只会练出不看就点
   * 「确定」的手；删掉的 stash 提交还在对象库里，按它的 oid `git stash store` 就能放回原处。
   */
  const dropStash = async (index: number) => {
    const path = state.path
    const entry = state.stashes.find((x) => x.index === index)
    if (!path || !entry) return
    const refresh = async () => { await refreshStashes(path) }
    await fb.track('删除 stash', () => runAndRefresh('stash_drop', { index }, refresh), {
      ok: (done) =>
        done
          ? {
              tone: 'ok',
              text: `已删除 stash@{${index}}`,
              sub: entry.message,
              action: {
                label: '撤销',
                run: () =>
                  void fb.track(
                    '恢复 stash',
                    () => runAndRefresh('stash_store', { oid: entry.hash, message: entry.message }, refresh),
                    { ok: (back) => (back ? '已恢复，放回了 stash 列表最上面' : null) },
                  ),
              },
            }
          : null,
    })
  }

  /** WORKTREES 的「+」：先问名字（预填原来自动起的 `wt-<时间>`），名字不合法就带着原因再问。 */
  const createWorktree = async () => {
    const path = state.path
    if (!path) return
    const taken = state.worktrees.map((w) => w.name)
    // 名字会成为新分支名；和已有分支同名时 git 会改成检出那条分支，不是新建（独立 review 第 5 条）
    const branches = state.refs.filter((r) => r.kind === 'branch').map((r) => r.name.replace(/^refs\/heads\//, ''))
    let value = defaultWorktreeName(Date.now())
    let problem: string | null = null
    for (;;) {
      const name = await prompt({
        title: 'New Worktree',
        message: `${problem ? `${problem}\n\n` : ''}在主仓库的 .worktrees 下新建一个 worktree，同时建一条同名分支。`,
        defaultValue: value,
        confirmLabel: 'Create',
      })
      if (name === null) return
      value = name.trim()
      problem = worktreeNameProblem(value, taken, branches)
      if (problem === null) break
    }
    await fb.track('新建 worktree', () => runAndRefresh('create_worktree', { name: value }, async () => await refreshWorktrees(path)), {
      ok: (done) => (done ? `已新建 worktree ${value}` : null),
    })
  }

  const commandContext = { worktree: state.path, branch: state.head, headHash: state.headHash }
  paletteImplRef.current = {
    entries: () =>
      repoScopeEntries(
        {
          refs: state.refs,
          head: state.head,
          worktrees: state.worktrees,
          currentPath: state.path ?? repoPath,
          capabilities: state.capabilities,
          hasHead: state.headHash !== '',
          toolbarBusy: toolbarRunner.busy !== null || toolbarRunner.updating || toolbarRunner.delivering,
          svnBlockedReason: svnSyncBlockedReason(state.svnSyncState),
          checkBlockedReason: manualCheckBlockedReason(
            state.svnSync,
            state.svnEol,
            state.svnBaselineMissing,
            state.svnSyncState,
          ),
          // 与下面 <Toolbar> 传的一致：两个回调总是传，SVN 菜单里总有这两项
          hasHooks: true,
          hasExtensions: true,
          customCommands: customCommands.commands,
        },
        {
          checkout: checkoutLocal,
          checkoutRemote: (name) => void handleCheckoutRemote(name),
          openWorktree: onOpenInNewTab,
          runToolbar: (action, ctrl) => void toolbarRunner.run(action, ctrl),
          svnUpdate: () => void toolbarRunner.svnUpdate(),
          svnDeliver: () => void toolbarRunner.svnDeliver(),
          checkBaseline: () => void handleCheckBaseline(),
          openHooks: () => void openHooks(),
          openExtensions,
          runCustom: (index) => {
            const cmd = customCommands.commands[index]
            const plan = cmd ? planCustomCommand(cmd, commandContext) : null
            // 面板执行完已经关了，失败只能走仓库顶部的错误条
            if (plan) customCommands.run(plan).catch(reportError)
          },
        },
      ),
    listFiles: () => listHeadFiles(state.path ?? repoPath),
    openFile: (path, tab) => {
      const info = workdirHistoryInfo(path, state.status, state.conflicts)
      openFileHistory(historyTargetForWorkdir(path, info.blameRev, tab))
    },
  }

  return (
    <div className="repo-tab">
      {stateBanner && (
        <RepoStateBanner
          text={stateBanner}
          onOpenConflict={openFirstConflict}
          controls={stateControls}
          busy={finishing}
          onContinue={stateControls ? () => void finishOperation('continue', stateControls) : undefined}
          onAbort={stateControls ? () => void finishOperation('abort', stateControls) : undefined}
        />
      )}
      {pinnedNotice && (
        <div className="banner-pinned">
          <strong>{pinnedNotice.title}</strong>
          <pre>{pinnedNotice.detail}</pre>
        </div>
      )}
      <BaselineBanner
        isSvn={state.capabilities.vcs === 'svn'}
        sync={state.svnSync}
        audit={state.svnAudit}
        eol={state.svnEol}
        syncState={state.svnSyncState}
        baselineMissing={state.svnBaselineMissing}
        onRebuild={() => void handleRebuildBaseline()}
        onCheck={() => void handleCheckBaseline()}
        onMigrateEol={() => void handleMigrateEol()}
        onSyncAction={(id) =>
          void (id === 'groupCommitContinue' ? handleGroupCommitContinue() : handleSyncAction(id))
        }
        onSyncOutAction={(id) => void handleSyncOutAction(id)}
        syncActionBusy={syncActionBusy}
        onSvnUpdate={() => void handleSvnUpdate()}
        onFollow={() => void handleFollow()}
        followBusy={following}
        hooks={hooksHealth}
        onOpenHooks={() => void openHooks()}
        onUnregisterHooks={() => void unregisterHooks()}
        // 留下的文件那一行原因不写在横幅上：那一组按原因列着它们（`AutoFollowSkip.held`）
        autoFollowSkip={autoSkipNow?.held ? null : autoFollowBlocked}
        autoFollowConflict={autoSkipNow?.conflict ?? null}
        heldBack={heldBackFor(heldPin, state.headHash)}
        autoFollowed={autoFollowed ? describeAutoFollowDone(autoFollowed) : null}
        onAutoFollowedDetails={() => {
          if (autoFollowed) void showReport(autoFollowed)
        }}
        onAutoFollowedDismiss={() => setAutoFollowed(null)}
        pendingRestores={pendingRestores}
        onRestorePending={() => void handleRestorePending()}
        onDismissPending={() => void handleDismissPending()}
        restoreBusy={restoreBusy}
        mismatch={mismatch}
        mismatchAck={mismatchAck}
      />
      {hooksDialog && (
        <TsvnHooksDialog
          status={hooksDialog}
          busy={hooksBusy}
          error={hooksError}
          onRegister={(blockLeaks) => void registerHooks(blockLeaks)}
          onUnregister={() => void unregisterHooks()}
          onClose={() => setHooksDialog(null)}
        />
      )}
      {baselineCheck?.visible && (
        <BaselineCheckDialog
          state={baselineCheck}
          onHide={() => setBaselineCheck((c) => (c ? { ...c, visible: false } : c))}
          onClose={() => setBaselineCheck(null)}
          // 接着弹重建自己那个确认框，而不是在这里直接动手：重建要说明「不碰工作目录、不推进
          // 工作分支」，那段话只应有一份
          onRebuild={() => {
            setBaselineCheck(null)
            void handleRebuildBaseline()
          }}
        />
      )}
      <MergeDriverBanner report={state.mergeDrivers} />
      {state.error && (
        <div className="banner-error">
          <span>{state.error}</span>
          <button onClick={clearError}>×</button>
        </div>
      )}
      <Toolbar
        activityScope={repoPath}
        branch={state.head}
        upstream={state.upstream}
        onRun={runToolbar}
        commandContext={{ worktree: state.path, branch: state.head, headHash: state.headHash }}
        capabilities={state.capabilities}
        onSvnUpdate={handleSvnUpdate}
        onSvnDeliver={handleSvnDeliver}
        onSvnGroupCommit={() => void openGroupCommit()}
        svnBlockedReason={svnSyncBlockedReason(state.svnSyncState)}
        onCheckBaseline={() => void handleCheckBaseline()}
        checkBlockedReason={manualCheckBlockedReason(
          state.svnSync,
          state.svnEol,
          state.svnBaselineMissing,
          state.svnSyncState,
        )}
        onOpenHooks={() => void openHooks()}
        onOpenExtensions={openExtensions}
        runner={toolbarRunner}
        customCommands={customCommands}
        onCancel={cancelRemote}
      />
      {extensionsDialog && (
        <SvnExtensionsDialog
          current={extensionsDialog.current}
          loadError={extensionsDialog.error}
          preview={(extensions) => svnExtensionsPreview(repoPath, extensions)}
          append={appendExtensions}
          onClose={() => setExtensionsDialog(null)}
        />
      )}
      <div className="repo-path-bar" title={state.path ?? ''}>{state.path} @ {state.head}</div>
      <div style={{ flex: 1, overflow: 'hidden' }}>
        {/* 不给 Group 传 id：库按 id 在全局注册表里找 Group，多个仓库标签同时挂载时
            同一个 id 会串到别的标签上。存档键由 useDefaultLayout 的 id 决定，与此无关 */}
        <Group orientation="horizontal" {...mainLayout}>
          {/* 22%：分支名普遍带 feat/ 前缀，20% 时连 worktree 名字都存不下 */}
          <Panel id="sidebar" defaultSize="22%" minSize="15%" maxSize="40%" style={{ display: 'flex', flexDirection: 'column' }}>
            <div style={{ flex: 1, overflow: 'auto' }}>
              <SidebarNav
                mode={viewMode}
                changeCount={state.status.unstaged.length + state.status.staged.length}
                onChange={setViewMode}
              />
              <BranchView
                refs={state.refs}
                pullRequests={state.pullRequests}
                head={state.head}
                selectedBranch={selectedBranch}
                onSelect={handleSelectBranch}
                onCheckout={checkoutLocal}
                onCreate={(name, start) => runAndRefresh('create_branch', { name, startPoint: start ?? null }, async () => await refreshGraph(state.path!))}
                onRename={(oldName, newName) => runAndRefresh('rename_branch', { old: oldName, new: newName }, async () => {
                  await refreshHead(state.path!)
                  await refreshGraph(state.path!)
                })}
                onDelete={handleDeleteBranch}
                onCheckoutRemote={(name) => void handleCheckoutRemote(name)}
                onDeleteRemote={handleDeleteRemote}
                repoPath={state.path}
                capabilities={state.capabilities}
                behindBaseline={state.svnBranchesBehind}
              />
              {sections.includes('tags') && (
              <TagView
                tags={state.refs.filter((r) => r.kind === 'tag')}
                commits={state.commits}
                selectedTag={selectedTag}
                onSelect={handleSelectTag}
                onCheckout={handleCheckoutTag}
                onPush={(name) => void runToolbar('push_tag', { name })}
              />
              )}
              {sections.includes('worktrees') && (
              <WorktreeView
                worktrees={state.worktrees}
                currentPath={state.path ?? ''}
                openPaths={openPaths}
                onOpenInNewTab={onOpenInNewTab}
                onSelect={handleSelectWorktree}
                selectedPath={selectedWorktree}
                onCreate={() => void createWorktree()}
                onDelete={handleDeleteWorktree}
              />
              )}
              <StashView
                stashes={state.stashes}
                selectedId={state.selectedId}
                onSelect={(hash) => { setViewMode('commits'); selectCommit(hash) }}
                onApply={(index) => void fb.track('应用 stash', () => runAndRefresh('stash_apply', { index }, async () => {
                  await refreshStatus(state.path!)
                  await refreshStashes(state.path!)
                }), { ok: (done) => (done ? `已把 stash@{${index}} 的改动取回工作区` : null) })}
                onPop={(index) => void fb.track('弹出 stash', () => runAndRefresh('stash_pop', { index }, async () => {
                  await refreshStatus(state.path!)
                  await refreshStashes(state.path!)
                }), { ok: (done) => (done ? `已取回并删除 stash@{${index}}` : null) })}
                onDrop={(index) => void dropStash(index)}
              />
            </div>
          </Panel>
          <Separator style={{ width: 4, background: '#333' }} />
          <Panel id="main" minSize="30%">
            {viewMode === 'history' && fileHistory && state.path ? (
              <FileHistoryView
                key={fileHistory.seq}
                repoPath={state.path}
                target={fileHistory.target}
                headHash={state.headHash}
                workdirVersion={state.status}
                onClose={() => setViewMode(historyReturn)}
                onRevealCommit={revealFromHistory}
              />
            ) : viewMode !== 'changes' ? (
              <Group orientation="vertical" {...commitsLayout}>
                <Panel id="graph" minSize="30%">
                  <GraphView
                    commits={state.commits}
                    refs={state.refs}
                    pullRequests={state.pullRequests}
                    selectedId={state.selectedId}
                    revealSeq={revealSeq}
                    onSelect={selectCommit}
                    headHash={graphHeadHash}
                    emptyHint={unbornGraphHint({
                      path: state.path,
                      loading: state.loading,
                      headHash: state.headHash,
                      commitCount: state.commits.length,
                    })}
                    changeCount={state.status.unstaged.length + state.status.staged.length}
                    onOpenChanges={() => setViewMode('changes')}
                    onCommitAction={(action, commit) => void handleCommitAction(action, commit)}
                    capabilities={state.capabilities}
                    onLoadMoreSvn={
                      state.capabilities.vcs === 'svn'
                        ? () => void fetchSvnLog(repoPath, true)
                        : undefined
                    }
                    svnLogComplete={state.svnLogComplete}
                    searchQuery={graphSearch}
                    onSearchQueryChange={setGraphSearch}
                    searchPaths={searchPaths.lookup}
                    searchPathNote={searchPathNoteText}
                  />
                </Panel>
                <Separator style={{ height: 4, background: '#333' }} />
                <Panel id="detail" defaultSize="35%" minSize="15%" maxSize="65%">
                  <CommitDetailView
                    commit={detailCommit}
                    diff={currentDiff(state.diff, state.diffScope, commitScope)}
                    repoPath={state.path}
                    onSelectCommit={selectCommit}
                    backTo={delivered?.owner ?? null}
                    branch={detailBranch}
                    diffScope={commitScope}
                    externalTools={externalToolsMenu}
                    onOpenFileHistory={openFileHistory}
                    onReveal={revealFile}
                  />
                </Panel>
              </Group>
            ) : (
              <LocalChangesView
                status={state.status}
                diff={currentDiff(state.diff, state.diffScope, changesScope)}
                selection={changesSelection}
                onSelectionChange={setChangesSelection}
                revealSeq={conflictRevealSeq}
                onStage={(paths) => void writeIndex('stage', paths)}
                onUnstage={(paths) => void writeIndex('unstage', paths)}
                onDiscard={(paths, staged) => void handleDiscard(paths, staged)}
                onCommit={handleCommit}
                svnMode={state.capabilities.vcs === 'svn'}
                onBaselineBranch={isProtectedBaseline(state.head, state.capabilities)}
                externalTools={externalToolsMenu}
                conflicts={state.conflicts}
                onResolveDeleteModify={(file, keep) => runAndRefresh('resolve_delete_modify', { file, keep }, () => refreshChanges(state.path!))}
                onResolveTakeSide={handleTakeSide}
                onOpenFileHistory={openFileHistory}
                onReveal={revealFile}
                repoState={repoState}
                hasHead={state.headHash !== ''}
              />
            )}
          </Panel>
        </Group>
      </div>
      {/* 更新停在服务器原版上（2026-11-30 事故）：阻塞式，取代那条横幅。排在其余弹框之前：冲突列表、
          「继续」「放弃」的结局提示与 merge driver 的确认都要盖在它上面（独立 review M2） */}
      {recovering && (
        <SyncRecoveryDialog
          unfinished={recovering}
          onChoose={handleRecovery}
          loadConflicts={() => svnUpdateConflicts(repoPath)}
          strandedEdits={strandedEdits}
        />
      )}
      {promptDialog}
      {deliverDialog}
      {/* 排在跟进的报告框、冲突框之前：提交后的跟进、「先跟进」弹的框要盖在它上面 */}
      {groupCommit && (
        <GroupCommitDialog
          key={`group-commit-${groupCommit.id}`}
          request={groupCommit.request}
          // 只关自己：之后又打开了一个（横幅「恢复」）时，旧框的关闭不能把新框也关掉
          onClose={() => setGroupCommit((g) => (g?.id === groupCommit.id ? null : g))}
        />
      )}
      {followReportDialog}
      {followConflictDialog}
      {svnConflictsDialog}
      {splitRequest && (
        <SplitLocalOnlyDialog request={splitRequest} onClose={() => setSplitRequest(null)} />
      )}
      {/* 排在交付框之后：交付结局的提示框（走 confirm）要盖在上面 */}
      {confirmDialog}
    </div>
  )
}
