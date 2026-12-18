import { useState } from 'react'
import {
  describeAudit,
  describeEolMigration,
  describeMissingBaseline,
  describeSync,
  syncBannerIsSuppressed,
  type EolStatus,
  type ServerAudit,
  type SyncStatus,
} from '../engine/svnSync'
import {
  describeUnfinishedSync,
  otherBannersAreSuppressed,
  type SyncState,
  type SyncStateUnreadable,
} from '../engine/svnJournal'
import {
  describeAutoFollowConflict,
  describeAutoFollowSkip,
  describeHeldBack,
  describePendingRestores,
  type AutoFollowConflict,
  type AutoFollowNotice,
  type FollowActionId,
  type HeldBackFile,
  type PendingRestore,
} from '../engine/svnFollow'
import type { SyncActionId } from '../engine/svnSyncIn'
import type { GroupCommitActionId } from '../engine/svnGroupCommit'
import type { SyncOutActionId } from '../engine/svnSyncOut'
import type { BannerAction } from '../engine/svnSync'
import { describeStaleHooks, type HookHealth } from '../engine/tsvnHooks'
import {
  describeBaselineMismatch,
  mismatchCheckApplies,
  type BaselineMismatch,
} from '../engine/svnMismatch'
import type { SyncActionBusy } from './svnFlowShared'
import { needsRecovery } from '../engine/syncRecovery'

/** 交付那一组按钮的 id。`BannerAction.id` 是所有横幅共用的联合类型，在这里收窄。 */
function isSyncOutAction(id: BannerAction['id']): id is SyncOutActionId {
  return id === 'syncOutCleanup' || id === 'syncOutContinue' || id === 'syncOutAbort'
}

