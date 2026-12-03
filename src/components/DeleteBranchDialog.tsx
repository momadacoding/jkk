import { useEffect, useRef, useState } from 'react'
import { useFocusTrap } from './useFocusTrap'
import { Reveal } from './Reveal'
import { invoke } from '@/store/ipc'
import { toErrorCode, toErrorMessage } from '../engine/errors'
import { WORKTREE_BUSY } from '../engine/worktreeHolders'
import { WorktreeHoldersPanel } from './WorktreeHoldersPanel'
import type { Capabilities } from '../engine/capabilities'
import {
  deleteBranchTargets,
  remoteKey,
  withoutCompletedSteps,
  type BranchDeletionStep,
  type DeleteBranchTargets,
} from '../engine/deleteBranchTargets'
import { unmergedNote } from '../engine/deleteBranchNote'
import type { PullRequest } from '../engine/types'
import { probeRemoteBranch } from '@/store/repoStore'

/** 检出了待删分支的 worktree（主工作区除外）。 */
export interface WorktreeTarget {
  /** 目录名，界面上显示这个。 */
  name: string
  /** 完整路径，删除时传给后端。 */
  path: string
}

export interface DeleteInfo {
  /** 对应的远程分支简称，如 `origin/feat/x`；没有就不显示勾选框。 */
  upstream: string | null
  /** 上游所在的远程名，如 `origin`。 */
  remote: string | null
  /** 该分支在远程上的名字，如 `feat/x`。 */
  remoteBranch: string | null
  /**
   * 那条远程分支是该远程的默认分支——勾选框显示但禁用。
   *
   * 后端也会拦（`protected_branch`），但删除顺序是 worktree → 远程 → 本地分支，
   * 等报错时 worktree 目录已经搬走、标签已经关了。
   */
  remoteProtected: boolean
  /** 只在这个分支上、不在 `comparedTo` 上的提交数。 */
  unmerged: number
  /**
   * 上面那个数是拿哪个 ref 比出来的，如 `main`。
   *
   * 必须显示出来：用 worktree 时主仓库的 HEAD 常年停在不相干的地方甚至是游离的，
   * 只说「不在当前分支上」等于什么都没说。
   */
  comparedTo: string
  /**
   * `unmerged` 不为 0，但内容其实已经全在当前分支上了——squash merge 的典型
   * 表现。为真时那几个提交丢不了东西，警告降级成中性提示。
   */
  contentMerged: boolean
  /** `contentMerged` 靠哪个已合并 PR 的合并点证明的；分支自己认得出来时为 null。 */
  mergedVia: string | null
  /** `contentMerged` 为真时内容实际在哪个 ref 上找到的；不一定是 `comparedTo`。 */
  mergedInto: string | null
  /** 检出了这个分支的 worktree；没有就不显示那个勾选框。 */
  worktree: WorktreeTarget | null
}

/** 确认删除时回传的远程分支坐标；不删远程就是 null。 */
export interface RemoteTarget {
  remote: string
  branch: string
}

/**
 * 这一次删除都要动哪些东西。就是 `deleteBranchTargets` 算出来的那个结构：confirm() 原样
 * 交给 onConfirm，两边不另写一份，免得字段对不上。
 */
export type DeleteTargets = DeleteBranchTargets

function BranchGlyph() {
  return (
    <svg className="dlg-glyph" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3">
      <circle cx="4.5" cy="3.5" r="1.7" />
      <circle cx="4.5" cy="12.5" r="1.7" />
      <circle cx="11.5" cy="6.5" r="1.7" />
      <path d="M4.5 5.2v5.6M11.5 8.2c0 2.2-2.6 2.4-4.4 3" />
    </svg>
  )
}

function RemoteGlyph() {
  return (
    <svg className="dlg-glyph" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3">
      <path d="M4.5 12.5a3 3 0 0 1-.3-6 4 4 0 0 1 7.7-.6 2.8 2.8 0 0 1-.4 6.6z" />
    </svg>
  )
}

function FolderGlyph() {
  return (
    <svg className="dlg-glyph" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3">
      <path d="M1.8 12.8V3.7h4.1l1.4 1.8h6.9v7.3z" />
    </svg>
  )
}

function TrashGlyph() {
  return (
    <svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" strokeWidth="1.6">
      <path d="M4 7h16M10 4h4M9 7v12M15 7v12M6 7l1 13h10l1-13" />
    </svg>
  )
}

