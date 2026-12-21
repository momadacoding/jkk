import { describe, expect, it } from 'vitest'
import {
  buildCommitMessage,
  commitMenu,
  formatCommitInfo,
  planCommitCommand,
  shortHash,
  type CommitAction,
} from '../../src/engine/commitActions'

describe('buildCommitMessage', () => {
  it('Local-Only trailer 单独成段', () => {
    // 不空一行的话 git interpret-trailers 不认它是 trailer —— 标记看起来打上了，
    // 实际谁也读不到。
    expect(buildCommitMessage('s', '', true)).toBe('s\n\nLocal-Only: true')
    expect(buildCommitMessage('s', 'body', true)).toBe('s\n\nbody\n\nLocal-Only: true')
  })

  it('不勾时不加任何东西', () => {
    expect(buildCommitMessage('s', 'body', false)).toBe('s\n\nbody')
    expect(buildCommitMessage('s', '', false)).toBe('s')
  })

  it('描述以空白结尾时不产生三个连续换行', () => {
    expect(buildCommitMessage('s', 'body\n\n', true)).toBe('s\n\nbody\n\nLocal-Only: true')
  })

  it('trailer 那一行与 Rust 侧读它的形态逐字一致', () => {
    // **写和读跨了语言**：这里写，`src-tauri/core/src/engine/graph.rs` 的
    // parse_local_only 读。两边没有共享常量，也没有编译期检查。
    //
    // 原先这条是拿前端的 `isLocalOnly` 做往返，看着闭环、其实两头都是自己人；
    // 而真正的读者在 Rust 侧，它压根读不到才是那个 bug（2026-09-16 独立 review）。
    // 现在两侧各钉一半：这里钉「拼出来的最后一行长什么样」，
    // `svn_graph_contract.rs` 那条用**同一个字面量**当 commit 正文去读。
    const msg = buildCommitMessage('s', 'body', true)
    expect(msg.split('\n').at(-1)).toBe('Local-Only: true')
    expect(msg.split('\n').at(-2)).toBe('')
    expect(buildCommitMessage('s', 'body', false)).not.toContain('Local-Only')
  })
})
import { ALL_CAPABILITIES } from '../../src/engine/capabilities'
import type { CommitNode } from '../../src/engine/types'

const commit: CommitNode = {
  id: 'd086703a1b2c3d4e5f60718293a4b5c6d7e8f901',
  parents: ['a8b30a7ffffffffffffffffffffffffffffffff0'],
  author: 'momadacoding',
  time: 1754668200, // 2025-08-08T15:50:00Z
  message: 'docs(agent)',
}

describe('shortHash', () => {
  it('取前 7 位，和 git 的默认缩写对齐', () => {
    expect(shortHash(commit.id)).toBe('d086703')
  })

  it('本来就短的原样返回，不要补位', () => {
    expect(shortHash('abc')).toBe('abc')
  })
})

describe('formatCommitInfo', () => {
  const info = formatCommitInfo(commit)

  it('带完整 hash——缩写贴到别处可能不唯一', () => {
    expect(info).toContain(commit.id)
    expect(info).not.toMatch(/^d086703$/m)
  })

  it('带作者和提交说明', () => {
    expect(info).toContain('momadacoding')
    expect(info).toContain('docs(agent)')
  })

  it('每个字段独占一行，贴进 issue 里可读', () => {
    const lines = info.split('\n')
    expect(lines[0]).toBe(`commit ${commit.id}`)
    expect(lines.some((l) => l.startsWith('Author:'))).toBe(true)
    expect(lines.some((l) => l.startsWith('Date:'))).toBe(true)
  })

  it('SVN 没返回作者和时间的 revision：写「时间未知」「SVN 未返回」，不复制借来排序的时间', () => {
    // 独立 review 2026-11-27：time 是借相邻 revision 的，复制出去会被当成真实时间贴进 issue
    const hidden: CommitNode = {
      id: 'svn:40061',
      parents: ['svn:40060'],
      author: '',
      time: commit.time,
      timeUnknown: true,
      message: '',
      vcs: 'svn',
      svnRev: 40061,
    }
    const lines = formatCommitInfo(hidden).split('\n')
    expect(lines).toContain('Author: SVN 未返回')
    expect(lines).toContain('Date:   时间未知')
  })

  it('Date: 是作者时间，和 git show 一致', () => {
    // 跟进重放过的提交：time 是跟进那一刻，authorTime 才是写下的时间
    const replayed = { ...commit, time: commit.time + 86_400, authorTime: commit.time }
    const date = formatCommitInfo(replayed).split('\n').find((l) => l.startsWith('Date:'))
    expect(date).toBe(`Date:   ${new Date(commit.time * 1000).toLocaleString()}`)
  })
})

