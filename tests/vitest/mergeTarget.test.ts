import { describe, expect, it } from 'vitest'
import { findMergeTarget } from '@/engine/mergeTarget'
import type { CommitNode, PullRequest, RefPointer } from '@/engine/types'

const c = (id: string, ...parents: string[]): CommitNode => ({
  id, parents, author: 'a', time: 0, message: id,
})
const ref = (name: string, hash: string, kind: RefPointer['kind'] = 'branch'): RefPointer => ({
  name, hash, kind, ahead: null, behind: null, goneUpstream: null,
})
const master = (hash: string) => ref('refs/heads/master', hash)
const feat = (hash: string, name = 'feat/x') => ref(`refs/heads/${name}`, hash)
const merged = (number: number, extra: Partial<PullRequest> = {}): PullRequest => ({
  number, headRefName: 'feat/x', headRefOid: 'f2', title: `PR ${number}`, isDraft: false,
  state: 'MERGED', url: '', baseRefName: 'master', mergedAt: '2026-12-01T10:00:00Z',
  mergeCommit: { oid: 'm2' }, ...extra,
})

/** squash 合并：m2 是新提交，和 f1、f2 没有父子关系。 */
const squashed = [c('m3', 'm2'), c('m2', 'm1'), c('f2', 'f1'), c('f1', 'm1'), c('m1')]
const squashedRefs = [master('m3'), feat('f2')]

describe('findMergeTarget：普通 merge，只看提交关系', () => {
  const commits = [c('m3', 'mg'), c('mg', 'm1', 'f2'), c('f2', 'f1'), c('f1', 'm1'), c('m1')]

  it('指向把分支带进主干的那个 merge 提交，而不是主干最新的提交', () => {
    expect(findMergeTarget(commits, [master('m3'), feat('f2')], [], 'f2'))
      .toEqual({ commitId: 'mg', branches: ['feat/x'], trunk: 'master', pr: null })
  })

  it('主干叫 main 时同样有效', () => {
    const refs = [ref('refs/heads/main', 'm3'), feat('f2')]
    expect(findMergeTarget(commits, refs, [], 'f2')).toMatchObject({ commitId: 'mg', trunk: 'main' })
  })

  it('本地主干还没 pull，合并提交只在 origin/master 上也认得出', () => {
    const refs = [master('m1'), ref('refs/remotes/origin/master', 'm3', 'remote'), feat('f2')]
    expect(findMergeTarget(commits, refs, [], 'f2')?.commitId).toBe('mg')
  })

  it('只剩远程分支时也认，名字带远程前缀', () => {
    const refs = [master('m3'), ref('refs/remotes/origin/feat/x', 'f2', 'remote')]
    expect(findMergeTarget(commits, refs, [], 'f2')).toMatchObject({ commitId: 'mg', branches: ['origin/feat/x'] })
  })

  it('先合进别的分支、再随它进主干：指向主干上的那个提交', () => {
    const viaDev = [c('mg', 'm1', 'd2'), c('d2', 'd1', 'f1'), c('f1', 'm1'), c('d1', 'm1'), c('m1')]
    expect(findMergeTarget(viaDev, [master('mg'), feat('f1')], [], 'f1')?.commitId).toBe('mg')
  })
})

describe('findMergeTarget：squash 合并，靠 PR 的 mergeCommit', () => {
  it('分支头就是合并时的 head', () => {
    expect(findMergeTarget(squashed, squashedRefs, [merged(7)], 'f2'))
      .toEqual({ commitId: 'm2', branches: ['feat/x'], trunk: 'master', pr: 7 })
  })

  it('本地落后于合并点（内容全在 PR 里）也算已合并', () => {
    const pr = merged(7, { headRefOid: 'elsewhere', localRelation: { tip: 'f2', ahead: 0, behind: 1 } })
    expect(findMergeTarget(squashed, squashedRefs, [pr], 'f2')?.commitId).toBe('m2')
  })

  it('合并后分支上又有新提交：没全部合并，不高亮', () => {
    const pr = merged(7, { headRefOid: 'f1', localRelation: { tip: 'f2', ahead: 1, behind: 0 } })
    expect(findMergeTarget(squashed, squashedRefs, [pr], 'f2')).toBeNull()
  })

  it('领先落后是对着旧 tip 算的，不采信', () => {
    const pr = merged(7, { headRefOid: 'x', localRelation: { tip: 'old', ahead: 0, behind: 1 } })
    expect(findMergeTarget(squashed, squashedRefs, [pr], 'f2')).toBeNull()
  })

  it('没有 PR、PR 还开着、缺 mergeCommit：都不高亮', () => {
    expect(findMergeTarget(squashed, squashedRefs, [], 'f2')).toBeNull()
    expect(findMergeTarget(squashed, squashedRefs, [merged(7, { state: 'OPEN' })], 'f2')).toBeNull()
    expect(findMergeTarget(squashed, squashedRefs, [merged(7, { mergeCommit: null })], 'f2')).toBeNull()
    expect(findMergeTarget(squashed, squashedRefs, [merged(7, { mergeCommit: undefined })], 'f2')).toBeNull()
  })

  it('合并提交还没 fetch 到本地：不高亮', () => {
    expect(findMergeTarget(squashed, squashedRefs, [merged(7, { mergeCommit: { oid: 'zz' } })], 'f2')).toBeNull()
  })
})