interface DeleteBranchDialogProps {
  repoPath: string | null
  /** 要删除的本地分支名。 */
  name: string
  onCancel: () => void
  /**
   * 失败时应当抛出——弹框据此留在原地并把错误显示出来，好让用户重试。
   * 每做完一步调一次 `onStepDone`，重试时才不会把做完的再做一遍。
   */
  onConfirm: (targets: DeleteTargets, onStepDone: (step: BranchDeletionStep) => void) => Promise<void>
  /**
   * 后端能力。`BRANCHES` 分区在任何模式下都渲染，所以这个弹框是**唯一**一处
   * 上层裁不到、却能触达 `delete_worktree` 的入口（2026-09-13 独立 review 抓到）。
   */
  capabilities: Capabilities
  /**
   * 这个分支上已合并的 PR（见 `mergedPullRequestsFor`）。合并点交给后端当 squash
   * 识别的候选；没有 PR 信息时传空数组，判定退回只看分支自己。
   */
  mergedPullRequests: PullRequest[]
}

/**
 * 删除分支的确认框。
 *
 * 之前右键 Delete 是直接 `git branch -D`——没有任何确认，未合并的提交就那么
 * 没了。这个框把代价摆出来，顺带提供「同时删远程分支」和「同时删 worktree」。
 *
 * 后者不只是方便：分支被 worktree 检出时 `git branch -D` 直接拒绝，没有这个
 * 勾选框的话这类分支在界面上根本删不掉。
 */
