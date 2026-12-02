import type { RefPointer, Worktree } from './types'

/**
 * 侧边栏里分支与 worktree 的联动高亮：单击一边时，另一边检出着它的那一行也选中。
 *
 * 后端（`engine/worktree.rs`）把游离 HEAD 的 worktree 的 `branch` 写成字面量 `detached`，
 * 和一条真叫 `detached` 的分支同名。所以碰到这个名字时再比一次提交，否则不联动。
 * 两者恰好停在同一个提交上时仍会联动：前端分不出来，要后端另给一个游离标记才行。
 *
 * 选中状态只有一行：同一分支被 `git worktree add --force` 检出到多个 worktree 时，只亮第一个。
 */
const DETACHED = 'detached'

/** 本地分支 `name` 对应的 ref；远程分支、tag 一律不算。 */
function localBranch(refs: RefPointer[], name: string): RefPointer | undefined {
  return refs.find((r) => r.kind === 'branch' && r.name === `refs/heads/${name}`)
}

/**
 * 单击分支后要一并高亮的 worktree：检出着这条本地分支的那个。
 *
 * 只按分支名配，不比 HEAD：worktree 列表和 refs 分开刷新，别的 worktree 里刚提交过时
 * 两边的提交会短暂对不上。远程分支（`origin/x`）不是本地分支，不联动。
 */
export function worktreeOfBranch(
  worktrees: Worktree[],
  refs: RefPointer[],
  name: string,
  hash: string,
): Worktree | null {
  if (!localBranch(refs, name)) return null
  return worktrees.find((w) =>
    w.branch === name && (name !== DETACHED || w.head === hash),
  ) ?? null
}

/** 单击 worktree 后要一并高亮的本地分支名；游离 HEAD 或分支已不在时为 null。 */
export function branchOfWorktree(refs: RefPointer[], worktree: Worktree): string | null {
  if (!worktree.branch) return null
  const ref = localBranch(refs, worktree.branch)
  if (!ref) return null
  if (worktree.branch === DETACHED && ref.hash !== worktree.head) return null
  return worktree.branch
}
