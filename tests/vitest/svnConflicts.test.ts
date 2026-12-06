import { describe, expect, it } from 'vitest'
import {
  describeConflictList,
  describeResolveWarning,
  needsConfirm,
  offerAfterOutcome,
  opensConflictList,
  type SvnConflict,
} from '@/engine/svnConflicts'

const base: SvnConflict = {
  path: 'Art/x.prefab',
  text: true,
  props: false,
  tree: false,
  dir: false,
  gitManaged: false,
  resolvable: true,
  stopsUpdate: false,
  mergeable: true,
  treeDetail: null,
}

const tree = (reason: string, action: string, kind = 'file'): SvnConflict => ({
  ...base,
  path: 'Assets/UI/Old.prefab',
  text: false,
  tree: true,
  resolvable: false,
  mergeable: false,
  treeDetail: { operation: 'update', action, reason, kind },
})

describe('树冲突那一行的说明（设计 2026-12-05 §5.2）', () => {
  const note = (c: SvnConflict) => describeConflictList([c]).refused[0].note

  it('本地改过、服务器删了：说清两边，给接受删除 / 保留本地两条路', () => {
    const n = note(tree('edit', 'delete'))!
    expect(n).toContain('服务器删了（或移走了）这个文件，你本地改过')
    expect(n).toContain('接受删除')
    expect(n).toContain('保留本地')
  })

  it('目录说成目录', () => {
    expect(note(tree('edit', 'delete', 'dir'))).toContain('服务器删了（或移走了）这个目录，你本地改过里面的文件')
  })

  it('本地删了（或丢失）、服务器改过', () => {
    expect(note(tree('delete', 'edit'))).toContain('你本地删了这个文件，服务器改过它')
    expect(note(tree('missing', 'edit'))).toContain('你本地删了这个文件，服务器改过它')
  })

  it('没加入 SVN 的同名文件撞上服务器新增', () => {
    expect(note(tree('unversioned', 'add'))).toContain('先把本地那份挪走')
    expect(note(tree('obstruction', 'add'))).toContain('先把本地那份挪走')
  })

  it('服务器替换、本地改过', () => {
    expect(note(tree('edit', 'replace'))).toContain('服务器把这个文件删了又新加了一份，你本地改过')
  })

  it('其他组合给 svn 原话的形状，仍指向 TortoiseSVN', () => {
    const n = note(tree('moved-away', 'edit'))!
    expect(n).toContain('local file moved-away, incoming file edit upon update')
    expect(n).toContain('TortoiseSVN')
  })

  it('读不到说明时这一行不写说明', () => {
    expect(note({ ...tree('edit', 'delete'), treeDetail: null })).toBeNull()
  })

  it('不是树冲突的行没有说明', () => {
    expect(describeConflictList([base]).rows[0].note).toBeNull()
  })
})

