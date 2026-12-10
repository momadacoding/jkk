import type { CommitNode } from './types'
import { WORKDIR_ID } from './owners'

export { WORKDIR_ID }

/**
 * 在提交列表最前面插入工作区伪行。
 *
 * 它是个合成提交，第一父指向 HEAD，于是布局时天然落在 HEAD 那条提交的
 * 正上方；`computeLayout` 会把它排除在归属与装箱之外，只让它继承父的车道。
 * 空仓库或游离状态取不到 HEAD 时不插，图上就没有这一行。
 */
/**
 * worktree 的 HEAD 还没有提交。`git worktree list --porcelain` 对 unborn HEAD 给 40 个 0
 * （`src-tauri/tests/unborn_head.rs` 实测），`open_repo` 给空串，两种都认。
 */
export function isUnbornHead(oid: string): boolean {
  return /^0*$/.test(oid)
}

/** 空仓库的提示。第一句先说现状，第二句说怎么做。 */
export const UNBORN_GRAPH_HINT = '还没有提交。到左侧 Local Changes 暂存文件并提交，图上就会出现第一个提交。'

/**
 * 提交图的空态提示：HEAD 还没有提交（`git init` 之后）且图上一条提交都没有时返回提示，否则 null。
 *
 * 只看「图为空」不够：打开仓库时图在 HEAD 之后才读回来，中间那一下图也是空的，正常仓库会闪一下
 * 这句话。后端只在 HEAD 确实 unborn 时给空 `headHash`（`engine/repo.rs`），所以拿它当前提。
 * orphan 分支 HEAD 也是空的，但图上有别的分支，不提示。
 */
export function unbornGraphHint(s: {
  path: string | null
  loading: boolean
  headHash: string
  commitCount: number
}): string | null {
  if (!s.path || s.loading || s.headHash !== '' || s.commitCount > 0) return null
  return UNBORN_GRAPH_HINT
}

export function withWorkdirRow(commits: CommitNode[], headHash: string | null): CommitNode[] {
  if (!headHash) return commits
  return [
    { id: WORKDIR_ID, parents: [headHash], author: '', time: 0, message: '' },
    ...commits,
  ]
}
