import { describe, expect, it } from 'vitest'
import { planToolbarAction, showsSvnDeliver, showsSvnUpdate } from '../../src/engine/toolbarActions'
import {
  ALL_CAPABILITIES,
  NO_GIT_ONLY_CAPABILITIES,
  type Capabilities,
} from '../../src/engine/capabilities'

describe('planToolbarAction', () => {
  it('默认 fetch 只 prune，不碰其他远程', () => {
    const plan = planToolbarAction('fetch', false, 'master')
    expect(plan.command).toBe('fetch')
    expect(plan.args).toEqual({ all: false })
    expect(plan.confirm).toBeNull()
  })

  it('Ctrl+fetch 抓所有远程', () => {
    expect(planToolbarAction('fetch', true, 'master').args).toEqual({ all: true })
  })

  it('默认 pull 不带 rebase，尊重用户的 pull.rebase 配置', () => {
    expect(planToolbarAction('pull', false, 'master').args).toEqual({ rebase: false })
  })

  it('Ctrl+pull 走 rebase', () => {
    expect(planToolbarAction('pull', true, 'master').args).toEqual({ rebase: true })
  })

  it('默认 push 不强推，也不需要确认', () => {
    const plan = planToolbarAction('push', false, 'master')
    expect(plan.args).toEqual({ force: false })
    expect(plan.confirm).toBeNull()
  })

  it('Ctrl+push 强推，并且必须要求确认', () => {
    // 强推可能覆盖远程历史，这是本工具栏唯一不可逆的动作
    const plan = planToolbarAction('push', true, 'master')
    expect(plan.args).toEqual({ force: true })
    expect(plan.confirm).toBeTruthy()
  })

  it('强推的确认文案里带上分支名，避免推错分支', () => {
    expect(planToolbarAction('push', true, 'release/2.0').confirm).toContain('release/2.0')
  })

  it('默认 stash 连新增（未跟踪）文件一起收，Ctrl 只收已跟踪的（第 99 号 issue）', () => {
    expect(planToolbarAction('stash', false, 'master').args).toEqual({ message: null, includeUntracked: true })
    expect(planToolbarAction('stash', true, 'master').args).toEqual({ message: null, includeUntracked: false })
    expect(planToolbarAction('stash', true, 'master').label).toBe('Stash tracked')
  })

  it('stash 的悬停说明写明收不收新增文件、被忽略的文件不收', () => {
    const title = planToolbarAction('stash', false, 'master').title
    expect(title).toContain('新增文件')
    expect(title).toContain('.gitignore')
    expect(title).toContain('只收已跟踪')
  })

  // 按住 Ctrl 时按钮外观不变（文字一变按钮就变宽、鼠标下面换成别的按钮），
  // 变体只能靠悬停说明发现：每个按钮的说明都要写出 Ctrl+点击 做的是哪个变体
  it('每个按钮的悬停说明都写出 Ctrl+点击的变体，按不按 Ctrl 说明都一样', () => {
    for (const action of ['fetch', 'pull', 'push', 'stash'] as const) {
      const title = planToolbarAction(action, false, 'master').title
      expect(title, action).toContain('Ctrl+点击')
      expect(title, action).toContain(planToolbarAction(action, true, 'master').label)
      expect(planToolbarAction(action, true, 'master').title, action).toBe(title)
    }
  })

  it('变体的名字与普通动作不同（悬停说明里靠它区分两种点法）', () => {
    for (const action of ['fetch', 'pull', 'push', 'stash'] as const) {
      const plain = planToolbarAction(action, false, 'master').label
      const ctrl = planToolbarAction(action, true, 'master').label
      expect(ctrl).not.toBe(plain)
    }
  })

  it('命令名与后端注册的 Tauri 命令一致', () => {
    expect(planToolbarAction('stash', false, 'master').command).toBe('stash_push')
  })
})

describe('showsSvnUpdate', () => {
  const base: Capabilities = {
    vcs: 'git', worktrees: true, tags: true, remotes: true,
    pullRequests: true, cherryPick: true, patches: true,
  }
  it('只在 SVN 混合仓库上出现', () => {
    expect(showsSvnUpdate(base)).toBe(false)
    expect(showsSvnUpdate({ ...base, vcs: 'svn', remotes: false })).toBe(true)
  })
})

describe('showsSvnDeliver', () => {
  it('「交付」与「更新」一样只在 SVN 混合仓库上出现', () => {
    expect(showsSvnDeliver(NO_GIT_ONLY_CAPABILITIES)).toBe(true)
    expect(showsSvnDeliver(ALL_CAPABILITIES)).toBe(false)
  })
})
