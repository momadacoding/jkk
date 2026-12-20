import { describe, expect, it } from 'vitest'
import {
  buildGroups,
  commitBlockedReason,
  defaultMessage,
  describeBlocker,
  describeOutcome,
  needsRetry,
  expectFromPreview,
  groupLabel,
  parseGroup,
  stripGroup,
  UNGROUPED,
  type Blocker,
  type GroupCandidate,
  type GroupCommitPreview,
} from '@/engine/svnGroupCommit'

const c = (oid: string, summary: string, extra: Partial<GroupCandidate> = {}): GroupCandidate => ({
  oid: oid.padEnd(40, '0'),
  summary,
  localOnly: false,
  merge: false,
  ...extra,
})

describe('parseGroup', () => {
  it.each([
    ['[featureA] 加入口按钮', 'featureA'],
    ['  [ featureA ]加入口按钮', 'featureA'],
    ['[featureA]', 'featureA'],
    // 组名到第一个 `]` 为止
    ['[a]b] x', 'a'],
    ['[]x', UNGROUPED],
    ['[  ] x', UNGROUPED],
    ['加入口按钮', UNGROUPED],
    ['加入口 [featureA] 按钮', UNGROUPED],
    ['', UNGROUPED],
  ])('%j → %j', (summary, group) => {
    expect(parseGroup(summary)).toBe(group)
  })
})

describe('stripGroup', () => {
  it('去掉前缀与它后面的空白', () => {
    expect(stripGroup('[featureA]  加入口按钮')).toBe('加入口按钮')
  })
  it('只有前缀时是空串', () => {
    expect(stripGroup('[featureA]')).toBe('')
  })
  it('空组名不算前缀，原样保留', () => {
    expect(stripGroup('[] x')).toBe('[] x')
  })
})

describe('buildGroups', () => {
  it('空输入没有组', () => {
    expect(buildGroups([])).toEqual([])
  })

  it('有名字的组按最近一个提交倒序，未分组排最后', () => {
    const groups = buildGroups([
      c('1', '[featureA] a1'),
      c('2', '没有前缀'),
      c('3', '[featureB] b1'),
      c('4', '[featureA] a2'),
      c('5', '又一个没有前缀'),
    ])
    expect(groups.map((g) => g.name)).toEqual(['featureA', 'featureB', UNGROUPED])
    expect(groups[0].commits.map((x) => x.summary)).toEqual(['[featureA] a1', '[featureA] a2'])
  })

  it('仅本地、merge 只显示不参与；只有它们的组不列', () => {
    const groups = buildGroups([
      c('1', '[featureA] a1'),
      c('2', '[featureA] 本地配置', { localOnly: true }),
      c('3', '[featureA] Merge', { merge: true }),
      c('4', '[featureB] 本地', { localOnly: true }),
    ])
    expect(groups.map((g) => g.name)).toEqual(['featureA'])
    expect(groups[0].commits).toHaveLength(1)
    expect(groups[0].localOnly).toHaveLength(1)
    expect(groups[0].merges).toHaveLength(1)
  })

  it('同名组：前缀里多余的空白不会拆成两组', () => {
    expect(buildGroups([c('1', '[featureA] x'), c('2', '[ featureA ] y')])).toHaveLength(1)
  })
})

describe('defaultMessage', () => {
  it('一个提交：它的首行原文', () => {
    expect(defaultMessage('featureA', [c('1', '[featureA] 加入口按钮')])).toBe('[featureA] 加入口按钮')
  })

  it('多个提交：首行组名，下面每个提交一行，去掉前缀', () => {
    expect(
      defaultMessage('featureA', [c('1', '[featureA] 加入口按钮'), c('2', '[featureA] 入口按钮文案')]),
    ).toBe('[featureA]\n- 加入口按钮\n- 入口按钮文案')
  })

  it('摘要为空的提交写短 hash，不留一行空的 `- `', () => {
    expect(defaultMessage('featureA', [c('1a2b3c4', '[featureA]'), c('5d6e7f8', '[featureA] x')])).toBe(
      '[featureA]\n- 1a2b3c4\n- x',
    )
    expect(defaultMessage('featureA', [c('1a2b3c4', '  ')])).toBe('1a2b3c4')
  })

  it('未分组的多个提交：没有组名那一行', () => {
    expect(defaultMessage(UNGROUPED, [c('1', 'a'), c('2', 'b')])).toBe('- a\n- b')
  })

  it('没有提交时是空串', () => {
    expect(defaultMessage('featureA', [])).toBe('')
  })
})

describe('groupLabel', () => {
  it('未分组显示成「未分组」', () => {
    expect(groupLabel(UNGROUPED)).toBe('未分组')
    expect(groupLabel('featureA')).toBe('featureA')
  })
})

describe('describeBlocker', () => {
  const all: Blocker[] = [
    { kind: 'textConflict', commit: '1a2b3c4'.padEnd(40, '0'), files: ['Code/main.lua'] },
    { kind: 'noChanges' },
    { kind: 'unsupported', files: ['Code/A.lua'] },
    { kind: 'outsideWhitelist', files: ['Code/B.lua'] },
    { kind: 'dirty', files: ['Code/C.lua'] },
    { kind: 'baselineBehind', files: ['Code/D.lua'] },
    { kind: 'stale', files: ['Code/E.lua'] },
    { kind: 'eolRuleMissing' },
  ]

  it.each(all)('$kind 有一句说明，文件原样带出', (b) => {
    const v = describeBlocker(b)
    expect(v.text.length).toBeGreaterThan(10)
    expect(v.files).toEqual('files' in b ? b.files : [])
  })

  it('只有基线落后给「先跟进」', () => {
    expect(all.filter((b) => describeBlocker(b).action === 'follow').map((b) => b.kind)).toEqual([
      'baselineBehind',
    ])
  })

  it('文本冲突点名短 hash', () => {
    expect(describeBlocker(all[0]).text).toContain('1a2b3c4')
  })
})