describe('commitMenu', () => {
  const actions = (isHead = false) => commitMenu(commit, { isHead, caps: ALL_CAPABILITIES }).map((e) => e.action)

  it('给齐 8 个菜单项，顺序稳定', () => {
    expect(actions()).toEqual([
      'new-branch',
      'new-tag',
      'checkout',
      'cherry-pick',
      'revert',
      'save-patch',
      'copy-hash',
      'copy-info',
    ] satisfies CommitAction[])
  })

  it('标签里带上短 hash，弹出来能确认点的是哪一条', () => {
    const entry = commitMenu(commit, { isHead: false, caps: ALL_CAPABILITIES }).find((e) => e.action === 'checkout')!
    expect(entry.label).toContain('d086703')
  })

  it('已经在这条提交上时 checkout 置灰，而不是消失', () => {
    // 消失会让菜单项位置每行都不一样，肌肉记忆全废
    const entry = commitMenu(commit, { isHead: true, caps: ALL_CAPABILITIES }).find((e) => e.action === 'checkout')!
    expect(entry.disabled).toBe(true)
    expect(actions(true)).toHaveLength(8)
  })

  it('不是 HEAD 时 checkout 可用', () => {
    const entry = commitMenu(commit, { isHead: false, caps: ALL_CAPABILITIES }).find((e) => e.action === 'checkout')!
    expect(entry.disabled).toBeFalsy()
  })

  it('会动工作区的三项都带确认文案', () => {
    const menu = commitMenu(commit, { isHead: false, caps: ALL_CAPABILITIES })
    for (const action of ['checkout', 'cherry-pick', 'revert'] as CommitAction[]) {
      expect(menu.find((e) => e.action === action)!.confirm).toBeTruthy()
    }
  })

  it('checkout 的确认文案要点明游离 HEAD——这是最容易让人懵的后果', () => {
    const entry = commitMenu(commit, { isHead: false, caps: ALL_CAPABILITIES }).find((e) => e.action === 'checkout')!
    expect(entry.confirm).toMatch(/detached/i)
  })

  it('复制类和只读类不弹确认框', () => {
    const menu = commitMenu(commit, { isHead: false, caps: ALL_CAPABILITIES })
    for (const action of ['copy-hash', 'copy-info', 'new-branch', 'new-tag', 'save-patch'] as CommitAction[]) {
      expect(menu.find((e) => e.action === action)!.confirm).toBeUndefined()
    }
  })
})

describe('planCommitCommand', () => {
  it('checkout 直接检出完整 hash，不要拿短 hash 去打', () => {
    expect(planCommitCommand('checkout', commit)).toEqual({
      command: 'checkout',
      args: { rev: commit.id },
    })
  })

  it('cherry-pick 走 cherry_pick 命令', () => {
    expect(planCommitCommand('cherry-pick', commit)).toEqual({
      command: 'cherry_pick',
      args: { rev: commit.id },
    })
  })

  it('revert 走 revert 命令', () => {
    expect(planCommitCommand('revert', commit)).toEqual({
      command: 'revert',
      args: { rev: commit.id },
    })
  })

  it('需要先问用户的项没有直接可跑的命令', () => {
    // 这几项要先弹输入框或存盘框拿到参数，不能在这一层就拼出调用
    for (const action of ['new-branch', 'new-tag', 'save-patch', 'copy-hash', 'copy-info'] as CommitAction[]) {
      expect(planCommitCommand(action, commit)).toBeNull()
    }
  })
})

describe('commitMenu：按组提交的入口（计划 2026-12-17-svn-group-commit-pr1 Task 6）', () => {
  const svn = { ...ALL_CAPABILITIES, vcs: 'svn' as const }
  const local = (message: string, extra: Partial<CommitNode> = {}): CommitNode => ({
    ...commit,
    message,
    ...extra,
  })
  const entry = (c: CommitNode) =>
    commitMenu(c, { isHead: false, caps: svn }).find((e) => e.action === 'group-commit')

  it('带前缀的本地提交：点名这一组', () => {
    expect(entry(local('[featureA] 加入口按钮\n\n正文'))?.label).toBe('按组提交「featureA」…')
  })

  it('组名只看首行：正文里的 [x] 不算', () => {
    expect(entry(local('加入口按钮\n\n[featureA] 正文'))).toBeUndefined()
  })

  it('没有前缀、仅本地、SVN 节点、git 仓库都没有这一项', () => {
    expect(entry(local('加入口按钮'))).toBeUndefined()
    expect(entry(local('[featureA] x', { localOnly: true }))).toBeUndefined()
    expect(entry(local('[featureA] x', { vcs: 'svn', svnRev: 1240, id: 'svn:1240' }))).toBeUndefined()
    expect(
      commitMenu(local('[featureA] x'), { isHead: false, caps: ALL_CAPABILITIES }).some(
        (e) => e.action === 'group-commit',
      ),
    ).toBe(false)
  })
})
