/**
 * 布局测试的复现页：用真实组件、真实 styles.css、真实的文案函数把每个弹框撑到超长。
 * 只由 dev server 提供，不进 `vite build` 的产物。
 */
import { useEffect, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'
import '@/styles.css'
import { useConfirm, type ConfirmRequest } from '@/components/ConfirmDialog'
import { DeleteBranchDialog } from '@/components/DeleteBranchDialog'
import { SplitLocalOnlyDialog } from '@/components/SplitLocalOnlyDialog'
import { DeleteWorktreeDialog } from '@/components/DeleteWorktreeDialog'
import { useDeliverDialog } from '@/components/DeliverDialog'
import { GroupCommitDialog, type GroupCommitRequest } from '@/components/GroupCommitDialog'
import type { Blocker, GroupCandidate, GroupCommitOutcome, NameDependency } from '@/engine/svnGroupCommit'
import { useFollowReportDialog } from '@/components/FollowReportDialog'
import { useFollowConflictDialog } from '@/components/FollowConflictDialog'
import { useSvnConflictsDialog } from '@/components/SvnConflictsDialog'
import type { SvnConflict } from '@/engine/svnConflicts'
import { usePrompt } from '@/components/PromptDialog'
import { SettingsDialog } from '@/components/SettingsDialog'
import SyncRecoveryDialog from '@/components/SyncRecoveryDialog'
import SvnInitWizard from '@/components/SvnInitWizard'
import { TabBar } from '@/components/TabBar'
import { Toolbar } from '@/components/Toolbar'
import { CommandPalette } from '@/components/CommandPalette'
import type { PaletteEntry } from '@/engine/commandPalette'
import type { CustomCommandsApi } from '@/store/customCommandsStore'
import { SvnExtensionsDialog } from '@/components/SvnExtensionsDialog'
import { TsvnHooksDialog } from '@/components/TsvnHooksDialog'
import type { ExtensionsPreview } from '@/engine/svnExtensions'
import { ALL_CAPABILITIES } from '@/engine/capabilities'
import { describeDiscard } from '@/engine/discardConfirm'
import { describeFollowConflictModel, type FollowReport } from '@/engine/svnFollow'
import { describeHealth } from '@/engine/svnInit'
import { describeDeliverPreview } from '@/engine/svnSyncOut'
import type { HookEntry } from '@/engine/tsvnHooks'
import type { WorktreeHolder } from '@/engine/worktreeHolders'
import { BaselineCheckDialog } from '@/components/BaselineCheckDialog'

const paths = (n: number) =>
  Array.from({ length: n }, (_, i) => `Assets/Scripts/Aaaaaaaa/Bbbbbb/Ccccc/Ddddddddddd${i}.cs`)
const LONG_ERROR = paths(200).join('\n')
const noop = () => {}
const NO_PLAN = { restore: [], remove: [], unlink: [], overwritten: [] }

/** 「纳入更多扩展名」的预览：几百个本地改过 / 已 svn add 的文件，`blocked` 时再挂一长串挡住追加的。 */
const extensionsPreview = (blocked: boolean): ExtensionsPreview => {
  const md = (n: number) => paths(n).map((p) => p.replace(/\.cs$/, '.md'))
  return {
    current: ['.cs'],
    added: ['.md', '.json', '.txt', '.cs.meta'],
    files: 1234,
    modified: { total: 480, paths: md(200) },
    svnAdded: { total: 260, paths: md(200) },
    unversioned: 544,
    blocking: blocked
      ? { total: 300, paths: md(200).map((path, i) => ({ path, status: i % 2 ? 'deleted' : 'missing' })) }
      : { total: 0, paths: [] },
  }
}

// 名字在框里单行省略，不会撑高；长名字只是确认省略之后说明文字照样排得下
const LONG_NAME = `feat/${'very-long-branch-name-'.repeat(6)}end`

/** 复现页不读真实配置：工具栏右侧只剩那个齿轮按钮。 */
const NO_CUSTOM_COMMANDS: CustomCommandsApi = {
  commands: [],
  error: null,
  reload: async () => {},
  run: async () => {},
  openConfig: async () => {},
}

/** 命令面板撑满：几十个超长分支名，夹着带长原因的置灰条目。 */
const paletteEntries = (): PaletteEntry[] =>
  Array.from({ length: 60 }, (_, i) => ({
    id: `branch:${i}`,
    group: i % 3 === 0 ? 'command' : 'branch',
    label: `${LONG_NAME}-${'x'.repeat(i * 4)}${i}`,
    detail: i % 3 === 1 ? '远程' : undefined,
    disabledReason: i % 3 === 0 ? `上次交付没有收尾：${LONG_NAME} 停在冲突上，先在恢复框里处理` : null,
    action: { kind: 'run', run: noop },
  }))

// 占着 worktree 的进程：名字和路径都长，夹一个不给结束的（本应用自己）
const BUSY_WT = 'C:/r/.worktrees/wt'
const BUSY_HOLDERS = Array.from({ length: 12 }, (_, i): WorktreeHolder => ({
  pid: 10000 + i,
  name: `${'very-long-process-name-'.repeat(3)}${i}.exe`,
  kind: i % 3 === 0 ? 'cwd' : i % 3 === 1 ? 'openFile' : 'commandLine',
  path: `${BUSY_WT}/${paths(1)[0].replace('0.cs', `${i}.cs`)}`,
  killable: i !== 5,
  isSelf: i === 5,
  commandLine: i % 3 === 2 ? `node.exe server.mjs --cwd ${BUSY_WT} ${'--flag '.repeat(20)}` : null,
}))
const BUSY_ERROR = {
  code: 'worktree_busy',
  message:
    '移不动这个 worktree：The process cannot access the file because it is being used by another process. (os error 32)\n\n' +
    '卡在这些地方：\n  （worktree 目录本身）  —— 工作目录停在这里：node.exe (PID 15268)、bash.exe (PID 60764)',
}

// `invoke` 走这个全局。删除分支的框一打开就读分支信息，默认让它失败，错误文案撑满框。
// 「远程已经没有」那个场景要真的拿到信息、探测答 false，弹框里的说明才会全部出现
;(window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
  invoke: async (cmd: string) => {
    const scenario = new URLSearchParams(location.search).get('scenario')
    if (scenario === 'delete-worktree-busy-holders' && cmd === 'worktree_holders') {
      return BUSY_HOLDERS
    }
    if (scenario === 'delete-branch-remote-gone') {
      if (cmd === 'branch_delete_info') {
        return {
          upstream: `origin/${LONG_NAME}`,
          remote: 'origin',
          remoteBranch: LONG_NAME,
          remoteProtected: false,
          unmerged: 12,
          comparedTo: 'master',
          contentMerged: false,
          mergedVia: null,
          mergedInto: null,
          worktree: { name: LONG_NAME.replace(/\//g, '-'), path: 'C:/r/.worktrees/wt' },
        }
      }
      if (cmd === 'probe_remote_branch') return false
    }
    throw new Error(LONG_ERROR)
  },
}

function OpenOnMount({ open, children }: { open: () => void; children: ReactNode }) {
  useEffect(() => {
    open()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])
  return <>{children}</>
}

function Confirm({ request }: { request: ConfirmRequest }) {
  const { confirm, dialog } = useConfirm()
  return <OpenOnMount open={() => void confirm(request)}>{dialog}</OpenOnMount>
}

function Prompt() {
  const { prompt, dialog } = usePrompt()
  return (
    <OpenOnMount open={() => void prompt({ title: '长说明', message: LONG_ERROR })}>
      {dialog}
    </OpenOnMount>
  )
}

function Deliver({ fail = false }: { fail?: boolean }) {
  const { deliver, dialog } = useDeliverDialog()
  const model = describeDeliverPreview({
    origBranch: 'work',
    origHead: 'h'.repeat(40),
    baselineOid: 'b'.repeat(40),
    baselineRev: 1,
    remoteRev: 1,
    deliverOid: 'd'.repeat(40),
    deliverTree: 't'.repeat(40),
    changes: paths(300).map((path) => ({ status: 'M' as const, path })),
    localOnly: paths(100).map((subject, i) => ({ oid: String(i).padEnd(40, '0'), subject })),
    // 失败场景不带 outsideChanges：带了要先勾确认才点得动交付
    outsideChanges: fail ? [] : paths(100),
  })
  return (
    <OpenOnMount
      open={() =>
        void deliver({
          model,
          initialMessage: '修复排版',
          onMessageChange: noop,
          action: async () => {
            if (fail) throw new Error('[svn_commit_failed] 服务器拒绝了这次提交')
          },
        })
      }
    >
      {dialog}
    </OpenOnMount>
  )
}

/**
 * 按组提交框。30 个组（第一组名字超长、带仅本地与 merge 提交），第一组 12 个提交，预检回 200 个文件；
 * `blocked` 时再挂几条各带上百个文件的阻断，`outcome` 时直接是结果视图。
 */
function GroupCommit({
  blocked = false,
  checks,
  outcome,
}: {
  blocked?: boolean
  /** PR2 的「检查」区铺满：`syntax` 时再加 20 条语法问题。 */
  checks?: { syntax: boolean }
  outcome?: GroupCommitOutcome
}) {
  const long = `${'featureLongGroupName'.repeat(4)}End`
  const candidates: GroupCandidate[] = Array.from({ length: 30 }, (_, g) =>
    Array.from({ length: g === 29 ? 12 : 2 }, (_, i) => ({
      oid: `${g}x${i}`.padEnd(40, '0'),
      summary: `[${g === 29 ? long : `feature${g}`}] ${'调整入口按钮的位置与文案 '.repeat(i % 3 + 1)}${i}`,
      localOnly: false,
      merge: false,
    })),
  ).flat()
  candidates.push(
    { oid: 'l'.repeat(40), summary: `[${long}] 本地调试日志`, localOnly: true, merge: false },
    { oid: 'm'.repeat(40), summary: `[${long}] Merge branch`, localOnly: false, merge: true },
  )
  const files = paths(200)
  const blockers: Blocker[] = blocked
    ? [
        { kind: 'textConflict', commit: '1a2b3c4'.padEnd(40, '0'), files: files.slice(0, 40) },
        { kind: 'baselineBehind', files: files.slice(40, 160) },
        { kind: 'stale', files: files.slice(160) },
      ]
    : []
  const longName = `NewFrom${'VeryLongFeatureName'.repeat(6)}`
  const dep = (i: number, elsewhere: number): NameDependency => ({
    name: `${longName}${i}`,
    qualified: `Util.${longName}${i}`,
    usedIn: files[i % files.length],
    usedLine: 100 + i,
    definedIn: files[(i + 7) % files.length],
    definedBy: elsewhere === 0 ? { oid: '5d6e7f8'.padEnd(40, '0'), summary: `[${long}] 加工具函数 ${i}` } : null,
    elsewhere,
  })
  const checkBlockers: Blocker[] = checks?.syntax
    ? [
        {
          kind: 'syntaxError',
          issues: files.slice(0, 20).map((path, i) => ({
            path,
            line: i + 1,
            endLine: i % 2 ? i + 40 : i + 1,
            message: i % 2 ? `第 ${i + 1}–${i + 40} 行之间括号或块不配对` : `第 ${i + 1} 行的 function 没有对应的 end`,
            source: i % 3 ? 'treeSitter' : 'luajit',
          })),
        },
      ]
    : []
  const request: GroupCommitRequest = {
    outcome,
    loadCandidates: () => Promise.resolve(candidates),
    preview: (commits) =>
      Promise.resolve({
        baselineOid: 'b'.repeat(40),
        head: 'h'.repeat(40),
        branch: 'work',
        targetTree: blocked ? null : `t${commits.length}`.padEnd(40, '0'),
        files: files.map((path, i) => ({ path, status: i % 7 ? 'M' : 'A', headBlob: 'x', targetBlob: 'y' })),
        blockers: [...blockers, ...checkBlockers],
        warnings: checks ? Array.from({ length: 30 }, (_, i) => dep(i, 0)) : [],
        hints: checks ? Array.from({ length: 200 }, (_, i) => dep(i + 30, (i % 5) + 1)) : [],
        unchecked: checks
          ? Array.from({ length: 5 }, (_, i) => ({
              layer: i % 2 ? 'names' : 'syntax',
              reason: `LuaJIT 没用上（${LONG_ERROR.slice(0, 120)}），Lua 文件的语法只用 tree-sitter 查了 ${i}`,
              files: files.slice(i * 3, i * 3 + 3),
            }))
          : [],
        syntaxTool: checks ? 'luajit' : 'treeSitter',
        syntaxChecked: files.length,
        luajit: checks ? `C:/Tools/${'very-long-directory-name/'.repeat(8)}luajit.exe` : null,
      }),
    commit: () => Promise.reject(new Error(LONG_ERROR)),
    follow: () => Promise.resolve(),
    compare: () => ({ label: 'Beyond Compare', open: () => Promise.resolve() }),
    setLuajit: () => Promise.reject(new Error(LONG_ERROR)),
    pickLuajit: () => Promise.resolve(null),
  }
  return <GroupCommitDialog request={request} onClose={noop} />
}

/** 跟进冲突框（设计 2026-11-25-follow-resolve-with-disk §5）：能用磁盘内容的状态，三个按钮都在。 */
function FollowConflict() {
  const { showFollowConflict, dialog } = useFollowConflictDialog()
  const files = paths(40)
  const model = describeFollowConflictModel({
    kind: 'needsManual',
    at: 'c'.repeat(40),
    files,
    baselinePublished: true,
    leaks: [
      {
        branch: 'work',
        commit: 'l'.repeat(40),
        subject: '[Local-Only] 调试日志',
        path: files[0],
        hunks: [{ oldStart: 3, lines: 1, verdict: 'unknown' }],
      },
    ],
    staleDisk: false,
    snapshot: [['f'.repeat(40), paths(30)]],
    base: 'b'.repeat(40),
    diskReady: true,
    details: files.map((path, i) => ({
      path,
      svnRev: 40177 + i,
      svnAuthor: 'a-colleague-with-a-very-long-svn-user-name',
      svnRemoved: false,
      preview: null,
      disk: { kind: 'usable' },
    })),
    // 开头那句写出冲突的提交说明（计划 2026-12-02-follow-speedup-2 §3.3），说明可能很长
    commitSubjects: {
      ['c'.repeat(40)]:
        '功能甲乙：把模块主界面的入口改成按钮，顺带修掉切页时的闪烁、对话框关不掉、标记不消失、' +
        '切到后台再回来时列表滚动位置丢失这几个问题，另外把调试日志的开关挪到设置页',
    },
  })
  return (
    <OpenOnMount
      open={() =>
        void showFollowConflict({
          model,
          compare: () => ({ label: 'Beyond Compare', open: async () => {} }),
          run: async () => {
            throw new Error(LONG_ERROR)
          },
        })
      }
    >
      {dialog}
    </OpenOnMount>
  )
}

/** SVN 冲突列表（设计 2026-11-28-update-conflict-resolve-in-jkk §3.2）：40 个能解决的、20 个要去 TortoiseSVN 的。 */
function SvnConflicts() {
  const { showSvnConflicts, dialog } = useSvnConflictsDialog()
  const art = (n: number) =>
    Array.from({ length: n }, (_, i) => `Assets/Art/UI/Prefabs/Bbbbbb/Ccccc/Very/Deep/Eeeeeeeeeeeeee_${i}.prefab`)
  const initial: SvnConflict[] = [
    ...art(40).map((path, i) => ({
      path,
      text: i % 3 !== 2,
      props: i % 3 !== 0,
      tree: false,
      dir: false,
      gitManaged: false,
      resolvable: true,
      stopsUpdate: false,
      mergeable: i % 3 !== 2,
      treeDetail: null,
    })),
    ...paths(20).map((path, i) => ({
      path,
      text: true,
      props: false,
      tree: i % 2 === 0,
      dir: false,
      gitManaged: i % 2 === 1,
      resolvable: false,
      stopsUpdate: i % 2 === 1,
      mergeable: false,
      // 树冲突那一行下面带一段说明（设计 2026-12-05 §5.2），最长的是「改过 × 删除」
      treeDetail: i % 2 === 0 ? { operation: 'update', action: 'delete', reason: 'edit', kind: 'file' } : null,
    })),
  ]
  return (
    <OpenOnMount
      open={() =>
        void showSvnConflicts({
          initial,
          load: async () => initial,
          resolve: async () => {
            throw new Error(LONG_ERROR)
          },
          merge: () => ({ label: 'UnityYAMLMerge', open: async () => {} }),
        })
      }
    >
      {dialog}
    </OpenOnMount>
  )
}

function Follow() {
  const { showFollowReport, dialog } = useFollowReportDialog()
  const report: FollowReport = {
    newFloor: 120,
    verified: false,
    changes: paths(300).map((path) => ({ path, rev: 120, author: 'someone' })),
    removed: paths(100),
    // 丢弃的 commit 每行是提交说明（计划 2026-12-02-follow-speedup-2 §3.3），说明可能很长；分组名也带说明
    dropped: Array.from({ length: 30 }, (_, i) => i.toString(16).padStart(40, '0')),
    rewritten: [],
    snapshot: [['f'.repeat(40), paths(100)]],
    commitSubjects: Object.fromEntries([
      ...Array.from({ length: 30 }, (_, i) => [
        i.toString(16).padStart(40, '0'),
        `功能甲乙：把模块主界面的入口改成按钮，顺带修掉切页时的闪烁、对话框关不掉、标记不消失这几个问题（第 ${i} 次）`,
      ]),
      ['f'.repeat(40), '整包提交 svn update 之后的 Assets/Plugin 目录，顺带把插件工程的平台设置改回默认'],
    ]),
    drift: paths(100),
    // 附注是「分支比 SVN 多 120 行、少 7 行 · 改过它的提交：…」（计划 2026-11-16 的 B），提交说明可能
    // 很长：长附注也不能把路径挤没
    driftLines: Object.fromEntries(
      paths(100).map((p) => [p, { added: 120, removed: 7, binary: false }]),
    ),
    // 每个对不上的文件后面还有一个「对比」：按钮跟在长路径后面，不能把附注挤没
    driftRange: { from: 'b'.repeat(40), to: 't'.repeat(40) },
    overlap: paths(100).map((path) => ({
      path,
      commits: [
        'd4e5f6a7 功能甲乙：把模块主界面的入口改成按钮，顺带修掉切页时的闪烁',
        '9f1e2d3a [Local-Only] 调试日志',
      ],
      matchesDisk: false,
    })),
    // 9.1 的按钮在「需要你留意」最后，最容易被挤到够不着的地方
    // 只取一半：drift 里能放回的不进「对不上」那一节，全取的话那一节是空的，上面的长附注量不到
    restorable: paths(100).slice(50),
    stage: { decisions: {}, uncertain: paths(100), lost: paths(100), discarded: [] },
    movedBranches: [],
    behindBranches: [],
    leaks: [],
    pinnedRef: null,
    evidence: 'heuristic',
    evidenceCutoffMs: null,
    // 页脚多一行「跟进用时」：超长场景里它也得在
    elapsedMs: 70_400,
  }
  return (
    <OpenOnMount
      open={() =>
        void showFollowReport({
          report,
          readUser: async () => ({ configured: null, detected: null }),
          saveUser: async () => {},
          restoreLocalOnly: async (ps) => ({
            restored: [],
            skipped: ps.map((path) => ({ path, reason: LONG_ERROR })),
          }),
          // 点了就报一条超长的启动失败：截图核对那一行的缩进与断行（布局测试不点它）
          compare: () => ({
            label: 'Beyond Compare',
            open: async () => {
              throw new Error(LONG_ERROR)
            },
          }),
        })
      }
    >
      {dialog}
    </OpenOnMount>
  )
}

function hookEntries(n: number): HookEntry[] {
  return paths(n).map((wcPath) => ({
    kind: 'post_commit',
    wcPath,
    command: `"C:\\Program Files\\jkk\\jkk.exe" --hook post_commit ${wcPath}`,
    wait: 'true',
    show: 'false',
    enforce: 'false',
  }))
}

const SCENES: Record<string, () => ReactNode> = {
  'baseline-check-lying-long': () => (
    <BaselineCheckDialog
      state={{ phase: 'done', health: { status: 'lying', files: paths(300) }, visible: true }}
      onHide={noop}
      onClose={noop}
      onRebuild={noop}
    />
  ),
  'baseline-check-failed-long': () => (
    <BaselineCheckDialog state={{ phase: 'failed', message: LONG_ERROR, visible: true }} onHide={noop} onClose={noop} onRebuild={noop} />
  ),
  'confirm-long-warning': () => {
    // 原来 RepoTab.handleCheckBaseline 的形状（现在体检基线用 BaselineCheckDialog），留作长警告条的场景
    const d = describeHealth({ status: 'lying', files: paths(300) })
    return (
      <Confirm
        request={{
          title: d.title,
          message: '下面这些文件，基线记的内容与服务器上的不一致：',
          warning: d.detail,
          confirmLabel: '重建基线',
        }}
      />
    )
  },
  'confirm-long-message': () => (
    <Confirm
      request={{ title: '长正文', message: LONG_ERROR, confirmLabel: '知道了', notice: 'attention' }}
    />
  ),
  // 正文长、执行又失败：原来用「更新」确认框，靠它列的 20 个文件撑长正文。设计 2026-12-05 §5.3
  // 去掉那份清单后它只剩几行，量不到「正文超长 + 长错误」，换成丢弃几百个文件失败
  'confirm-long-error': () => (
    <Confirm
      request={{
        ...describeDiscard(paths(300), { ...NO_PLAN, unlink: paths(100) }, false, []),
        action: async () => {
          throw new Error(LONG_ERROR)
        },
      }}
    />
  ),
  // Ctrl+A 全选后丢弃：两段都很长
  'confirm-discard-long': () => (
    <Confirm request={describeDiscard(paths(600), { ...NO_PLAN, unlink: paths(300) }, true, paths(600))} />
  ),
  'prompt-long-message': () => <Prompt />,
  // 「远程已经没有」的说明 + worktree 说明 + 未合并警告都在框里，再点删除失败、错误撑满框：
  // 说明只在勾选之后出现，最容易把下面的错误挤到视野外
  'delete-branch-remote-gone': () => (
    <DeleteBranchDialog
      repoPath="C:\\repo"
      name={LONG_NAME}
      capabilities={ALL_CAPABILITIES}
      mergedPullRequests={[]}
      onCancel={noop}
      onConfirm={async () => {
        throw new Error(LONG_ERROR)
      }}
    />
  ),
  'delete-branch-long-error': () => (
    <DeleteBranchDialog
      repoPath="C:\\repo"
      name="feat/x"
      capabilities={ALL_CAPABILITIES}
      mergedPullRequests={[]}
      onCancel={noop}
      onConfirm={async () => {}}
    />
  ),
  'delete-worktree-long-error': () => (
    <DeleteWorktreeDialog
      repoPath="C:/r"
      worktree={{ name: 'wt', path: 'C:/r/.worktrees/wt', head: 'h', branch: 'feat/x', isMain: false }}
      onCancel={noop}
      onConfirm={async () => {
        throw new Error(LONG_ERROR)
      }}
    />
  ),
  'delete-worktree-busy-holders': () => (
    <DeleteWorktreeDialog
      repoPath="C:/r"
      worktree={{ name: 'wt', path: BUSY_WT, head: 'h', branch: 'feat/x', isMain: false }}
      onCancel={noop}
      onConfirm={async () => {
        throw BUSY_ERROR
      }}
    />
  ),
  // 向导不是弹框，住在标签页里：照 App.tsx 套上标签栏和 .tab-panel，标签栏占掉的高度也要算进去
  'wizard-long-error': () => (
    <div className="app">
      <TabBar
        tabs={[{ id: 't', path: 'C:\\repo' }]}
        activeId="t"
        onActivate={noop}
        onClose={noop}
        onCloseAll={noop}
        onCloseOthers={noop}
        onOpenRepo={noop}
      />
      <div className="tab-panel" style={{ display: 'flex' }}>
      <div className="repo-tab">
        <SvnInitWizard
          repoPath="C:\\repo"
          onCancel={noop}
          onFinish={noop}
          onPreflight={async () => {
            throw new Error(LONG_ERROR)
          }}
          onInit={async () => {
            throw new Error(LONG_ERROR)
          }}
        />
      </div>
      </div>
    </div>
  ),
  // 工具栏不是弹框，不进 SCENARIOS：toolbar.layout.ts 量按住 Ctrl 前后按钮挪没挪、
  // Ctrl+点击跑的是不是变体（记在 window.__toolbarRuns 里）；带上落后 / 领先数，徽标也在按钮里占宽度
  'toolbar-ctrl': () => (
    <Toolbar
      branch="main"
      upstream={{ branch: 'main', upstream: 'origin/main', ahead: 3, behind: 12 }}
      onRun={async (command, args) => {
        const w = window as unknown as { __toolbarRuns?: unknown[] }
        ;(w.__toolbarRuns ??= []).push({ command, args })
      }}
      commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: 'abc1234' }}
      customCommands={NO_CUSTOM_COMMANDS}
      capabilities={ALL_CAPABILITIES}
    />
  ),
  'deliver-long': () => <Deliver />,
  'deliver-short-error': () => <Deliver fail />,
  'group-commit-long-error': () => <GroupCommit />,
  'group-commit-blocked-long': () => <GroupCommit blocked />,
  'group-commit-checks-long': () => <GroupCommit checks={{ syntax: true }} />,
  'group-commit-luajit-long': () => <GroupCommit checks={{ syntax: false }} />,
  'group-commit-result-long': () => (
    <GroupCommit
      outcome={{
        kind: 'unknown',
        message: LONG_ERROR,
        // 两种没写回都铺满，两段一起量
        notRestored: paths(50).map((path, i) => ({
          path,
          headBlob: 'x',
          reason: i % 2 ? '写不回去（被别的程序占用）' : '提交期间被改过（磁盘上不是提交前的内容），没有写回',
          retry: i % 2 === 1,
        })),
      }}
    />
  ),
  'follow-report-long': () => <Follow />,
  'follow-conflict-long': () => <FollowConflict />,
  'follow-conflict-long-error': () => <FollowConflict />,
  'svn-conflicts-long': () => <SvnConflicts />,
  'svn-conflicts-confirm-long': () => <SvnConflicts />,
  'split-local-only-long': () => (
    <SplitLocalOnlyDialog
      request={{
        label: `0a1b2c3 ${'add @klassklassx '.repeat(8)}`,
        files: paths(66),
        split: () => Promise.reject(new Error(LONG_ERROR)),
      }}
      onClose={noop}
    />
  ),
  'svn-extensions-blocked-long': () => (
    <SvnExtensionsDialog
      current={Array.from({ length: 18 }, (_, i) => `.ext${i}`)}
      initialText=".md, .json, .txt, .cs.meta"
      preview={() => Promise.resolve(extensionsPreview(true))}
      append={() => Promise.reject(new Error(LONG_ERROR))}
      onClose={noop}
    />
  ),
  'svn-extensions-append-error': () => (
    <SvnExtensionsDialog
      current={['.cs', '.lua']}
      initialText=".md"
      preview={() => Promise.resolve(extensionsPreview(false))}
      append={() => Promise.reject(new Error(LONG_ERROR))}
      onClose={noop}
    />
  ),
  'tsvn-hooks-long': () => (
    <TsvnHooksDialog
      status={{
        supported: true,
        health: { state: 'notRegistered' },
        planned: hookEntries(60),
        conflicts: hookEntries(60),
        exe: 'C:\\Program Files\\jkk\\jkk.exe',
      }}
      error={LONG_ERROR}
      onRegister={noop}
      onUnregister={noop}
      onClose={noop}
    />
  ),
  'settings-long-error': () => (
    <SettingsDialog
      initial={{
        closeToTray: true,
        trayAvailable: true,
        showShortcut: 'Ctrl+Alt+Shift+Super+F12',
        shortcutError: LONG_ERROR,
        defaultShortcut: 'Ctrl+Alt+J',
        svnAutoFollow: true,
        autoFetch: true,
        autoFetchMinutes: 1440,
      }}
      onSave={async () => {
        throw new Error(LONG_ERROR)
      }}
      onClose={noop}
    />
  ),
  // 上次失败的原话列着几百个被占的文件，点「继续」又失败、长错误挂在按钮条上方：两颗按钮仍要够得着
  'sync-recovery-long': () => (
    <SyncRecoveryDialog
      unfinished={{
        flow: 'sync_in',
        phase: 'stashed',
        opid: 'op',
        startedAt: 1,
        origBranch: LONG_NAME,
        lastError: {
          code: 'sync_in_files_in_use',
          message: `svn update 没跑完：下面这些文件正被别的程序开着。\n${LONG_ERROR}`,
          at: 1_764_000_000,
        },
        wip: { onBaseline: true, commits: 25, stashFiles: 8 },
      }}
      onChoose={async () => {
        throw new Error(LONG_ERROR)
      }}
    />
  ),
  // 停在冲突上（设计 2026-12-05 §5.4）：几十处卡住更新的树冲突各带一段说明，详情里又是长原文；
  // 最上面还有「停住期间被别的程序改过」的红字清单（§5.5）
  'sync-recovery-conflicts-long': () => (
    <SyncRecoveryDialog
      strandedEdits={{ files: paths(30), since: 1_764_000_000_000 }}
      unfinished={{
        flow: 'sync_in',
        phase: 'stashed',
        opid: 'op',
        startedAt: 1,
        origBranch: LONG_NAME,
        lastError: {
          code: 'sync_in_update_conflict',
          message: `svn update 产生了本应用不能放行的冲突，这次没有更新完。\n${LONG_ERROR}`,
          at: 1_764_000_000,
        },
        wip: { onBaseline: true, commits: 25, stashFiles: 8 },
      }}
      loadConflicts={async () =>
        paths(40).map((path, i) => ({
          path,
          text: false,
          props: false,
          tree: i % 4 !== 3,
          dir: false,
          gitManaged: i % 4 === 3,
          resolvable: false,
          stopsUpdate: true,
          mergeable: false,
          treeDetail: i % 4 !== 3 ? { operation: 'update', action: 'delete', reason: 'edit', kind: 'file' } : null,
        }))
      }
      onChoose={async () => {
        throw { code: 'sync_in_update_conflict', message: LONG_ERROR }
      }}
    />
  ),
  'palette-long': () => (
    <CommandPalette
      entries={paletteEntries()}
      recent={[]}
      listFiles={async () => ({ paths: paths(300), truncated: true })}
      onPickFile={noop}
      onDone={noop}
      onClose={noop}
    />
  ),
  'settings-load-failed': () => (
    <SettingsDialog initial={null} loadError={LONG_ERROR} onSave={async () => {}} onClose={noop} />
  ),
}

const id = new URLSearchParams(location.search).get('scenario') ?? ''
const scene = SCENES[id]
if (!scene) throw new Error(`复现页没有这个场景：${id}`)
createRoot(document.getElementById('root')!).render(scene())
