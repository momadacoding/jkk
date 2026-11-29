import type { DangerConfirmModel } from './conflicts'
import type { ExternalTool } from './externalTools'
import type { ConflictInfo, StageInfo } from './types'

/** 冲突提示里的按钮。`keep` / `delete` 是 ③ 的二选一，`ours` / `theirs` 是 ④c 的整个取一边。 */
export type ConflictAction = 'openMerge' | 'stage' | 'keep' | 'delete' | 'ours' | 'theirs'

/** 冲突的哪一边：`ours` = stage 2（永远是 HEAD），`theirs` = stage 3。与后端 `conflicts::Side` 一致。 */
export type ConflictSide = 'ours' | 'theirs'

/** 「用哪一边」两个按钮的名字。 */
export interface SideLabels {
  ours: string
  theirs: string
}

export interface ConflictViewModel {
  heading: string
  body: string
  /** 下面要不要接着显示 HEAD 对比工作区的 diff。 */
  showDiff: boolean
  /** 非 null 时用这句话代替 diff：工作区与 HEAD 逐字节相同，另一边的改动都不在里面。 */
  sameAsHeadNote: string | null
  actions: ConflictAction[]
  /** `actions` 里有 `ours` / `theirs` 时的按钮名字，否则 null。 */
  sides: SideLabels | null
}

const SIDE_LABELS: Record<string, SideLabels> = {
  merge: { ours: '用 HEAD 这边的版本', theirs: '用合并进来的版本' },
  // rebase 与 merge 相反：HEAD 是上游加上已经重放完的提交，stage 3 才是正在重放的那一个
  rebase: { ours: '用上游（HEAD）的版本', theirs: '用正在重放的提交的版本' },
  'cherry-pick': { ours: '用 HEAD 这边的版本', theirs: '用挑过来的提交的版本' },
  revert: { ours: '用 HEAD 这边的版本', theirs: '用撤销后的版本' },
}
SIDE_LABELS['cherry-pick-sequence'] = SIDE_LABELS['cherry-pick']
SIDE_LABELS['revert-sequence'] = SIDE_LABELS.revert

/**
 * 「用哪一边」按 `repo_state` 起名（第 51 条）：ours / theirs 在 rebase 里与 merge 正好相反，不能写死。
 * 没有进行中的操作（`stash apply` 撞出的冲突）时不编造另一边是谁。
 */
export function sideLabels(state: string): SideLabels {
  return SIDE_LABELS[state] ?? { ours: '用 HEAD 这边的版本', theirs: '用另一边的版本' }
}

/**
 * 取一边的结果。`needsConfirm`：后端发现工作区那一份和 HEAD 不同（`take_side_overwrite`），
 * 前端缓存的 `sameAsHead` 已经过期，要先确认再带 `overwrite` 重来。
 */
export type TakeSideResult = 'done' | 'needsConfirm'

/**
 * 取一边之前要不要确认；不用时返回 null。
 *
 * 取一边会覆盖工作区里的那一份。工作区与 HEAD 相同时，被覆盖的内容就在 HEAD 里，丢不了；
 * 不同的话（多半是手动换过文件），那一份只在工作区里，覆盖了就找不回来。
 */
export function describeTakeSide(info: ConflictInfo, side: ConflictSide, state: string): DangerConfirmModel | null {
  return info.sameAsHead ? null : takeSideOverwriteConfirm(info.path, side, state)
}

/** 覆盖与 HEAD 不同的工作区文件之前的确认框；后端报 `take_side_overwrite` 之后也用它。 */
export function takeSideOverwriteConfirm(path: string, side: ConflictSide, state: string): DangerConfirmModel {
  const label = sideLabels(state)[side]
  return {
    title: `覆盖工作区里的 ${path}？`,
    message: `工作区里的 ${path} 和 HEAD 那一版不同（可能是手动换过的文件）。`
      + `${label.replace(/^用/, '换成')}会覆盖它，并立即暂存。工作区里这一份不会保留。`,
    confirmLabel: label,
    danger: true,
    focusCancel: true,
  }
}

const NOT_TEXT_MERGED = 'git 没有逐行合并这个文件（按 .gitattributes 或 git 配置），需要手动合并'
// 只说事实：git 原样留下 HEAD 那版、和用户在工具里有意选了 HEAD 那版，应用分不清，不能说「还没合并」
const SAME_AS_HEAD = '工作区与 HEAD（你这边）完全相同：另一边的改动都没有进来'

/**
 * 冲突信息还没读到（或读取失败）时的显示：只说有冲突，不给任何操作、不显示 diff。
 * 确认不了的一律不说「可以暂存」（spec §4.1 总原则）。
 */
