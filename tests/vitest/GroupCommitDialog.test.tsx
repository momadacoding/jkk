// @vitest-environment jsdom
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { GroupCommitDialog, type GroupCommitRequest } from '@/components/GroupCommitDialog'
import type {
  GroupCandidate,
  GroupCommitOutcome,
  GroupCommitPreview,
  NameDependency,
} from '@/engine/svnGroupCommit'

const oid = (s: string) => s.padEnd(40, '0')
const cand = (o: string, summary: string, extra: Partial<GroupCandidate> = {}): GroupCandidate => ({
  oid: oid(o),
  summary,
  localOnly: false,
  merge: false,
  ...extra,
})

const candidates: GroupCandidate[] = [
  cand('a1', '[featureA] 加入口按钮'),
  cand('b1', '[featureB] 改配置'),
  cand('a2', '[featureA] 入口按钮文案'),
  cand('c1', '[featureA] 本地日志', { localOnly: true }),
]

const ok = (commits: string[]): GroupCommitPreview => ({
  baselineOid: oid('base'),
  head: oid('head'),
  branch: 'work',
  targetTree: oid(`tree-${commits.length}`),
  files: [
    { path: 'Code/main.lua', status: 'M', headBlob: 'h1', targetBlob: 't1' },
    { path: 'Code/A.lua', status: 'A', headBlob: 'h2', targetBlob: 't2' },
  ],
  blockers: [],
  warnings: [],
  hints: [],
  unchecked: [],
  syntaxTool: 'treeSitter',
  syntaxChecked: 2,
  luajit: null,
})

function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function setup(over: Partial<GroupCommitRequest> = {}) {
  const request: GroupCommitRequest = {
    loadCandidates: vi.fn(async () => candidates),
    preview: vi.fn(async (commits: string[]) => ok(commits)),
    commit: vi.fn(async (): Promise<GroupCommitOutcome> => ({
      kind: 'committed',
      rev: 1251,
      files: ['Code/main.lua', 'Code/A.lua'],
      notRestored: [],
    })),
    follow: vi.fn(async () => {}),
    compare: vi.fn(() => null),
    setLuajit: vi.fn(async () => 'LuaJIT 2.1.1703358377'),
    pickLuajit: vi.fn(async () => null),
    ...over,
  }
  const onClose = vi.fn()
  render(<GroupCommitDialog request={request} onClose={onClose} />)
  return { request, onClose }
}

const commitButton = () => screen.getByRole('button', { name: '提交到 SVN' }) as HTMLButtonElement
const messageBox = () => screen.getByLabelText('提交说明') as HTMLTextAreaElement
const group = (name: string) => screen.getByRole('radio', { name: new RegExp(`^${name}`) })