interface BaselineBannerProps {
  /** 是不是 SVN 混合仓库。普通 git 仓库下整个组件什么都不渲染。 */
  isSvn: boolean
  sync: SyncStatus | null
  audit: ServerAudit | null
  /** 行尾规则装了没有（spec §7.3.0）。`null` = 还没读到。 */
  eol: EolStatus | null
  /**
   * 同步锁与上次未收尾的 journal（spec §5.1、§7.6）。`null` = 还没读到；
   * `{ readError }` = 读失败，照样挂红条。
   *
   * 它挂出来的横幅**排在最前，且其余横幅全部让位**——理由见组件里的注释。
   */
  syncState: SyncState | SyncStateUnreadable | null
  /** 基线分支 `svn/base` 不存在（第 70 条）：挂恢复横幅，出口是重建基线。 */
  baselineMissing?: boolean
  /** 重建基线。调用方负责先弹确认。 */
  onRebuild: () => void
  /** 体检当前基线：失同步横幅与「看法不一致」横幅上的那颗按钮。 */
  onCheck: () => void
  /** 走一次行尾迁移。调用方负责先弹确认。 */
  onMigrateEol: () => void
  /** 未收尾同步横幅上「更新」那一组的「继续 / 放弃」，跟进记录的「继续」，按组提交的「恢复」。 */
  onSyncAction: (id: SyncActionId | FollowActionId | GroupCommitActionId) => void
  /** 未收尾同步横幅上「交付」那一组的「清理 / 继续 / 停止」。 */
  onSyncOutAction: (id: SyncOutActionId) => void
  /**
   * 未收尾横幅上执行中的那颗按钮（2026-11-19 使用报告问题 2）：rebase 冲突时的「继续」不弹确认框，
   * 进度只能显示在按钮上。有值时整条横幅的按钮禁用。
   */
  syncActionBusy?: SyncActionBusy | null
  /**
   * 横幅上的「更新…」，与工具栏的「更新」是同一个入口。计划 Task 3 起整体前进归入
   * 「SVN 侧有新内容」，出口改成「跟进」，`describeSync` 暂时不再产出这颗按钮。
   */
  onSvnUpdate: () => void
  /**
   * 「SVN 侧有新内容」与「当前分支落后基线」横幅上的「跟进」。没传时不渲染这颗按钮：
   * 留一颗点了没反应的按钮比没有更糟。
   */
  onFollow?: () => void
  /** 跟进执行中。要走服务器体检，几秒里按钮要有反应，也不能再点一次。 */
  followBusy?: boolean
  /** TortoiseSVN 钩子的健康状态（C1h）。`null` = 还没读到或不适用。 */
  hooks?: HookHealth | null
  /** 失效横幅上的「重新注册」：打开钩子注册框。没传时不渲染。平时的入口在工具栏「SVN ▾」里。 */
  onOpenHooks?: () => void
  /** 失效横幅上的「撤销注册」。调用方负责先弹确认。 */
  onUnregisterHooks?: () => void
  /**
   * 这一次为什么没自动跟进（事故分析 6.12）。只挂在「SVN 侧有新内容」那条横幅上；调用方按现场
   * 核对过（`autoFollowKey`），过时的原因不会传进来。
   */
  autoFollowSkip?: string | null
  /**
   * 被重放冲突拦下时的冲突文件（与 `autoFollowSkip` 同一次结果）。有它时不写那一行灰字，冲突文件
   * 单独成组、排在新内容列表上面（2026-11-19 使用报告问题 1）。
   */
  autoFollowConflict?: AutoFollowConflict | null
  /**
   * 上一次部分自动跟进留下的文件（`heldBackFor`；`stale`：之后 HEAD 变过）。还在新内容里、revision
   * 没变的那些按原因单独成组，从新内容列表里摘掉（使用报告 2026-11-23）。
   */
  heldBack?: { files: HeldBackFile[]; stale: boolean } | null
  /** 自动跟进完成后那条不打断操作的提示。`null` 不渲染。 */
  autoFollowed?: AutoFollowNotice | null
  /** 提示上的「查看详情」：弹同一份跟进报告。 */
  onAutoFollowedDetails?: () => void
  /** 提示上的「知道了」。 */
  onAutoFollowedDismiss?: () => void
  /**
   * 跟进记下、此刻现场重验能放回的文件（计划 2026-11-12-auto-restore-local-only 的 C）。空数组不挂。
   */
  pendingRestores?: PendingRestore[]
  /** 「放回」。没传时不渲染这一条横幅。 */
  onRestorePending?: () => void
  /** 「不放回」。 */
  onDismissPending?: () => void
  /** 放回执行中。 */
  restoreBusy?: boolean
  /**
   * 「jkk 与 TortoiseSVN 看法不一致」的文件（设计 2026-11-25 §6）。`null` = 没查或没查到。
   * 渲染前照样过一遍 `mismatchCheckApplies`：查询跟着「本地改动」刷新，失同步结论先变时
   * 上一次的结果还留着，那时它已经不成立了。
   */
  mismatch?: BaselineMismatch | null
  /** 体检报「基线没问题」时的那组文件（`mismatchKey`）：同一组不再挂。 */
  mismatchAck?: string | null
}

/**
 * 失同步横幅 + 服务器侧漏收提示（spec §6.6、§6.3.1）。
 *
 * # 这里也是「重建基线」与「手动体检」唯一的入口
 *
 * 两个后端命令 Phase 1b 就做好了，但一直没有界面入口（1b 决策日志 NB-6）。
 * spec §16 的 Phase 1 验收语写着「此期只报警 + **提供重建基线**」——没有入口，
 * 那一期是不自洽的：基线一旦被外部 TortoiseSVN 操作弄失同步，
 * 「相对上次更新改了什么」这个核心收益就永久失效、且没有任何出路。
 *
 * # 两条提示是**独立**的，不能互相覆盖
 *
 * 失同步说的是「revision 对不上」，漏收说的是「文件根本没下来」。
 * 一个正常、另一个不正常是完全可能的组合，所以分两条渲染。
 *
 * # 同步正常时不挂体检入口，只在看到症状时提示
 *
 * revision 一致不代表基线内容正确：`Lying`（基线记的内容与服务器不符）恰恰发生在
 * revision 完全对得上的时候（2026-09-16 独立 review）。原来的办法是同步正常时常驻一行
 * 「体检基线」，等用户怀疑时去点；用户反馈：正常使用就不该怀疑，也不知道什么时候该怀疑
 * （设计 2026-11-25）。现在同步正常时什么都不挂，jkk 看到「本地改动里有、TortoiseSVN 却说
 * 没改」的文件时才提示（`describeBaselineMismatch`）；手动体检挪到工具栏「SVN ▾」。
 *
 * # 行尾迁移横幅会让失同步横幅让位
 *
 * 迁移未完成时基线的**形状**就是错的（spec §7.3.0），此时失同步横幅给出的结论不可靠，
 * 而且两者的出口都指向重建基线——挂两条只是噪音。判据在 `syncBannerIsSuppressed` 里，
 * 不散进这里。「看法不一致」横幅那时也不挂（`mismatchCheckApplies`）。
 *
 * 唯一的例外是 `pinnedReset`：那时 `describeEolMigration` 自己返回 `null`，
 * 失同步横幅照常渲染，因为它指的是另一件必须先做的事。
 */