export const PENDING_CONFLICT_VIEW: ConflictViewModel = {
  heading: '这个文件有冲突',
  body: '正在读取冲突信息…',
  showDiff: false,
  sameAsHeadNote: null,
  actions: [],
  sides: null,
}

function isRegular(s: StageInfo | null): boolean {
  return s === null || s.mode === 0o100644 || s.mode === 0o100755
}

function structuralHeading(info: ConflictInfo): string {
  switch (info.code) {
    case 'DD': return '结构冲突（DD）：两边都删除或改名了这个文件'
    case 'AU': return '结构冲突（AU）：只有 HEAD 这边有这个路径（通常是改名冲突）'
    case 'UA': return '结构冲突（UA）：只有另一边有这个路径（通常是改名冲突）'
  }
  if (![info.base, info.ours, info.theirs].every(isRegular)) {
    return `结构冲突（${info.code}）：这个路径涉及符号链接、子模块或文件与目录互换`
  }
  return `结构冲突（${info.code}）：工作区里这个路径已经不是普通文件`
}

/** 能不能交给外部 merge 工具：只有 ① / ② / ④a / ④b（spec §4.2「入口」）。 */
export function canExternalMerge(info: ConflictInfo): boolean {
  if (info.case === 'markers' || info.case === 'noMarkers') return true
  return info.case === 'notTextMerged' && info.reason !== 'binaryContent'
}

/**
 * 冲突信息映射成右侧的提示（spec §4.1 的表）。
 *
 * 任何情况都不说「已解决」：git 的 index 仍是冲突，只有用户手动 Stage 才算解决。
 * `mergeTool` 为 null（这个文件按规则没有可用的 merge 工具）时不给合并按钮，不悄悄换工具。
 * `repoState` 只用来给「用哪一边」起名。
 */
export function conflictView(info: ConflictInfo, mergeTool: ExternalTool | null, repoState = 'normal'): ConflictViewModel {
  const view = baseView(info, repoState)
  if (!mergeTool) view.actions = view.actions.filter((a) => a !== 'openMerge')
  return view
}

function baseView(info: ConflictInfo, repoState: string): ConflictViewModel {
  const none = { body: '', showDiff: false, sameAsHeadNote: null, sides: null }
  switch (info.case) {
    case 'structural':
      return { ...none, heading: structuralHeading(info), body: '应用内暂不处理这种冲突，请在命令行里解决。', actions: [] }
    case 'deleteModify':
      return {
        ...none,
        // 不说「删除了它」：git 会把别处的改名认成这里被删除，冲突索引里分不出两者（2026-11-19
        // 使用报告问题 4，SVN 挪走的文件被读成「SVN 删了它」）
        heading: info.code === 'DU'
          ? 'HEAD 这边没有这个文件，另一边修改了它'
          : 'HEAD 这边修改了这个文件，另一边没有它',
        body: '「没有它」可能是删除了，也可能是改名到了别的路径。删除前先确认这个文件还要不要。'
          + '选择保留修改后的文件，或删除它。选择后立即暂存。',
        actions: ['keep', 'delete'],
      }
    case 'markers':
      return { ...none, heading: '这个文件有冲突', actions: ['openMerge'] }
    case 'noMarkers':
      return { ...none, heading: '未检测到冲突标记，检查后可以暂存', showDiff: true, actions: ['stage'] }
    case 'notTextMerged': {
      if (info.reason === 'binaryContent') {
        // 外部 merge 工具合不了二进制，只能整个取一边（第 51 条）；自己换好文件再 Stage 也行
        return {
          ...none,
          heading: '二进制文件冲突',
          body: '整个文件取其中一边，立即暂存；也可以自己换好文件再 Stage。',
          actions: ['ours', 'theirs', 'stage'],
          sides: sideLabels(repoState),
        }
      }
      // ④b 只描述当前配置，不说「刚才的合并调用过它」：冲突之后配置可能被改过
      const custom = info.reason === 'customDriver'
      return {
        heading: custom
          ? `这个文件配置了自动合并工具 \`${info.driver ?? ''}\`，但仍处于冲突状态，说明它没能完全合并`
          : NOT_TEXT_MERGED,
        body: custom
          ? '文件内容不能直接当作合并结果（例如 UnityYAMLMerge 会在冲突处取对方的值），需要手动合并'
          : '',
        showDiff: true,
        sameAsHeadNote: info.sameAsHead ? SAME_AS_HEAD : null,
        actions: ['openMerge', 'stage'],
        sides: null,
      }
    }
  }
}