describe('GroupCommitDialog', () => {
  it('打开：最近的组在前，预选它，用它的全部提交跑预检，说明按默认生成', async () => {
    const { request } = setup()
    await screen.findByText('✓ 文本依赖：没有冲突')
    expect(group('featureA').getAttribute('aria-checked')).toBe('true')
    expect(request.preview).toHaveBeenCalledWith([oid('a1'), oid('a2')])
    expect(messageBox().value).toBe('[featureA]\n- 加入口按钮\n- 入口按钮文案')
    // 仅本地的提交列出来但不能勾
    expect(screen.getByText(/本地日志（仅本地，不参与）/)).toBeTruthy()
    expect(commitButton().disabled).toBe(false)
  })

  it('右键某组进来时预选那一组', async () => {
    const { request } = setup({ initialGroup: 'featureB' })
    await screen.findByText('✓ 文本依赖：没有冲突')
    expect(group('featureB').getAttribute('aria-checked')).toBe('true')
    expect(request.preview).toHaveBeenCalledWith([oid('b1')])
    expect(messageBox().value).toBe('[featureB] 改配置')
  })

  it('去掉一个提交：重跑预检，默认说明跟着变；全去掉时不预检、按钮说明原因', async () => {
    const { request } = setup()
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.click(screen.getByRole('checkbox', { name: /入口按钮文案/ }))
    await waitFor(() => expect(request.preview).toHaveBeenLastCalledWith([oid('a1')]))
    expect(messageBox().value).toBe('[featureA] 加入口按钮')
    fireEvent.click(screen.getByRole('checkbox', { name: /加入口按钮/ }))
    expect(commitButton().disabled).toBe(true)
    expect(screen.getByText('至少选一个提交')).toBeTruthy()
    expect(request.preview).toHaveBeenCalledTimes(2)
  })

  it('用户改过说明之后，勾选变化不覆盖它；换组时换成新组的默认说明', async () => {
    setup()
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.change(messageBox(), { target: { value: '自己写的' } })
    fireEvent.click(screen.getByRole('checkbox', { name: /入口按钮文案/ }))
    expect(messageBox().value).toBe('自己写的')
    fireEvent.click(group('featureB'))
    expect(messageBox().value).toBe('[featureB] 改配置')
  })

  it('只认最后一次预检：先发的晚回来不盖掉新的', async () => {
    const slow = deferred<GroupCommitPreview>()
    const preview = vi
      .fn<(commits: string[]) => Promise<GroupCommitPreview>>()
      .mockReturnValueOnce(slow.promise)
      .mockImplementation(async (commits) => ({ ...ok(commits), files: [ok(commits).files[0]] }))
    setup({ preview })
    await waitFor(() => expect(preview).toHaveBeenCalledTimes(1))
    fireEvent.click(screen.getByRole('checkbox', { name: /入口按钮文案/ }))
    await screen.findByText('要提交的文件 1')
    await act(async () => slow.resolve(ok([oid('a1'), oid('a2')])))
    expect(screen.getByText('要提交的文件 1')).toBeTruthy()
  })

  it('有阻断：逐条列出原因与文件，主按钮不可用并写明原因', async () => {
    setup({
      preview: async (commits) => ({
        ...ok(commits),
        blockers: [{ kind: 'stale', files: ['Code/main.lua'] }, { kind: 'dirty', files: ['Code/A.lua'] }],
      }),
    })
    await screen.findByText(/服务器上这些文件有更新的版本/)
    expect(screen.getByText(/还没提交进 git 的改动/)).toBeTruthy()
    expect(commitButton().disabled).toBe(true)
    expect(screen.getByText('先处理「检查」里的问题')).toBeTruthy()
    expect(screen.queryByRole('button', { name: '先跟进' })).toBeNull()
  })

  it('基线落后：「先跟进」调跟进，结束后重跑预检', async () => {
    let behind = true
    const preview = vi.fn(async (commits: string[]) => ({
      ...ok(commits),
      blockers: behind ? [{ kind: 'baselineBehind' as const, files: ['Code/main.lua'] }] : [],
    }))
    const follow = vi.fn(async () => {
      behind = false
    })
    setup({ preview, follow })
    fireEvent.click(await screen.findByRole('button', { name: '先跟进' }))
    expect(follow).toHaveBeenCalledTimes(1)
    await screen.findByText('✓ 文本依赖：没有冲突')
    expect(preview).toHaveBeenCalledTimes(2)
    expect(commitButton().disabled).toBe(false)
  })

  it('提交：交给后端的 expect 是确认时看到的；提交中 Esc 与取消都关不掉；成了切到结果视图', async () => {
    const pending = deferred<GroupCommitOutcome>()
    const commit = vi.fn(() => pending.promise)
    const { onClose } = setup({ commit })
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.click(commitButton())
    expect(commit).toHaveBeenCalledWith({
      commits: [oid('a1'), oid('a2')],
      head: oid('head'),
      baselineOid: oid('base'),
      targetTree: oid('tree-2'),
      files: ['Code/main.lua', 'Code/A.lua'],
      message: '[featureA]\n- 加入口按钮\n- 入口按钮文案',
      acknowledged: [],
    })
    expect(screen.getAllByText('正在提交…').length).toBeGreaterThan(0)
    expect((screen.getByRole('button', { name: '取消' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).not.toHaveBeenCalled()
    await act(async () =>
      pending.resolve({ kind: 'committed', rev: 1251, files: ['Code/main.lua', 'Code/A.lua'], notRestored: [] }),
    )
    expect(screen.getByText('已提交 r1251（2 个文件）')).toBeTruthy()
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('后端在动磁盘之前拒绝：留在确认视图显示原因，并重新检查', async () => {
    const { request } = setup({
      commit: async () => {
        throw { code: 'svn_group_state_changed', message: '确认之后分支或基线变了' }
      },
    })
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.click(commitButton())
    await screen.findByText(/确认之后分支或基线变了/)
    await waitFor(() => expect(request.preview).toHaveBeenCalledTimes(2))
    expect(commitButton()).toBeTruthy()
  })

  it('没写回的文件：逐个列出，有工具时给「对比」', async () => {
    const open = vi.fn(async () => {})
    setup({
      commit: async () => ({
        kind: 'committed',
        rev: 1251,
        files: ['Code/main.lua'],
        notRestored: [
          { path: 'Code/main.lua', headBlob: 'h1', reason: '提交期间被改过', retry: false },
          { path: 'Code/A.lua', headBlob: 'h2', reason: '写不回去', retry: true },
        ],
      }),
      compare: (file) => (file === 'Code/main.lua' ? { label: 'Beyond Compare', open } : null),
    })
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.click(commitButton())
    // 两种没写回分开列：被改过的让用户对比取舍；写不回去的提示「恢复」会再写
    const changedNote = await screen.findByText(/这些文件提交期间被改过，没有写回/)
    const stuckNote = screen.getByText(/这些文件没能写回。磁盘上现在还是只含这一组改动的版本/)
    expect(changedNote.nextElementSibling?.textContent).toContain('Code/main.lua')
    expect(stuckNote.nextElementSibling?.textContent).toContain('Code/A.lua')
    expect(stuckNote.nextElementSibling?.textContent).not.toContain('Code/main.lua')
    fireEvent.click(screen.getByRole('button', { name: '对比' }))
    expect(open).toHaveBeenCalledTimes(1)
  })

  it.each([
    [
      { kind: 'rejected', message: 'E165001: pre-commit 拒绝', notRestored: [] },
      'SVN 拒绝了这次提交',
      'E165001: pre-commit 拒绝',
    ],
    [
      { kind: 'unknown', message: 'E170013: 连不上', notRestored: [] },
      '拿不准这次提交有没有到服务器',
      'E170013: 连不上',
    ],
  ] as const)('结局 %#：标题与 SVN 原话', async (outcome, title, svn) => {
    setup({ commit: async () => outcome as GroupCommitOutcome })
    await screen.findByText('✓ 文本依赖：没有冲突')
    fireEvent.click(commitButton())
    await screen.findByText(title)
    expect(screen.getByText(svn)).toBeTruthy()
  })

  it('横幅「恢复」带着结局打开：直接是结果视图，不读候选', async () => {
    const { request } = setup({
      outcome: { kind: 'committed', rev: 1260, files: ['Code/A.lua'], notRestored: [] },
    })
    expect(screen.getByText('已提交 r1260（1 个文件）')).toBeTruthy()
    expect(request.loadCandidates).not.toHaveBeenCalled()
  })

  it('没有能提交的组：说明原因，没有提交按钮；Esc 关闭', async () => {
    const { onClose } = setup({
      loadCandidates: async () => [cand('c1', '[featureA] 本地', { localOnly: true })],
    })
    await screen.findByText(/没有可以提交的本地提交/)
    expect(screen.queryByRole('button', { name: '提交到 SVN' })).toBeNull()
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('读候选失败：显示原因', async () => {
    setup({
      loadCandidates: async () => {
        throw { code: 'svn_group_unfinished', message: '上次按组提交没有收尾' }
      },
    })
    await screen.findByText(/上次按组提交没有收尾/)
  })
})

describe('GroupCommitDialog：长阻断清单', () => {
  it('每条阻断先列 8 个文件，其余折起，点开才全列', async () => {
    const files = Array.from({ length: 20 }, (_, i) => `Code/F${i}.lua`)
    setup({
      preview: async (commits) => ({ ...ok(commits), blockers: [{ kind: 'dirty', files }] }),
    })
    await screen.findByText('Code/F7.lua')
    expect(screen.queryByText('Code/F8.lua')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: '展开其余 12 个' }))
    expect(screen.getByText('Code/F19.lua')).toBeTruthy()
  })
})

// —— PR2：L1 / L2 与 LuaJIT 设置 ——

const dep = (name: string, over: Partial<NameDependency> = {}): NameDependency => ({
  name,
  qualified: `Util.${name}`,
  usedIn: 'Code/main.lua',
  usedLine: 12,
  definedIn: 'Code/Util.lua',
  definedBy: { oid: oid('5d6e7f8'), summary: '[featureB] 工具函数' },
  elsewhere: 0,
  ...over,
})

describe('GroupCommitDialog：语法与名字依赖', () => {
  it('语法阻断：主按钮不可用，列出文件与行号', async () => {
    setup({
      preview: vi.fn(async (c: string[]) => ({
        ...ok(c),
        blockers: [
          {
            kind: 'syntaxError' as const,
            issues: [
              {
                path: 'Code/main.lua',
                line: 2,
                endLine: 2,
                message: '第 2 行的 function 没有对应的 end',
                source: 'luajit' as const,
              },
            ],
          },
        ],
        unchecked: [{ layer: 'names', reason: '语法有错，名字依赖没查', files: [] }],
      })),
    })
    await screen.findByText('Code/main.lua 第 2 行的 function 没有对应的 end（LuaJIT）')
    expect(screen.getByText(/语法：拆开后有文件解析不了/)).toBeTruthy()
    expect(screen.getByText('没有检查：语法有错，名字依赖没查')).toBeTruthy()
    expect(screen.queryByText(/✓ 语法/)).toBeNull()
    expect(commitButton().disabled).toBe(true)
  })

  it('有警告：勾选前不能提交，勾选后可以；提交时带上警告的键；重新预检后勾选清空', async () => {
    const preview = vi.fn(async (c: string[]) => ({ ...ok(c), warnings: [dep('NewFromB')] }))
    const { request } = setup({ preview })
    await screen.findByText('Code/main.lua 第 12 行用了 Util.NewFromB，它在 5d6e7f8「[featureB] 工具函数」里定义')
    expect(screen.getByText(/可能依赖别的组（1）/)).toBeTruthy()
    expect(commitButton().disabled).toBe(true)
    expect(screen.getByText('先确认「可能依赖别的组」')).toBeTruthy()
    const ack = screen.getByRole('checkbox', { name: '我确认没有依赖' }) as HTMLInputElement
    fireEvent.click(ack)
    expect(commitButton().disabled).toBe(false)
    // 改勾选 → 重新预检 → 勾选清空
    fireEvent.click(screen.getByRole('checkbox', { name: /入口按钮文案/ }))
    await waitFor(() => expect(preview).toHaveBeenCalledTimes(2))
    await screen.findByText(/可能依赖别的组（1）/)
    expect((screen.getByRole('checkbox', { name: '我确认没有依赖' }) as HTMLInputElement).checked).toBe(false)
    fireEvent.click(screen.getByRole('checkbox', { name: '我确认没有依赖' }))
    fireEvent.click(commitButton())
    await waitFor(() => expect(request.commit).toHaveBeenCalled())
    expect(vi.mocked(request.commit).mock.calls[0][0].acknowledged).toEqual(['NewFromB\u0000Code/main.lua'])
  })

  it('提示默认折叠只显示条数，展开后逐条列出；不需要勾选', async () => {
    setup({
      preview: vi.fn(async (c: string[]) => ({
        ...ok(c),
        hints: [dep('Show', { qualified: 'B:Show', definedIn: 'Code/B.lua', elsewhere: 2, definedBy: null })],
      })),
    })
    const toggle = await screen.findByRole('button', { name: /另有 1 处同名，多半无关/ })
    expect(screen.queryByText(/B:Show/)).toBeNull()
    expect(commitButton().disabled).toBe(false)
    fireEvent.click(toggle)
    expect(screen.getByText('Code/main.lua 第 12 行用了 B:Show（Code/B.lua 里有定义），别处另有 2 处同名')).toBeTruthy()
  })

  it('语法通过时写用什么查的；每条没检查都显示', async () => {
    setup({
      preview: vi.fn(async (c: string[]) => ({
        ...ok(c),
        unchecked: [
          { layer: 'syntax', reason: 'LuaJIT 没用上（起不来），Lua 文件的语法只用 tree-sitter 查了', files: [] },
          { layer: 'names', reason: '文件超过 4 MiB，没有解析', files: ['Code/Big.lua'] },
        ],
      })),
    })
    await screen.findByText('✓ 语法：2 个文件都能解析（tree-sitter）')
    expect(screen.getByText('没有检查：LuaJIT 没用上（起不来），Lua 文件的语法只用 tree-sitter 查了')).toBeTruthy()
    expect(screen.getByText(/没有检查：文件超过 4 MiB/)).toBeTruthy()
    expect(screen.getByText('Code/Big.lua')).toBeTruthy()
  })

  it('设置 LuaJIT：保存成功显示版本并重新预检；失败显示后端的话、不收起', async () => {
    const setLuajit = vi
      .fn<(p: string) => Promise<string | null>>()
      .mockRejectedValueOnce({ code: 'svn_group_luajit', message: '/usr/bin/git 不像是 LuaJIT' })
      .mockResolvedValueOnce('LuaJIT 2.1.1703358377')
    const pickLuajit = vi.fn(async () => '/opt/luajit/bin/luajit')
    const { request } = setup({ setLuajit, pickLuajit })
    fireEvent.click(await screen.findByRole('button', { name: '设置 LuaJIT…' }))
    const input = screen.getByLabelText('LuaJIT 路径') as HTMLInputElement
    fireEvent.change(input, { target: { value: '/usr/bin/git' } })
    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    await screen.findByText(/不像是 LuaJIT/)
    expect(screen.getByLabelText('LuaJIT 路径')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '选择…' }))
    await waitFor(() => expect(input.value).toBe('/opt/luajit/bin/luajit'))
    const before = vi.mocked(request.preview).mock.calls.length
    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    await screen.findByText('LuaJIT 2.1.1703358377')
    expect(setLuajit).toHaveBeenLastCalledWith('/opt/luajit/bin/luajit')
    await waitFor(() => expect(vi.mocked(request.preview).mock.calls.length).toBe(before + 1))
  })

  it('设置 LuaJIT 失败：错误滚进视野；换组后旧错误不留着', async () => {
    // jsdom 没有实现 scrollIntoView，挂一个桩记下谁被滚到了
    const proto = Element.prototype as { scrollIntoView?: (this: Element) => void }
    const original = proto.scrollIntoView
    const seen: Element[] = []
    proto.scrollIntoView = function () {
      seen.push(this)
    }
    try {
      setup({
        setLuajit: vi.fn(async () => {
          throw new Error('git.exe 不像是 LuaJIT')
        }),
      })
      fireEvent.click(await screen.findByRole('button', { name: '设置 LuaJIT…' }))
      fireEvent.change(screen.getByLabelText('LuaJIT 路径'), { target: { value: 'C:/git.exe' } })
      fireEvent.click(screen.getByRole('button', { name: '保存' }))
      expect(seen).toContain(await screen.findByText(/不像是 LuaJIT/))
      // 换组会重新预检、重新挂载这一段：旧错误还在的话会把新一组的「检查」滚走
      fireEvent.click(group('featureB'))
      await screen.findByText('✓ 文本依赖：没有冲突')
      expect(screen.queryByText(/不像是 LuaJIT/)).toBeNull()
      expect((screen.getByLabelText('LuaJIT 路径') as HTMLInputElement).value).toBe('C:/git.exe')
    } finally {
      if (original) proto.scrollIntoView = original
      else delete proto.scrollIntoView
    }
  })

  it('保存 LuaJIT 期间换了组：重新预检的是现在这一组', async () => {
    const saving = deferred<string | null>()
    const { request } = setup({ setLuajit: vi.fn(() => saving.promise) })
    fireEvent.click(await screen.findByRole('button', { name: '设置 LuaJIT…' }))
    fireEvent.change(screen.getByLabelText('LuaJIT 路径'), { target: { value: 'C:/luajit.exe' } })
    fireEvent.click(screen.getByRole('button', { name: '保存' }))
    fireEvent.click(group('featureB'))
    await waitFor(() => expect(request.preview).toHaveBeenLastCalledWith([oid('b1')]))
    const before = vi.mocked(request.preview).mock.calls.length
    await act(async () => {
      saving.resolve('LuaJIT 2.1.1703358377')
      await saving.promise
    })
    await waitFor(() => expect(vi.mocked(request.preview).mock.calls.length).toBe(before + 1))
    expect(request.preview).toHaveBeenLastCalledWith([oid('b1')])
  })

  it('已配 LuaJIT：写出路径，可以清除', async () => {
    const setLuajit = vi.fn(async () => null)
    setup({
      setLuajit,
      preview: vi.fn(async (c: string[]) => ({ ...ok(c), syntaxTool: 'luajit' as const, luajit: '/opt/luajit' })),
    })
    await screen.findByText('✓ 语法：2 个文件都能解析（LuaJIT）')
    expect(screen.getByText(/语法用 LuaJIT 查（\/opt\/luajit）/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: '更改 LuaJIT…' }))
    fireEvent.click(screen.getByRole('button', { name: '清除' }))
    await waitFor(() => expect(setLuajit).toHaveBeenCalledWith(''))
  })

  it('这一组没改 .lua / .cs：不显示语法那一行与 LuaJIT 设置', async () => {
    setup({ preview: vi.fn(async (c: string[]) => ({ ...ok(c), syntaxTool: 'notNeeded' as const, syntaxChecked: 0 })) })
    await screen.findByText('✓ 文本依赖：没有冲突')
    expect(screen.queryByText(/✓ 语法/)).toBeNull()
    expect(screen.queryByRole('button', { name: '设置 LuaJIT…' })).toBeNull()
  })
})