describe('findMergeTarget：叠加 PR', () => {
  // f2 squash 成 p2 进了父分支，父分支再 squash 成 m2 进主干
  const commits = [
    c('m2', 'm1'), c('p2', 'p1'), c('f2', 'f1'), c('f1', 'p1'), c('p1', 'm1'), c('m1'),
  ]
  const refs = [master('m2'), feat('f2')]
  const child = merged(8, { baseRefName: 'parent', mergeCommit: { oid: 'p2' }, mergedAt: '2026-12-01T10:00:00Z' })
  const parent = (mergedAt: string) =>
    merged(7, { headRefName: 'parent', headRefOid: 'p2', mergeCommit: { oid: 'm2' }, mergedAt })

  it('父 PR 之后合进主干：指向父 PR 的合并提交', () => {
    expect(findMergeTarget(commits, refs, [child, parent('2026-12-01T11:00:00Z')], 'f2'))
      .toMatchObject({ commitId: 'm2', pr: 7 })
  })

  it('父 PR 更早就合并了：改动没进主干，不高亮', () => {
    expect(findMergeTarget(commits, refs, [child, parent('2026-12-01T09:00:00Z')], 'f2')).toBeNull()
  })

  it('base 互相指向的坏数据不会死循环', () => {
    const a = merged(1, { headRefName: 'feat/x', baseRefName: 'b', mergeCommit: { oid: 'zz' } })
    const b = merged(2, { headRefName: 'b', baseRefName: 'feat/x', mergeCommit: { oid: 'zz' }, headRefOid: 'q' })
    expect(findMergeTarget(commits, refs, [a, b], 'f2')).toBeNull()
  })

  it('PR 合进 develop，develop 再普通 merge 进主干：指向主干上的 merge 提交', () => {
    const dev = [c('mg', 'm1', 'd2'), c('d2', 'd1'), c('d1', 'm1'), c('f2', 'm1'), c('m1')]
    const pr = merged(9, { baseRefName: 'develop', mergeCommit: { oid: 'd2' } })
    expect(findMergeTarget(dev, [master('mg'), feat('f2')], [pr], 'f2'))
      .toMatchObject({ commitId: 'mg', pr: 9 })
  })
})

describe('findMergeTarget：不该高亮的情形', () => {
  it('没选中、选中的不在图上', () => {
    expect(findMergeTarget(squashed, squashedRefs, [merged(7)], null)).toBeNull()
    expect(findMergeTarget(squashed, squashedRefs, [merged(7)], 'nope')).toBeNull()
    expect(findMergeTarget([], [], [], 'f2')).toBeNull()
  })

  it('选中的不是分支头（分支中间的提交、只挂着 tag）', () => {
    expect(findMergeTarget(squashed, squashedRefs, [merged(7)], 'f1')).toBeNull()
    const tagged = [master('m3'), ref('refs/tags/v1', 'f2', 'tag')]
    expect(findMergeTarget(squashed, tagged, [merged(7)], 'f2')).toBeNull()
  })

  it('主干自己、刚从主干切出来的分支、快进合并：分支头就在主干上，没有另外的合并提交', () => {
    expect(findMergeTarget(squashed, squashedRefs, [], 'm3')).toBeNull()
    expect(findMergeTarget(squashed, [master('m3'), feat('m1')], [], 'm1')).toBeNull()
  })

  it('没有 master / main', () => {
    expect(findMergeTarget(squashed, [ref('refs/heads/dev', 'm3'), feat('f2')], [merged(7)], 'f2')).toBeNull()
  })
})

describe('findMergeTarget：有好几个候选时取主干上最早的', () => {
  it('develop 先后两次合进主干：指向第一次，不受 PR 返回顺序影响', () => {
    const commits = [c('m9', 'm2'), c('m2', 'm1'), c('d1', 'm1'), c('f2', 'm1'), c('m1')]
    const child = merged(5, { baseRefName: 'develop', mergeCommit: { oid: 'd1' }, mergedAt: '2026-12-01T10:00:00Z' })
    const dev = (number: number, oid: string, mergedAt: string) =>
      merged(number, { headRefName: 'develop', headRefOid: 'd1', mergeCommit: { oid }, mergedAt })
    const first = dev(10, 'm2', '2026-12-02T10:00:00Z')
    const second = dev(20, 'm9', '2026-12-09T10:00:00Z')
    const refs = [master('m9'), feat('f2')]
    for (const prs of [[second, first, child], [first, second, child]]) {
      expect(findMergeTarget(commits, refs, prs, 'f2')).toMatchObject({ commitId: 'm2', pr: 10 })
    }
  })

  it('squash 合并后，骑在它上面的另一条分支又普通 merge 进来：仍指向自己的 squash 提交', () => {
    const commits = [c('m5', 'm2', 'g1'), c('g1', 'f2'), c('m2', 'm1'), c('f2', 'm1'), c('m1')]
    const refs = [master('m5'), feat('f2')]
    expect(findMergeTarget(commits, refs, [merged(7)], 'f2')).toMatchObject({ commitId: 'm2', pr: 7 })
  })

  it('普通 merge 的 PR：两条路指向同一个提交，带上 PR 编号', () => {
    const commits = [c('mg', 'm1', 'f2'), c('f2', 'm1'), c('m1')]
    const pr = merged(7, { mergeCommit: { oid: 'mg' } })
    expect(findMergeTarget(commits, [master('mg'), feat('f2')], [pr], 'f2')).toMatchObject({ commitId: 'mg', pr: 7 })
  })
})