export function DeleteBranchDialog({
  repoPath, name, onCancel, onConfirm, capabilities, mergedPullRequests,
}: DeleteBranchDialogProps) {
  const [loadedInfo, setInfo] = useState<DeleteInfo | null>(null)
  /**
   * 这个弹框里已经做完的步骤。删除失败时弹框留着让用户重试，做完的步骤不能再做一遍：
   * worktree 已经没了，后端报「没什么可删的」；远程那条已经没了，push 报 ref 不存在。
   * 两种都会让序列停在那一步，永远走不到本地分支。
   *
   * **不靠重查后端来判断。** 远程那条删掉之后 `find_remote_branch` 会扫到别的远程上的
   * 同名分支，勾选框还勾着，照重查结果重试就是删一条用户从没选过的分支。
   */
  const [completed, setCompleted] = useState<BranchDeletionStep[]>([])
  const info = loadedInfo && withoutCompletedSteps(loadedInfo, completed)
  /**
   * 两种错误分开存：PR 列表晚到会触发重查，重查成功要清掉上一次的查询失败，
   * 但不能顺手清掉删除失败——删除按 worktree → 远程 → 本地执行，失败时可能已经
   * 做了一半，那条错误是用户知道停在哪一步的唯一线索（PR 56 Codex review）。
   */
  const [infoError, setInfoError] = useState<string | null>(null)
  const [deleteError, setDeleteError] = useState<string | null>(null)
  /**
   * 删 worktree 那一步撞上 `worktree_busy` 的次数；0 是没撞上。当占用面板的 key 用，
   * 每次失败都重新查一遍进程。
   */
  const [busyAttempt, setBusyAttempt] = useState(0)
  /** 占用面板正在结束某个进程：这时点删除会和它并发，先禁掉。 */
  const [endingHolder, setEndingHolder] = useState(false)
  /**
   * 后端说脏了 / 坏了的那个 worktree 的路径；再点删除时对它带 force。
   *
   * 以前这里没有这一层：后端那段说明写着「确认要删的话可以继续」，可这个框每次都发
   * `force: false`，点多少次都撞同一个错，脏 worktree 检出的分支在这里永远删不掉。
   *
   * 记路径而不是一个布尔：PR 列表晚到的重查可能换了 worktree，用户确认的只是上一个。
   */
  const [forceWorktreePath, setForceWorktreePath] = useState<string | null>(null)
  const [alsoRemote, setAlsoRemote] = useState(false)
  /**
   * 探测答了「远程上已经没有」的那条远程分支，形如 `origin\0feat/x`。
   *
   * 记坐标而不是一个布尔：PR 列表晚到的重查可能换了远程（见上面 `completed` 的注释），
   * 换了之后旧答案不能沿用到新的那条上。
   */
  const [goneOnRemote, setGoneOnRemote] = useState<string | null>(null)
  /**
   * 是否连 worktree 一起删。有 worktree 时**默认勾上**。
   *
   * 这一项和「删远程」不同，它不是可选的附赠动作：git 拒绝删除被 worktree
   * 检出的分支，不勾就是必然失败。默认勾上，再用下面那行说明讲清为什么。
   */
  const [alsoWorktree, setAlsoWorktree] = useState(false)
  /** 删除正在进行中。勾了远程时这一步要走网络，实测能到四五秒。 */
  const [busy, setBusy] = useState(false)
  /** 同 `busy`，给探测的回调读：回调闭包里的 state 是旧的。 */
  const busyRef = useRef(false)
  const confirmRef = useRef<HTMLButtonElement>(null)
  const boxRef = useRef<HTMLDivElement>(null)
  // 删除跑起来之后 Esc 不再关闭：git 已经在动远程了，关掉只会让用户以为取消了
  useFocusTrap(boxRef, () => { if (!busy) onCancel() })
  /** 勾选框的默认值是否已经按第一次拿到的信息设过。 */
  const defaultsApplied = useRef(false)

  // 拼成字符串当 effect 的依赖：数组每次渲染都是新的引用，直接放进依赖会反复重查。
  // PR 列表是异步到的，弹框开着时它到了，这个 key 一变就会带着合并点重查一次
  const mergedHeadsKey = mergedPullRequests.map((pr) => pr.headRefOid).join(',')

  useEffect(() => {
    if (!repoPath) return
    let cancelled = false
    const mergedHeads = mergedHeadsKey ? mergedHeadsKey.split(',') : []
    invoke<DeleteInfo>('branch_delete_info', { path: repoPath, name, mergedHeads })
      .then((data) => {
        if (cancelled) return
        setInfo(data)
        // PR 列表晚到会重查一次，上一次的失败不该留在成功的结果旁边
        setInfoError(null)
        // 默认值只在第一次拿到信息时设：PR 列表晚到会触发重查，那时用户可能已经
        // 改过勾选框了，再设一遍会把他的选择悄悄改回去
        if (defaultsApplied.current) return
        defaultsApplied.current = true
        // 后端不支持 worktree 时**不能默认勾上**——那个勾选框根本不会渲染出来，
        // 用户没有机会取消它，而 confirm() 会照着这个 state 发出 delete_worktree
        setAlsoWorktree(capabilities.worktrees && data.worktree !== null)
      })
      .catch((err) => { if (!cancelled) setInfoError(toErrorMessage(err)) })
    return () => { cancelled = true }
  }, [repoPath, name, capabilities.worktrees, mergedHeadsKey])

  const currentKey = info
    ? remoteKey(deleteBranchTargets(capabilities, info, { alsoRemote: true, alsoWorktree: false }).remote)
    : null
  const remoteGone = currentKey !== null && goneOnRemote === currentKey

  // 勾上「同时删除远程」的那一刻探测远程：这条分支还在不在，顺带把护栏要的默认分支问好。
  // 后者是一整趟 SSH 握手（实测 3 秒多），不预取的话点确认后要连两次网；前者让「PR 合并时
  // 已被自动删掉」的那种分支在点删除之前就说清楚，而不是让用户勾着一个没事可做的选项。
  // **不在弹框打开时就发**：只删本地分支的人不该因此走网络（SSH agent 审批、
  // GCM 凭据框都可能弹出来）。条件直接用 deleteBranchTargets——真正发出删除的
  // 也是它，删不了的就不白跑网络。依赖坐标字符串而不是 info：PR 列表晚到的重查不该再发一趟。
  //
  // **同一条分支在这个弹框里只探测一次**（`probes`）：取消再勾选复用上次那个 Promise，
  // 还在路上的也一样。不复用的话每勾一次就是一次 SSH 握手（可能又弹一次凭据框），远程卡住时
  // 每次还留下一个卡死的线程。只有上次问不到（null）才重新探测。删除失败后直接重试不会触发
  // 探测，这时护栏当场问：只是慢，结论不变
  //
  // 探测答「没有」时直接取消勾选，勾选框灰掉；删除那一步交给 deleteBranchTargets 按
  // remoteGone 再判一次。**删除进行中回来的答案不用**：push 已经发出去了，这时改勾选框，
  // push 若因别的原因失败，重试会悄悄跳过远程、勾选框还灰着改不回来
  const probes = useRef(new Map<string, Promise<boolean | null>>())
  const probeTarget = info
    ? deleteBranchTargets(capabilities, info, { alsoRemote, alsoWorktree: false }).remote
    : null
  const probeKey = remoteKey(probeTarget)
  useEffect(() => {
    if (!repoPath || !probeKey) return
    const [remote, branch] = probeKey.split('\0')
    let probe = probes.current.get(probeKey)
    if (!probe) {
      probe = probeRemoteBranch(repoPath, remote, branch)
      probes.current.set(probeKey, probe)
      void probe.then((present) => {
        if (present === null) probes.current.delete(probeKey)
      })
    }
    let cancelled = false
    void probe.then((present) => {
      // 用户已经取消勾选、或弹框已关：不再改界面。只认明确的 false，问不到（null）不下结论
      if (cancelled || busyRef.current || present !== false) return
      setGoneOnRemote(probeKey)
      setAlsoRemote(false)
    })
    return () => { cancelled = true }
  }, [repoPath, probeKey])

  // 远程信息还没回来就先不给删：这时候勾选框还没出现，
  // 用户根本没机会决定要不要连远程一起删
  const ready = info !== null
  const unmerged = info === null ? null : unmergedNote(info, mergedPullRequests)
  /** 这一次删除会对 worktree 带 force；按钮文案跟着换，和侧边栏的删除框一致。 */
  const forcing = alsoWorktree && info?.worktree != null && info.worktree.path === forceWorktreePath

  /**
   * 跑删除，跑完之前弹框留在原地。
   *
   * 删远程要走一次网络往返（实测到 GitHub 四五秒）。以前这里是发出去就把
   * 弹框关掉，于是界面上四五秒毫无动静，看着像卡死；现在把这段等待显示出来。
   * 失败也不关，错误就地显示，用户可以直接再点一次。
   */
  const confirm = async () => {
    if (!info || busy || endingHolder) return
    // 两个目标一起交给 `deleteBranchTargets` 算：这一步是真正发出破坏性动作的
    // 地方，不该依赖上游控件禁用没禁用、渲染没渲染。以前这里是两段分开写的
    // 三元表达式，结果 worktree 那半接上了能力判断、远程那半没有——两轮 review
    // 才把同一个缺口的两半抓齐（见该函数的注释）。
    const targets = deleteBranchTargets(capabilities, info, {
      alsoRemote,
      alsoWorktree,
      remoteGone,
      forceWorktree: forcing,
    })
    busyRef.current = true
    setBusy(true)
    setDeleteError(null)
    try {
      await onConfirm(targets, (step) => {
        setCompleted((steps) => [...steps, step])
      })
    } catch (err) {
      const code = toErrorCode(err)
      // 脏和坏都是「用户确认后可以继续」的，其余（锁住、目录被占用）再点也没用。
      // 这两个码只有删 worktree 那一步会报，所以 targets.worktreePath 就是被拦的那个
      if ((code === 'worktree_dirty' || code === 'worktree_broken') && targets.worktreePath) {
        setForceWorktreePath(targets.worktreePath)
      }
      setBusyAttempt((n) => (code === WORKTREE_BUSY ? n + 1 : 0))
      setDeleteError(toErrorMessage(err))
      busyRef.current = false
      setBusy(false)
    }
  }

  // 信息回来之后再聚焦确认按钮：焦点得先落进弹框里，回车/Esc 才有着落，
  // 而且这样 Tab 一下就能到勾选框
  useEffect(() => { if (ready) confirmRef.current?.focus() }, [ready])

  return (
    <div className="dialog-overlay">
      <div ref={boxRef} className="dialog dialog-wide">
        <div className="dlg-head">
          <span className="dlg-icon danger"><TrashGlyph /></span>
          <div>
            <div className="dialog-title">Delete Branch</div>
            <div className="dialog-message">Delete local branch from your repository</div>
          </div>
        </div>

        <div className="dlg-field">
          <span className="dlg-field-label">Branch:</span>
          <span className="dlg-value"><BranchGlyph />{name}</span>
        </div>

        {/* 后端不声明 remotes 时不给入口。和下面 worktree 那半同一个理由：
            灰着或干脆不出现都行，但不能一声不吭——用户会以为这个仓库没有上游 */}
        {info?.upstream && !capabilities.remotes && (
          <div className="dlg-note">
            该分支有上游 {info.upstream}，但当前仓库模式下本应用不管理远程分支。
            本地分支照样可以删；远程那条请在别处处理。
          </div>
        )}

        {info?.upstream && capabilities.remotes && (
          <>
            <label className="dlg-field dlg-check">
              <input
                type="checkbox"
                checked={alsoRemote && !info.remoteProtected}
                disabled={busy || info.remoteProtected || remoteGone}
                onChange={(e) => setAlsoRemote(e.target.checked)}
              />
              <span>Also delete remote branch</span>
              <span className="dlg-value"><RemoteGlyph />{info.upstream}</span>
            </label>
            {/* 灰着不说原因等于让用户以为界面坏了 */}
            {info.remoteProtected && (
              <div className="dlg-note under-check">
                {info.upstream} 是该远程的默认分支，不提供删除。本地分支照样可以删。
              </div>
            )}
            {remoteGone && !info.remoteProtected && (
              <div className="dlg-note under-check">
                远程上已经没有这条分支了（多半是合并 PR 时被自动删掉的），不用再删。本地分支照样可以删。
              </div>
            )}
          </>
        )}

        {/* 后端不支持 worktree 时不给入口，但也不能一声不吭——那样用户点了删除
            只会撞上 git 那句 "used by worktree at ..."，完全看不出该去做什么 */}
        {info?.worktree && !capabilities.worktrees && (
          <div className="dlg-note">
            该分支正被 worktree「{info.worktree.name}」检出，git 不允许删除被检出的分支。
            当前仓库模式下本应用不管理 worktree，请在别处移除它之后再回来删这个分支。
          </div>
        )}

        {info?.worktree && capabilities.worktrees && (
          <>
            <label className="dlg-field dlg-check">
              <input
                type="checkbox"
                checked={alsoWorktree}
                disabled={busy}
                onChange={(e) => {
                  setAlsoWorktree(e.target.checked)
                  // 取消勾选等于收回了确认：再勾上时 worktree 可能已经变了，得重新查一次脏
                  if (!e.target.checked) setForceWorktreePath(null)
                }}
              />
              <span>Also delete worktree</span>
              <span className="dlg-value"><FolderGlyph />{info.worktree.name}</span>
            </label>
            {/* 默认勾上是有原因的，说出来——否则用户会以为这只是个可选项，
                取消勾选后撞上 git 那句 "used by worktree at ..." 一头雾水 */}
            <div className="dlg-note under-check">
              {alsoWorktree
                ? '该分支正被这个 worktree 检出，git 不允许删除被检出的分支，所以这一项默认勾上。'
                : '不删掉这个 worktree 的话，git 会拒绝删除该分支。'}
            </div>
          </>
        )}

        {/* 同一个数字，几种读法。squash merge 之后提交对象全换了新 SHA，这个数
            必然大于 0，但内容早就进当前分支了——那种情况下喊「只能靠 reflog 找回」
            纯属误报，而且每合并一个分支就误报一次，喊到最后真出事也没人看了。
            措辞的判定在 unmergedNote */}
        {unmerged && (
          <div className={unmerged.tone === 'warning' ? 'dlg-warning' : 'dlg-note'}>
            {unmerged.text}
          </div>
        )}

        {infoError && <Reveal className="dlg-warning">{infoError}</Reveal>}
        {deleteError && <Reveal className="dlg-warning">{deleteError}</Reveal>}

        {/* 只有删 worktree 那一步会报 worktree_busy，那时它还没进 completed，info.worktree 还在 */}
        {busyAttempt > 0 && repoPath && info?.worktree && (
          <WorktreeHoldersPanel
            key={busyAttempt}
            repoPath={repoPath}
            worktreePath={info.worktree.path}
            disabled={busy}
            onEndingChange={setEndingHolder}
          />
        )}

        {/* 做完的步骤对应的勾选框消失了，不说一声的话用户点 Cancel 会以为什么都没发生 */}
        {!busy && completed.length > 0 && (
          <div className="dlg-note">
            已经删除：{completed.map((step) => (step === 'worktree' ? 'worktree' : '远程分支')).join('、')}。
            重试只做剩下的步骤。
          </div>
        )}

        {/* 删 worktree 只是把目录搬进回收站，毫秒级；真正要等网络的只有远程
            那一步，单独报它，免得用户以为界面卡了 */}
        {busy && (
          <Reveal className="dlg-progress">
            <span className="dlg-spinner" />
            {probeTarget ? '正在联系远程…' : '正在删除…'}
          </Reveal>
        )}

        <div className="dialog-actions">
          <button disabled={busy} onClick={onCancel}>Cancel</button>
          <button
            ref={confirmRef}
            className="primary danger"
            disabled={!ready || busy || endingHolder}
            onClick={() => void confirm()}
          >
            {busy ? 'Deleting…' : forcing ? '仍要删除' : 'Delete'}
          </button>
        </div>
      </div>
    </div>
  )
}