describe('describeConflictList', () => {
  it('可合并的文本冲突给四个按钮，二进制和只有属性的给两个', () => {
    const m = describeConflictList([
      base,
      { ...base, path: 'Art/t.png', mergeable: false },
      { ...base, path: 'Art/p.meta', text: false, props: true, mergeable: false },
    ])
    expect(m.rows.map((r) => [r.path, r.kind, r.actions])).toEqual([
      ['Art/x.prefab', '内容冲突', ['mine', 'theirs', 'merge', 'merged']],
      ['Art/t.png', '内容冲突', ['mine', 'theirs']],
      ['Art/p.meta', '属性冲突', ['mine', 'theirs']],
    ])
    expect(m.refused).toEqual([])
    expect(m.done).toBe(false)
  })

  it('树冲突、目录、git 管的文件单列一组，不给按钮', () => {
    const no = { resolvable: false, mergeable: false }
    const m = describeConflictList([
      { ...base, path: 'Art', text: false, props: true, dir: true, ...no },
      { ...base, path: 'Art/gone', text: false, tree: true, ...no },
      { ...base, path: 'Code/A.cs', gitManaged: true, ...no },
    ])
    expect(m.rows).toEqual([])
    expect(m.refused.map((r) => [r.path, r.kind, r.actions])).toEqual([
      ['Art', '目录属性冲突', []],
      ['Art/gone', '树冲突', []],
      ['Code/A.cs', '内容冲突（git 管的文件）', []],
    ])
    expect(m.refusedNote).toContain('TortoiseSVN')
    expect(m.refusedNote).toContain('树冲突、目录上的冲突、git 管的文件上的冲突')
  })

  it('要去 TortoiseSVN 的只有树冲突时，只说树冲突（设计 §5.2：不再三类并列）', () => {
    const m = describeConflictList([tree('edit', 'delete'), { ...tree('edit', 'delete'), path: 'Assets/UI/B.prefab' }])
    expect(m.refusedNote).toBe('下面这些是树冲突，本应用不处理，请用 TortoiseSVN 解决（Resolve）。')
  })

  it('内容和属性都冲突时说清楚', () => {
    expect(describeConflictList([{ ...base, props: true }]).rows[0].kind).toBe('内容和属性都冲突')
  })

  it('只剩要去 TortoiseSVN 的：开头不说「git 不管」，说出几处、处理前不能再更新', () => {
    const m = describeConflictList([{ ...base, path: 'Code/A.cs', gitManaged: true, resolvable: false, mergeable: false }])
    expect(m.intro).not.toContain('git 不管')
    expect(m.intro).toBe('下面 1 处冲突要在 TortoiseSVN 里处理，处理之前不能再「更新」。')
  })

  it('开头不再说「或交付」：交付只扫白名单，白名单外的冲突不拦它', () => {
    expect(describeConflictList([base]).intro).not.toContain('交付')
    expect(describeConflictList([tree('edit', 'delete')]).intro).not.toContain('交付')
  })

  it('Unity 冲突标记那句只在有内容冲突时说', () => {
    expect(describeConflictList([tree('edit', 'delete')]).notes).toEqual([])
    expect(describeConflictList([{ ...base, text: false, props: true }]).notes).toEqual([])
    expect(describeConflictList([base]).notes[0]).toContain('Unity')
  })

  it('空清单就是都解决了，不再提 Unity', () => {
    const m = describeConflictList([])
    expect(m.done).toBe(true)
    expect(m.intro).toBe('冲突都解决了。')
    expect(m.notes).toEqual([])
  })
})

describe('needsConfirm', () => {
  it('用我的 / 用服务器的一律确认；标记已解决只在还有属性冲突时确认；合并工具不确认', () => {
    expect(needsConfirm(base, 'mine')).toBe(true)
    expect(needsConfirm(base, 'theirs')).toBe(true)
    expect(needsConfirm(base, 'merged')).toBe(false)
    expect(needsConfirm({ ...base, props: true }, 'merged')).toBe(true)
    expect(needsConfirm({ ...base, props: true }, 'merge')).toBe(false)
  })

  it('标记已解决的提醒说出属性按本地的值解决', () => {
    expect(describeResolveWarning({ ...base, props: true }, 'merged')).toContain('属性冲突一并按你本地的值解决')
  })
})

describe('describeResolveWarning', () => {
  it('说出丢掉的是哪一边、不能撤销', () => {
    expect(describeResolveWarning(base, 'mine')).toContain('服务器这次的改动丢掉')
    expect(describeResolveWarning(base, 'theirs')).toContain('本地的改动丢掉')
    expect(describeResolveWarning({ ...base, text: false, props: true }, 'mine')).toContain('属性')
    expect(describeResolveWarning(base, 'theirs')).toContain('不能撤销')
  })
})

describe('offerAfterOutcome', () => {
  it('流程走完才查；停在 git 冲突上不查；没有结局不查', () => {
    for (const k of ['done', 'aborted', 'released', 'settled', 'stageLost', 'followDrift']) {
      expect(offerAfterOutcome(k)).toBe(true)
    }
    for (const k of ['rebaseConflict', 'stashConflict', 'stashBlocked']) {
      expect(offerAfterOutcome(k)).toBe(false)
    }
    expect(offerAfterOutcome(null)).toBe(false)
  })
})

describe('opensConflictList', () => {
  it('只认「有冲突没解决」的那几种错误码', () => {
    for (const code of [
      'sync_in_update_conflict',
      'sync_in_svn_conflicted',
      'svn_preflight_conflicted',
      'sync_out_svn_conflicted',
      'sync_out_update_conflict',
    ]) {
      expect(opensConflictList({ code, message: '' })).toBe(true)
    }
    expect(opensConflictList({ code: 'sync_in_update_failed', message: '' })).toBe(false)
    expect(opensConflictList(new Error('x'))).toBe(false)
    expect(opensConflictList(null)).toBe(false)
  })
})
