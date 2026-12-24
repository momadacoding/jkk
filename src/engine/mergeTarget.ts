import type { CommitNode, PullRequest, RefPointer } from './types'
import { groupPullRequestsByHead } from './prs'

/** 选中的分支头是由主干上的哪个提交合进来的。 */
export interface MergeTarget {
  /** 主干上的那个提交，一定在图里。 */
  commitId: string
  /** 选中提交上的分支短名，同一提交可能挂着好几个。 */
  branches: string[]
  /** 合进的主干，`master` 或 `main`。 */
  trunk: string
  /** 靠哪个 PR 认出来的；光看提交关系就够时为 null。 */
  pr: number | null
}

/** 本地与远程主干都要看：在 GitHub 上合完、本地还没 pull 时，合并提交只在 origin 上。 */
const TRUNK_REF = /^refs\/(?:heads|remotes\/origin)\/(master|main)$/

const shortName = (ref: RefPointer) => ref.name.replace(/^refs\/(?:heads|remotes)\//, '')

/** 主干第一父链上的提交 → 主干名。 */
function trunkCommits(byId: Map<string, CommitNode>, refs: RefPointer[]): Map<string, string> {
  const trunk = new Map<string, string>()
  for (const ref of refs) {
    const name = TRUNK_REF.exec(ref.name)?.[1]
    if (!name) continue
    let cur: string | undefined = ref.hash
    while (cur && byId.has(cur) && !trunk.has(cur)) {
      trunk.set(cur, name)
      cur = byId.get(cur)!.parents[0]
    }
  }
  return trunk
}

/**
 * 主干上最早包含 `id` 的提交；没进主干时为 null。
 *
 * 提交按「子在父前」排列，所以从 `id` 往上扫，第一个落在主干上的后代就是带它进来的那个。
 */
function firstTrunkCommitContaining(
  commits: CommitNode[],
  trunk: Map<string, string>,
  id: string,
): string | null {
  const start = commits.findIndex((c) => c.id === id)
  if (start < 0) return null
  if (trunk.has(id)) return id
  const containing = new Set([id])
  for (let i = start - 1; i >= 0; i--) {
    const c = commits[i]
    if (!c.parents.some((p) => containing.has(p))) continue
    if (trunk.has(c.id)) return c.id
    containing.add(c.id)
  }
  return null
}

/** 这个提交的内容是否全在 PR 里：就是合并时的 head，或本地落后于它。 */
function fullyMergedBy(pr: PullRequest, tip: string): boolean {
  if (pr.state !== 'MERGED') return false
  if (pr.headRefOid && pr.headRefOid.toLowerCase() === tip.toLowerCase()) return true
  // 领先落后是读 PR 列表那一刻算的，分支动过就不能再用（同 prs.ts 的 variantOf）
  const rel = pr.localRelation
  return !!rel && rel.tip.toLowerCase() === tip.toLowerCase() && rel.ahead === 0
}

/**
 * 选中的提交是分支头、且这条分支已经合进 master / main 时，给出主干上对应的那个提交。
 *
 * 两条路都查，取主干上最早的那个。提交关系管普通 merge，不需要 GitHub；squash / rebase 合并产生的是全新的提交，
 * 和分支没有父子关系，只能靠 PR 的 `mergeCommit`。叠 PR 先合进父分支，要顺着父 PR 找到主干。
 *
 * 分支头本来就在主干上（刚切出来、快进合并）时返回 null：没有另外的合并提交可指。
 * 合并后又有新提交的分支也返回 null：标出来会让人以为整条分支都进去了。
 * 没有 PR 记录的 squash 合并（非 GitHub 仓库、超出读取的 100 条）认不出来。
 */
export function findMergeTarget(
  commits: CommitNode[],
  refs: RefPointer[],
  prs: PullRequest[],
  selectedId: string | null,
): MergeTarget | null {
  if (!selectedId) return null
  const branches = refs
    .filter((r) => r.hash === selectedId && (r.kind === 'branch' || r.kind === 'remote'))
    .map(shortName)
  if (branches.length === 0) return null

  const byId = new Map(commits.map((c) => [c.id, c]))
  if (!byId.has(selectedId)) return null
  const trunk = trunkCommits(byId, refs)
  if (trunk.size === 0 || trunk.has(selectedId)) return null

  const target = (commitId: string, pr: number | null): MergeTarget => ({
    commitId, branches, trunk: trunk.get(commitId)!, pr,
  })

  // 候选可能不止一个：develop 先后几次合进主干，或 squash 之后骑在它上面的分支又普通 merge
  // 进来。真正带它进主干的是最早的那个，即行号最大的；同一行时留后来的，好带上 PR 编号
  const rowOf = new Map(commits.map((c, i) => [c.id, i]))
  const earlier = (a: MergeTarget | null, b: MergeTarget | null): MergeTarget | null => {
    if (!a || !b) return a ?? b
    return rowOf.get(b.commitId)! >= rowOf.get(a.commitId)! ? b : a
  }

  const direct = firstTrunkCommitContaining(commits, trunk, selectedId)
  let best = direct ? target(direct, null) : null

  const byHead = groupPullRequestsByHead(prs)
  const seen = new Set<number>()
  const follow = (pr: PullRequest): MergeTarget | null => {
    if (seen.has(pr.number)) return null
    seen.add(pr.number)
    const oid = pr.mergeCommit?.oid
    const landed = oid ? firstTrunkCommitContaining(commits, trunk, oid) : null
    if (landed) return target(landed, pr.number)
    // 父 PR 要在它之后合并，才带得走它的改动；时间缺失或分不出先后就不猜
    const mine = Date.parse(pr.mergedAt ?? '')
    let found: MergeTarget | null = null
    for (const parent of byHead.get(pr.baseRefName ?? '') ?? []) {
      if (parent.state !== 'MERGED' || !(Date.parse(parent.mergedAt ?? '') > mine)) continue
      found = earlier(found, follow(parent))
    }
    return found
  }
  for (const pr of prs) {
    if (fullyMergedBy(pr, selectedId)) best = earlier(best, follow(pr))
  }
  return best
}

/** 合并点标记与跳转按钮的悬停说明。 */
export function mergeTargetTooltip(t: MergeTarget): string {
  const via = t.pr === null ? '' : `（PR #${t.pr}）`
  return `${t.branches.join('、')} 在这个提交合进了 ${t.trunk}${via}`
}
