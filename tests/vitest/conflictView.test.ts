import { describe, expect, it } from 'vitest'
import {
  canExternalMerge,
  conflictView,
  describeTakeSide,
  PENDING_CONFLICT_VIEW,
  sideLabels,
  takeSideOverwriteConfirm,
} from '@/engine/conflictView'
import type { ExternalTool } from '@/engine/externalTools'
import type { ConflictInfo } from '@/engine/types'

const stage = { oid: 'a'.repeat(40), mode: 0o100644 }

function info(over: Partial<ConflictInfo>): ConflictInfo {
  return {
    path: 'a.txt',
    code: 'UU',
    base: stage,
    ours: stage,
    theirs: stage,
    case: 'markers',
    reason: null,
    driver: null,
    sameAsHead: false,
    ...over,
  }
}

const bc: ExternalTool = {
  id: 'bc',
  label: 'Beyond Compare',
  program: 'BComp.exe',
  mergeArgs: ['$LOCAL', '$REMOTE', '$BASE', '$MERGED'],
}

const ALL_CASES: ConflictInfo[] = [
  info({ case: 'markers' }),
  info({ case: 'noMarkers' }),
  info({ case: 'notTextMerged', reason: 'binaryAttr' }),
  info({ case: 'notTextMerged', reason: 'customDriver', driver: 'unityyamlmerge' }),
  info({ case: 'notTextMerged', reason: 'mergeDefault' }),
  info({ case: 'notTextMerged', reason: 'lfs' }),
  info({ case: 'notTextMerged', reason: 'binaryContent' }),
  info({ case: 'deleteModify', code: 'DU', ours: null }),
  info({ case: 'deleteModify', code: 'UD', theirs: null }),
  info({ case: 'structural', code: 'AU', base: null, theirs: null }),
  info({ case: 'structural', code: 'UU', ours: { oid: stage.oid, mode: 0o120000 } }),
]

describe('conflictView', () => {
  it('① 有冲突标记：只给合并按钮，不显示 diff', () => {
    const v = conflictView(info({ case: 'markers' }), bc)
    expect(v.heading).toBe('这个文件有冲突')
    expect(v.showDiff).toBe(false)
    expect(v.actions).toEqual(['openMerge'])
  })

  it('② 没有冲突标记：可以暂存，显示 HEAD 对比工作区的 diff', () => {
    const v = conflictView(info({ case: 'noMarkers' }), bc)
    expect(v.heading).toBe('未检测到冲突标记，检查后可以暂存')
    expect(v.showDiff).toBe(true)
    expect(v.actions).toEqual(['stage'])
  })

  it('④a binary 属性：需要手动合并，合并和 Stage 都给', () => {
    const v = conflictView(info({ case: 'notTextMerged', reason: 'binaryAttr' }), bc)
    expect(v.heading).toBe('git 没有逐行合并这个文件（按 .gitattributes 或 git 配置），需要手动合并')
    expect(v.actions).toEqual(['openMerge', 'stage'])
    expect(v.showDiff).toBe(true)
    expect(v.sameAsHeadNote).toBeNull()
  })

  // 只说事实，不说「还没合并」：用户在工具里有意选了 HEAD 那版时也是这个状态，应用分不清
  it('④a 工作区与 HEAD 相同时提示另一边的改动没有进来', () => {
    const v = conflictView(info({ case: 'notTextMerged', reason: 'binaryAttr', sameAsHead: true }), bc)
    expect(v.sameAsHeadNote).toBe('工作区与 HEAD（你这边）完全相同：另一边的改动都没有进来')
  })

  it('④a 的其他来源（merge.default、LFS）用同一句文案', () => {
    for (const reason of ['mergeDefault', 'lfs'] as const) {
      const v = conflictView(info({ case: 'notTextMerged', reason }), bc)
      expect(v.heading).toBe('git 没有逐行合并这个文件（按 .gitattributes 或 git 配置），需要手动合并')
      expect(v.actions).toEqual(['openMerge', 'stage'])
    }
  })

  it('④b 自定义 driver：写明 driver 名字，说明内容不能直接当结果', () => {
    const v = conflictView(
      info({ case: 'notTextMerged', reason: 'customDriver', driver: 'unityyamlmerge' }),
      bc,
    )
    expect(v.heading).toContain('这个文件配置了自动合并工具 `unityyamlmerge`，但仍处于冲突状态')
    expect(v.body).toContain('UnityYAMLMerge 会在冲突处取对方的值')
    expect(v.actions).toEqual(['openMerge', 'stage'])
    expect(v.showDiff).toBe(true)
  })

  it('④c 二进制：没有外部 merge 入口，不显示 diff；可以整个取一边（第 51 条）', () => {
    const v = conflictView(info({ case: 'notTextMerged', reason: 'binaryContent' }), bc)
    expect(v.heading).toBe('二进制文件冲突')
    expect(v.actions).toEqual(['ours', 'theirs', 'stage'])
    expect(v.showDiff).toBe(false)
    expect(v.sides).toEqual(sideLabels('normal'))
  })

  it('取一边的按钮名字按 repo_state 起：rebase 里 ours 是上游', () => {
    const v = conflictView(info({ case: 'notTextMerged', reason: 'binaryContent' }), bc, 'rebase')
    expect(v.sides).toEqual(sideLabels('rebase'))
  })

  it('只有 ④c 给取一边：文本冲突交给外部 merge 工具（2026-10-17 范围调整）', () => {
    for (const i of ALL_CASES.filter((c) => c.reason !== 'binaryContent')) {
      const v = conflictView(i, bc, 'merge')
      expect(v.actions).not.toContain('ours')
      expect(v.actions).not.toContain('theirs')
      expect(v.sides).toBeNull()
    }
  })

  it('③ 一边删一边改：保留 / 删除', () => {
    const du = conflictView(info({ case: 'deleteModify', code: 'DU', ours: null }), bc)
    expect(du.actions).toEqual(['keep', 'delete'])
    expect(du.heading).toBe('HEAD 这边没有这个文件，另一边修改了它')
    const ud = conflictView(info({ case: 'deleteModify', code: 'UD', theirs: null }), bc)
    expect(ud.heading).toBe('HEAD 这边修改了这个文件，另一边没有它')
  })

  it('③ 不把「没有它」说成「删除了它」：git 会把别处的改名认成这里被删除', () => {
    // 2026-11-19 使用报告问题 4：SVN 挪走的文件被报成「另一边删除了它」，用户读成 SVN 删了文件。
    // 冲突索引里只有这个路径的几个阶段，分不出删除与改名，只能如实说「没有」并提醒先确认
    for (const code of ['DU', 'UD']) {
      const v = conflictView(info({ case: 'deleteModify', code }), bc)
      expect(v.heading).not.toContain('删除了')
      expect(v.body).toContain('改名')
      expect(v.body).toContain('删除前')
    }
  })

  it('⑤ 结构冲突：没有任何操作', () => {
    for (const i of ALL_CASES.filter((c) => c.case === 'structural')) {
      const v = conflictView(i, bc)
      expect(v.actions).toEqual([])
      expect(v.showDiff).toBe(false)
    }
    expect(conflictView(info({ case: 'structural', code: 'AU', base: null, theirs: null }), bc).heading)
      .toContain('AU')
    expect(conflictView(info({ case: 'structural', ours: { oid: stage.oid, mode: 0o120000 } }), bc).heading)
      .toContain('符号链接')
  })

  it('没有可用的 merge 工具时去掉合并按钮', () => {
    for (const i of ALL_CASES) {
      expect(conflictView(i, null).actions).not.toContain('openMerge')
    }
  })

  it('任何情况都不说「已解决」', () => {
    for (const i of [...ALL_CASES, info({ case: 'notTextMerged', reason: 'binaryAttr', sameAsHead: true })]) {
      const v = conflictView(i, bc)
      expect(v.heading).not.toContain('已解决')
      expect(v.body).not.toContain('已解决')
    }
    expect(PENDING_CONFLICT_VIEW.heading).not.toContain('已解决')
  })

  it('冲突信息还没读到时：不给任何操作，也不显示 diff', () => {
    expect(PENDING_CONFLICT_VIEW.actions).toEqual([])
    expect(PENDING_CONFLICT_VIEW.showDiff).toBe(false)
  })
})