export function BaselineBanner({
  isSvn,
  sync,
  audit,
  eol,
  syncState,
  baselineMissing = false,
  onRebuild,
  onCheck,
  onMigrateEol,
  onSyncAction,
  onSyncOutAction,
  syncActionBusy = null,
  onSvnUpdate,
  onFollow,
  followBusy = false,
  hooks = null,
  onOpenHooks,
  onUnregisterHooks,
  autoFollowSkip = null,
  autoFollowConflict = null,
  heldBack = null,
  autoFollowed = null,
  onAutoFollowedDetails,
  onAutoFollowedDismiss,
  pendingRestores = [],
  onRestorePending,
  onDismissPending,
  restoreBusy = false,
  mismatch = null,
  mismatchAck = null,
}: BaselineBannerProps) {
  // 未收尾 / 同步进行中排在最前，其余一律让位：那两种状态下仓库停在中间态，
  // 别的横幅拿半推进的基线算出来的结论可能是错的，而它们的出口（重建基线）
  // 此刻是危险的——会移动正被依赖的基线指针。
  // 停在服务器原版上时由阻塞式恢复框接手（2026-11-30 事故），横幅不再重复说一遍；其余横幅照旧让位
  const unfinished = needsRecovery(syncState) ? null : describeUnfinishedSync(syncState)
  const hushed = otherBannersAreSuppressed(syncState)
  // 基线丢了（第 70 条）排在行尾迁移前面：迁移同样要读基线，留着那颗按钮点了只会报错
  // （PR 115 review）。恢复横幅占失同步横幅的位置，按钮走同一套分发
  const missing = !hushed && isSvn ? describeMissingBaseline(baselineMissing, sync) : null
  const eolModel = hushed || missing ? null : describeEolMigration(eol, sync)
  const model = hushed
    ? null
    : missing ?? (syncBannerIsSuppressed(eol, sync) ? null : describeSync(sync))
  const auditModel = hushed ? null : describeAudit(audit)
  // `mismatchCheckApplies` 自己也看 hushed（`otherBannersAreSuppressed`）
  const mismatchModel = mismatchCheckApplies(isSvn, sync, eol, syncState)
    ? describeBaselineMismatch(mismatch, mismatchAck)
    : null
  // 钩子失效不受 hushed 影响：它说的是 TortoiseSVN 那边会报错，与基线的中间态无关
  const staleHooks = isSvn ? describeStaleHooks(hooks) : null
  const [copied, setCopied] = useState(false)
  // 「跟进」只在调用方接了流程时才出现（见 `onFollow` 的说明）
  const modelActions = (model?.actions ?? []).filter((a) => a.id !== 'follow' || onFollow)
  // 只挂在「SVN 侧有新内容」上：别的横幅（回退、钉死的 external）本来就不会自动跟进
  const skipApplies = !!model && !!autoFollowSkip && sync?.verdict.kind === 'externallyAdvanced'
  const conflictGroup =
    skipApplies && autoFollowConflict && autoFollowConflict.files.length > 0
      ? describeAutoFollowConflict(autoFollowConflict)
      : null
  const skipNote =
    skipApplies && !conflictGroup && autoFollowSkip ? describeAutoFollowSkip(autoFollowSkip) : null
  // 同样只挂在「SVN 侧有新内容」上（`describeHeldBack` 自己核对判定）；基线丢了时那条横幅不是它
  const heldGroup =
    model && !missing && heldBack
      ? describeHeldBack(
          heldBack.files,
          sync,
          conflictGroup ? autoFollowConflict : null,
          heldBack.stale,
        )
      : null
  // 留下的文件已经在那一组里，新内容列表不再列一遍
  const newFiles = (model?.files ?? []).filter((f) => !heldGroup?.lines.has(f))
  // 自动跟进的提示不受 hushed 影响：它说的是已经做完的事
  const notice = isSvn ? autoFollowed : null
  // 中间态时让位：后端那时也不给数据，这里再挡一次
  const missingPatch =
    isSvn && !hushed && onRestorePending ? describePendingRestores(pendingRestores) : null

  if (
    !unfinished &&
    !eolModel &&
    !model &&
    !auditModel &&
    !mismatchModel &&
    !staleHooks &&
    !notice &&
    !missingPatch
  ) {
    return null
  }

  return (
    <>
      {notice && (
        <div className={`banner-baseline ${notice.tone}`} role="status">
          <div className="banner-baseline-head">
            <strong>{notice.title}</strong>
          </div>
          <p className="banner-baseline-detail">{notice.detail}</p>
          <div className="banner-baseline-actions">
            {onAutoFollowedDetails && <button onClick={onAutoFollowedDetails}>查看详情</button>}
            {onAutoFollowedDismiss && <button onClick={onAutoFollowedDismiss}>知道了</button>}
          </div>
        </div>
      )}
      {missingPatch && (
        <div className="banner-baseline warn">
          <div className="banner-baseline-head">
            <strong>{missingPatch.title}</strong>
          </div>
          <p className="banner-baseline-detail">{missingPatch.detail}</p>
          <ul className="banner-baseline-files">
            {missingPatch.files.map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ul>
          <div className="banner-baseline-actions">
            <button disabled={restoreBusy} onClick={onRestorePending}>
              {restoreBusy ? '正在放回…' : '放回'}
            </button>
            {onDismissPending && (
              <button disabled={restoreBusy} onClick={onDismissPending}>
                不放回
              </button>
            )}
          </div>
        </div>
      )}
      {unfinished && (
        <div className={`banner-baseline ${unfinished.tone}`}>
          <div className="banner-baseline-head">
            <strong>{unfinished.title}</strong>
          </div>
          <p className="banner-baseline-detail">{unfinished.detail}</p>
          {unfinished.note && (
            <p className="banner-baseline-note">{unfinished.note}</p>
          )}
          {unfinished.actions.length > 0 && (
            <div className="banner-baseline-actions">
              {unfinished.actions.map((a) => (
                // 按 id 分流：交付记录的按钮交给「更新」的继续 / 放弃，后端会以
                // sync_out_not_supported 拒绝。其余只可能是 `syncActions` 的那两个值
                // 、跟进的 `followContinue`（Task 9 的测试钉着）或按组提交的 `groupCommitContinue`
                // 执行中整条横幅的按钮都禁用：rebase 冲突时的「继续」不弹框，没有框挡着
                <button
                  key={a.id}
                  disabled={!!syncActionBusy}
                  onClick={() =>
                    isSyncOutAction(a.id)
                      ? onSyncOutAction(a.id)
                      : onSyncAction(a.id as SyncActionId | FollowActionId | GroupCommitActionId)
                  }
                >
                  {syncActionBusy?.id === a.id ? syncActionBusy.label : a.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      {eolModel && (
        <div className={`banner-baseline ${eolModel.tone}`}>
          <div className="banner-baseline-head">
            <strong>{eolModel.title}</strong>
          </div>
          <p className="banner-baseline-detail">{eolModel.detail}</p>
          {eolModel.note && <p className="banner-baseline-note">{eolModel.note}</p>}
          <div className="banner-baseline-actions">
            {eolModel.actions.map((a) => (
              <button key={a.id} onClick={onMigrateEol}>
                {a.label}
              </button>
            ))}
          </div>
        </div>
      )}
      {model && (
        <div className={`banner-baseline ${model.tone}`}>
          <div className="banner-baseline-head">
            <strong>{model.title}</strong>
          </div>
          <p className="banner-baseline-detail">{model.detail}</p>
          {model.command && (
            <pre className="banner-baseline-command">{model.command}</pre>
          )}
          {model.note && <p className="banner-baseline-note">{model.note}</p>}
          {skipNote && <p className="banner-baseline-note">{skipNote}</p>}
          {conflictGroup && (
            <div className="banner-baseline-conflict" role="alert">
              <strong>{conflictGroup.title}</strong>
              <ul className="banner-baseline-files">
                {conflictGroup.files.map((f) => (
                  <li key={f}>{f}</li>
                ))}
              </ul>
              <p className="banner-baseline-note">{conflictGroup.note}</p>
            </div>
          )}
          {heldGroup && (
            <div className="banner-baseline-conflict" role="alert">
              <strong>{heldGroup.title}</strong>
              {heldGroup.groups.map((g) => (
                <div key={g.reason}>
                  <p className="banner-baseline-held-reason">{g.reason}</p>
                  <ul className="banner-baseline-files">
                    {g.files.map((f) => (
                      <li key={f}>{f}</li>
                    ))}
                  </ul>
                </div>
              ))}
              <p className="banner-baseline-note">{heldGroup.note}</p>
            </div>
          )}
          {(conflictGroup || heldGroup) && newFiles.length > 0 && (
            <p className="banner-baseline-files-label">SVN 侧的新内容：</p>
          )}
          {newFiles.length > 0 && (
            <ul className="banner-baseline-files">
              {newFiles.map((f) => (
                <li key={f}>{f}</li>
              ))}
            </ul>
          )}
          <div className="banner-baseline-actions">
            {modelActions.map((a) => (
              <button
                key={a.id}
                disabled={a.id === 'follow' && followBusy}
                onClick={() => {
                  if (a.id === 'follow') onFollow?.()
                  else if (a.id === 'rebuild') onRebuild()
                  else if (a.id === 'check') onCheck()
                  else if (a.id === 'svnUpdate') onSvnUpdate()
                  else if (a.id === 'updateWhitelistDir' && model.command) {
                    void navigator.clipboard.writeText(model.command)
                    setCopied(true)
                    // 复位，否则按钮永远停在「已复制」，用户再点一次
                    // 不知道到底复制成功没有。
                    window.setTimeout(() => setCopied(false), 1500)
                  }
                }}
              >
                {a.id === 'updateWhitelistDir' && copied
                  ? '已复制'
                  : a.id === 'follow' && followBusy
                    ? '正在跟进…'
                    : a.label}
              </button>
            ))}
          </div>
        </div>
      )}
      {auditModel && (
        <div className={`banner-baseline ${auditModel.tone}`}>
          <div className="banner-baseline-head">
            <strong>{auditModel.title}</strong>
          </div>
          <p className="banner-baseline-detail">{auditModel.detail}</p>
          <ul className="banner-baseline-files">
            {auditModel.files.map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ul>
        </div>
      )}
      {mismatchModel && (
        <div className={`banner-baseline ${mismatchModel.tone}`} data-banner="baseline-mismatch">
          <div className="banner-baseline-head">
            <strong>{mismatchModel.title}</strong>
          </div>
          <p className="banner-baseline-detail">{mismatchModel.detail}</p>
          <ul className="banner-baseline-files">
            {(mismatchModel.files ?? []).map((f) => (
              <li key={f}>{f}</li>
            ))}
          </ul>
          <div className="banner-baseline-actions">
            {mismatchModel.actions.map((a) => (
              <button key={a.id} onClick={onCheck}>
                {a.label}
              </button>
            ))}
          </div>
        </div>
      )}
      {staleHooks && (
        <div className="banner-baseline warn">
          <div className="banner-baseline-head">
            <strong>{staleHooks.title}</strong>
          </div>
          <p className="banner-baseline-detail">{staleHooks.detail}</p>
          <div className="banner-baseline-actions">
            {onOpenHooks && <button onClick={onOpenHooks}>重新注册</button>}
            {onUnregisterHooks && <button onClick={onUnregisterHooks}>撤销注册</button>}
          </div>
        </div>
      )}
    </>
  )
}

export default BaselineBanner