describe('commitBlockedReason / expectFromPreview', () => {
  const preview: GroupCommitPreview = {
    baselineOid: 'b'.repeat(40),
    head: 'h'.repeat(40),
    branch: 'master',
    targetTree: 't'.repeat(40),
    files: [
      { path: 'Code/main.lua', status: 'M', headBlob: 'x', targetBlob: 'y' },
      { path: 'Code/A.lua', status: 'A', headBlob: 'x2', targetBlob: 'y2' },
    ],
    blockers: [],
  }

  it('能提交时没有原因', () => {
    expect(commitBlockedReason(preview, 1, 'x')).toBeNull()
  })

  it.each([
    ['没选提交', null, 0, 'x', '至少选一个提交'],
    ['预检没回来', null, 1, 'x', '正在检查…'],
    ['有阻断', { ...preview, blockers: [{ kind: 'noChanges' }] }, 1, 'x', '先处理「检查」里的问题'],
    ['没有 T', { ...preview, targetTree: null }, 1, 'x', '没有要提交的文件'],
    ['没有文件', { ...preview, files: [] }, 1, 'x', '没有要提交的文件'],
    ['说明只有空白', preview, 1, '  \n', '写一句提交说明'],
  ] as const)('%s', (_name, p, n, message, reason) => {
    expect(commitBlockedReason(p as GroupCommitPreview | null, n, message)).toBe(reason)
  })

  it('expect 与预检逐项对应，文件按预检的顺序', () => {
    expect(expectFromPreview(['c1', 'c2'], preview, 'msg')).toEqual({
      commits: ['c1', 'c2'],
      head: preview.head,
      baselineOid: preview.baselineOid,
      targetTree: preview.targetTree,
      files: ['Code/main.lua', 'Code/A.lua'],
      message: 'msg',
    })
  })
})

describe('describeOutcome', () => {
  it('提交了：标题是 revision', () => {
    expect(describeOutcome({ kind: 'committed', rev: 1251, files: ['a'], notRestored: [] }).title).toBe(
      '已提交 r1251',
    )
  })

  it('被拒：说磁盘已恢复，带 SVN 原话', () => {
    const v = describeOutcome({ kind: 'rejected', message: 'E165001: hook 拒绝', notRestored: [] })
    expect(v.title).toBe('SVN 拒绝了这次提交')
    expect(v.detail).toMatch(/磁盘已恢复原样/)
    expect(v.svnMessage).toBe('E165001: hook 拒绝')
  })

  const stuck = { path: 'Code/main.lua', headBlob: 'h', reason: '写不回去', retry: true }
  const changed = { path: 'Code/A.lua', headBlob: 'h', reason: '被改过', retry: false }

  it('needsRetry：只看 retry，被改过的不算', () => {
    expect(needsRetry({ kind: 'committed', rev: 1, files: [], notRestored: [changed] })).toBe(false)
    expect(needsRetry({ kind: 'committed', rev: 1, files: [], notRestored: [changed, stuck] })).toBe(true)
  })

  it('提交了但有写不回去的文件：不说「接着会跟进」，指向「恢复」', () => {
    const v = describeOutcome({ kind: 'committed', rev: 1251, files: ['a'], notRestored: [stuck] })
    expect(v.title).toBe('已提交 r1251')
    expect(v.tone).toBe('warn')
    expect(v.detail).toMatch(/「恢复」/)
    expect(v.detail).not.toMatch(/接着会跟进/)
  })

  it('被拒但有写不回去的文件：不说磁盘已恢复原样', () => {
    const v = describeOutcome({ kind: 'rejected', message: 'E165001', notRestored: [stuck] })
    expect(v.detail).not.toMatch(/磁盘已恢复原样/)
    expect(v.detail).toMatch(/「恢复」/)
  })

  it('拿不准且有写不回去的文件：不说磁盘已恢复原样', () => {
    const v = describeOutcome({ kind: 'unknown', message: 'E170013', notRestored: [stuck] })
    expect(v.detail).not.toMatch(/磁盘已恢复原样/)
    expect(v.detail).toMatch(/没能写回/)
  })

  it('工作副本还锁着：不说磁盘已恢复，说清楚什么都没动、等一会儿再「恢复」', () => {
    const v = describeOutcome({ kind: 'waiting', rev: null, notRestored: [] })
    expect(v.title).toBe('工作副本还锁着，先没动磁盘')
    expect(v.tone).toBe('warn')
    expect(v.detail).not.toMatch(/磁盘已恢复原样/)
    expect(v.detail).toMatch(/什么都没动/)
    expect(v.detail).toMatch(/「恢复」/)
    expect(v.detail).toMatch(/别的组的改动/)
  })

  it('工作副本还锁着、但服务器上已有这次提交：标题给出 revision', () => {
    const v = describeOutcome({ kind: 'waiting', rev: 1251, notRestored: [] })
    expect(v.title).toBe('已提交 r1251，但工作副本还锁着')
    expect(v.detail).toMatch(/换回去/)
  })

  it('拿不准：指向横幅上的「恢复」', () => {
    const v = describeOutcome({ kind: 'unknown', message: 'E170013', notRestored: [] })
    expect(v.title).toBe('拿不准这次提交有没有到服务器')
    expect(v.detail).toMatch(/「恢复」/)
  })
})