describe('sideLabels（第 51 条）', () => {
  it('merge：HEAD 这边 / 合并进来的', () => {
    expect(sideLabels('merge')).toEqual({ ours: '用 HEAD 这边的版本', theirs: '用合并进来的版本' })
  })

  it('rebase 与 merge 相反：ours 是上游，theirs 是正在重放的提交', () => {
    const s = sideLabels('rebase')
    expect(s.ours).toContain('上游')
    expect(s.theirs).toContain('正在重放')
  })

  it('cherry-pick / revert，一次处理多个时同名', () => {
    expect(sideLabels('cherry-pick').theirs).toBe('用挑过来的提交的版本')
    expect(sideLabels('cherry-pick-sequence')).toEqual(sideLabels('cherry-pick'))
    expect(sideLabels('revert').theirs).toBe('用撤销后的版本')
    expect(sideLabels('revert-sequence')).toEqual(sideLabels('revert'))
  })

  it('没有进行中的操作（stash 撞出的冲突）：不编造另一边是谁', () => {
    expect(sideLabels('normal')).toEqual({ ours: '用 HEAD 这边的版本', theirs: '用另一边的版本' })
  })
})

describe('describeTakeSide（第 51 条）', () => {
  const bin = (over: Partial<ConflictInfo>) => info({ path: 'img.png', case: 'notTextMerged', reason: 'binaryContent', ...over })

  it('工作区与 HEAD 相同：两边的内容都还在提交里，不用确认', () => {
    expect(describeTakeSide(bin({ sameAsHead: true }), 'ours', 'merge')).toBeNull()
    expect(describeTakeSide(bin({ sameAsHead: true }), 'theirs', 'merge')).toBeNull()
  })

  it('后端发现缓存过期（take_side_overwrite）时补问的确认框与事先问的那个一样', () => {
    expect(takeSideOverwriteConfirm('img.png', 'ours', 'rebase'))
      .toEqual(describeTakeSide(bin({ sameAsHead: false }), 'ours', 'rebase'))
  })

  it('工作区被换过：会被覆盖，先确认，默认按钮是取消', () => {
    const m = describeTakeSide(bin({ sameAsHead: false }), 'theirs', 'merge')!
    expect(m.title).toContain('img.png')
    expect(m.message).toContain('覆盖')
    expect(m.message).toContain('立即暂存')
    expect(m.confirmLabel).toBe('用合并进来的版本')
    expect(m.danger).toBe(true)
    expect(m.focusCancel).toBe(true)
  })
})

describe('canExternalMerge', () => {
  it('只有 ① / ② / ④a / ④b 能交给外部合并工具', () => {
    const allowed = ALL_CASES.filter(canExternalMerge).map((c) => `${c.case}:${c.reason ?? ''}`)
    expect(allowed).toEqual([
      'markers:',
      'noMarkers:',
      'notTextMerged:binaryAttr',
      'notTextMerged:customDriver',
      'notTextMerged:mergeDefault',
      'notTextMerged:lfs',
    ])
  })
})
