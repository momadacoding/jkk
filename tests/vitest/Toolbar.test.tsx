// @vitest-environment jsdom
import { act, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

// 自定义命令栏挂载时异步读配置（invoke），与这里测的按钮无关，留着只会在测试结束后
// 才 setState、刷出 act() 警告
vi.mock('@/components/CustomCommandBar', () => ({ CustomCommandBar: () => null }))
import { Toolbar, useToolbarRunner, type ToolbarRunner } from '@/components/Toolbar'
import { ALL_CAPABILITIES, NO_GIT_ONLY_CAPABILITIES } from '@/engine/capabilities'
import type { CustomCommandsApi } from '@/store/customCommandsStore'

const askConfirm = vi.hoisted(() => vi.fn(async () => true))
vi.mock('@/engine/confirm', () => ({ askConfirm }))

/** 自定义命令栏已被 mock 掉，这里只占位。 */
const CUSTOM: CustomCommandsApi = {
  commands: [],
  error: null,
  reload: async () => {},
  run: async () => {},
  openConfig: async () => {},
}

function mount(svnBlockedReason: string | null, onSvnGroupCommit?: () => void) {
  render(
    <Toolbar
      branch="work"
      upstream={null}
      onRun={async () => {}}
      commandContext={{ worktree: 'C:/wc1', branch: 'work', headHash: null }}
      customCommands={CUSTOM}
      capabilities={NO_GIT_ONLY_CAPABILITIES}
      onSvnUpdate={async () => {}}
      onSvnDeliver={async () => {}}
      onSvnGroupCommit={onSvnGroupCommit}
      svnBlockedReason={svnBlockedReason}
    />,
  )
}

function svnButton(action: string): HTMLButtonElement {
  const el = document.querySelector(`[data-action="${action}"]`)
  if (!el) throw new Error(`没有 ${action} 按钮`)
  return el as HTMLButtonElement
}

describe('Toolbar 的「SVN ▾」菜单（设计 2026-11-25 §7）', () => {
  function mountMenu(checkBlockedReason: string | null) {
    const onCheckBaseline = vi.fn()
    const onOpenHooks = vi.fn()
    render(
      <Toolbar
        branch="work"
        upstream={null}
        onRun={async () => {}}
        commandContext={{ worktree: 'C:/wc1', branch: 'work', headHash: null }}
        customCommands={CUSTOM}
        capabilities={NO_GIT_ONLY_CAPABILITIES}
        onSvnUpdate={async () => {}}
        onSvnDeliver={async () => {}}
        onCheckBaseline={onCheckBaseline}
        checkBlockedReason={checkBlockedReason}
        onOpenHooks={onOpenHooks}
      />,
    )
    fireEvent.click(svnButton('svn-menu'))
    return { onCheckBaseline, onOpenHooks }
  }

  it('里面是「体检基线…」和「TortoiseSVN 钩子…」，点了各走各的', async () => {
    const { onCheckBaseline, onOpenHooks } = mountMenu(null)
    fireEvent.click(screen.getByRole('button', { name: '体检基线…' }))
    // 菜单项先关菜单、下一拍再跑动作（ContextMenu 里的 setTimeout）
    await waitFor(() => expect(onCheckBaseline).toHaveBeenCalledTimes(1))
    fireEvent.click(svnButton('svn-menu'))
    fireEvent.click(screen.getByRole('button', { name: 'TortoiseSVN 钩子…' }))
    await waitFor(() => expect(onOpenHooks).toHaveBeenCalledTimes(1))
  })

  it('不能体检时置灰，悬停说明原因', () => {
    mountMenu('SVN 侧有新内容，先跟进')
    const item = screen.getByRole('button', { name: '体检基线…' }) as HTMLButtonElement
    expect(item.disabled).toBe(true)
    expect(item.title).toBe('SVN 侧有新内容，先跟进')
  })

  it('「纳入更多扩展名…」点了打开框；同步没收尾时置灰，悬停说明原因', async () => {
    const onOpenExtensions = vi.fn()
    const props = {
      branch: 'work',
      upstream: null,
      onRun: async () => {},
      commandContext: { worktree: 'C:/wc1', branch: 'work', headHash: null },
      capabilities: NO_GIT_ONLY_CAPABILITIES,
      onSvnUpdate: async () => {},
      onOpenExtensions,
    }
    const { unmount } = render(<Toolbar {...props} svnBlockedReason={null} />)
    fireEvent.click(svnButton('svn-menu'))
    fireEvent.click(screen.getByRole('button', { name: '纳入更多扩展名…' }))
    await waitFor(() => expect(onOpenExtensions).toHaveBeenCalledTimes(1))
    unmount()

    render(<Toolbar {...props} svnBlockedReason="上次更新没有收尾" />)
    fireEvent.click(svnButton('svn-menu'))
    const item = screen.getByRole('button', { name: '纳入更多扩展名…' }) as HTMLButtonElement
    expect(item.disabled).toBe(true)
    expect(item.title).toBe('上次更新没有收尾')
  })

  it('普通 git 仓库没有这个菜单', () => {
    render(
      <Toolbar
        branch="main"
        upstream={null}
        onRun={async () => {}}
        commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
        customCommands={CUSTOM}
        capabilities={ALL_CAPABILITIES}
        onCheckBaseline={() => {}}
        onOpenHooks={() => {}}
      />,
    )
    expect(document.querySelector('[data-action="svn-menu"]')).toBeNull()
  })
})

describe('Toolbar 的 Fetch / Pull / Push / Stash 按住 Ctrl 不变宽', () => {
  function gitButton(action: string): HTMLButtonElement {
    const el = document.querySelector(`[data-action="${action}"]`)
    if (!el) throw new Error(`没有 ${action} 按钮`)
    return el as HTMLButtonElement
  }

  /** 按钮里排版的全部文字（含隐藏占位的那份）：宽度由它们中最长的决定。 */
  function laidOutTexts(button: HTMLButtonElement): string[] {
    return Array.from(button.querySelectorAll('.toolbar-label > span'))
      .map((s) => s.textContent ?? '')
      .sort()
  }

  function mountGit() {
    const onRun = vi.fn(async (_command: string, _args: Record<string, unknown>) => {})
    render(
      <Toolbar
        branch="main"
        upstream={null}
        onRun={onRun}
        commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
        customCommands={CUSTOM}
        capabilities={ALL_CAPABILITIES}
      />,
    )
    return onRun
  }

  // 用户报的问题：鼠标停在 Fetch 上，按下 Ctrl 后文字变长、按钮变宽、后面的按钮往右挪，
  // 一点就点到了旁边那个。按 Ctrl 前后按钮的一切（排版文字、类名、悬停说明）必须完全一样
  it('按下 Ctrl 前后，每个按钮的文字、类名、悬停说明完全一样', () => {
    mountGit()
    const actions = ['fetch', 'pull', 'push', 'stash']
    const look = () =>
      actions.map((a) => [laidOutTexts(gitButton(a)), gitButton(a).className, gitButton(a).title])
    const before = look()
    // 每个按钮都排着名字，否则下面的「前后一样」是空集比空集
    expect(before.map(([t]) => t.length)).toEqual([2, 2, 2, 2])
    expect(gitButton('fetch').title).toContain('Ctrl+点击')

    fireEvent.keyDown(window, { key: 'Control' })
    expect(look()).toEqual(before)
  })

  it('Ctrl+点击跑变体，普通点击跑普通动作', async () => {
    const onRun = mountGit()
    fireEvent.click(gitButton('stash'), { ctrlKey: true })
    await waitFor(() => expect(onRun).toHaveBeenCalledTimes(1))
    expect(onRun).toHaveBeenLastCalledWith('stash_push', { message: null, includeUntracked: false })

    fireEvent.click(gitButton('stash'))
    await waitFor(() => expect(onRun).toHaveBeenCalledTimes(2))
    expect(onRun).toHaveBeenLastCalledWith('stash_push', { message: null, includeUntracked: true })
  })

  // 变体只看点击那一下有没有按着 Ctrl，不记「Ctrl 按下了」的状态：按钮上已经看不出 Ctrl 状态，
  // 一旦 keyup 丢了（按着 Ctrl 切走窗口、被原生确认框吃掉），记下的状态会让普通点击悄悄跑成变体
  it('keyup 丢了也不会卡在变体：点击时没按 Ctrl 就是普通动作', async () => {
    const onRun = mountGit()
    fireEvent.keyDown(window, { key: 'Control' })
    fireEvent.click(gitButton('pull'))
    await waitFor(() => expect(onRun).toHaveBeenCalledTimes(1))
    expect(onRun).toHaveBeenLastCalledWith('pull', { rebase: false })
  })
})

describe('Toolbar 的「更新」「交付」', () => {
  it('同步被拦住时两个按钮都禁用，悬停说明原因', () => {
    mount('上次交付没有收尾')
    for (const a of ['svn-update', 'svn-deliver']) {
      expect(svnButton(a).disabled, a).toBe(true)
      expect(svnButton(a).title, a).toBe('上次交付没有收尾')
    }
  })

  it('没被拦住时可点，也不挂说明', () => {
    mount(null)
    for (const a of ['svn-update', 'svn-deliver']) {
      expect(svnButton(a).disabled, a).toBe(false)
      expect(svnButton(a).title, a).toBe('')
    }
    expect(screen.getByRole('button', { name: '更新' })).toBeTruthy()
  })
})

describe('useToolbarRunner：工具栏和命令面板共用一个执行器', () => {
  function runner(extra: Partial<ToolbarRunner> = {}): ToolbarRunner {
    return {
      busy: null,
      updating: false,
      delivering: false,
      run: async () => {},
      svnUpdate: async () => {},
      svnDeliver: async () => {},
      ...extra,
    }
  }

  it('外部执行器在跑 Fetch 时，四个按钮全部禁用，Fetch 显示「…」', () => {
    render(
      <Toolbar
        branch="main"
        upstream={null}
        onRun={async () => {}}
        commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
        customCommands={CUSTOM}
        capabilities={ALL_CAPABILITIES}
        runner={runner({ busy: 'fetch' })}
      />,
    )
    for (const a of ['fetch', 'pull', 'push', 'stash']) {
      const el = document.querySelector(`[data-action="${a}"]`) as HTMLButtonElement
      expect(el.disabled, a).toBe(true)
    }
    const fetch = document.querySelector('[data-action="fetch"] .toolbar-label > span:not(.toolbar-label-ghost)')
    expect(fetch?.textContent).toBe('…')
  })

  it('点按钮走外部执行器的 run，不另起一份', async () => {
    const run = vi.fn(async () => {})
    render(
      <Toolbar
        branch="main"
        upstream={null}
        onRun={async () => {}}
        commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
        customCommands={CUSTOM}
        capabilities={ALL_CAPABILITIES}
        runner={runner({ run })}
      />,
    )
    fireEvent.click(document.querySelector('[data-action="push"]')!, { ctrlKey: true })
    await waitFor(() => expect(run).toHaveBeenCalledWith('push', true))
  })

  it('Force push 先问；不同意就不执行', async () => {
    askConfirm.mockResolvedValueOnce(false)
    const onRun = vi.fn(async () => {})
    const { result } = renderHook(() => useToolbarRunner({ branch: 'main', onRun }))
    await act(() => result.current.run('push', true))
    expect(askConfirm).toHaveBeenCalled()
    expect(onRun).not.toHaveBeenCalled()
    expect(result.current.busy).toBeNull()
  })

  it('执行期间 busy 是那个动作，结束后回到 null', async () => {
    let finish: () => void = () => {}
    const onRun = vi.fn(() => new Promise<void>((r) => { finish = r }))
    const { result } = renderHook(() => useToolbarRunner({ branch: 'main', onRun }))
    let pending: Promise<void> = Promise.resolve()
    act(() => { pending = result.current.run('fetch', false) })
    await waitFor(() => expect(result.current.busy).toBe('fetch'))
    await act(async () => { finish(); await pending })
    expect(result.current.busy).toBeNull()
  })

  describe('远程命令执行中的「停止」', () => {
    function mountBusy(busy: ToolbarRunner['busy'], onCancel?: () => Promise<number>) {
      return render(
        <Toolbar
          branch="main"
          upstream={null}
          onRun={async () => {}}
          commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
          customCommands={CUSTOM}
          capabilities={ALL_CAPABILITIES}
          runner={runner({ busy })}
          onCancel={onCancel}
        />,
      )
    }
    const stop = () => document.querySelector('[data-action="cancel-remote"]') as HTMLButtonElement | null

    it.each(['fetch', 'pull', 'push'] as const)('%s 执行中出现，点了停止；点过之后置灰，不再重复发', (busy) => {
      const onCancel = vi.fn(async () => 1)
      mountBusy(busy, onCancel)
      const el = stop()
      expect(el).not.toBeNull()
      expect(el!.disabled).toBe(false)
      fireEvent.click(el!)
      expect(onCancel).toHaveBeenCalledTimes(1)
      expect(stop()!.disabled).toBe(true)
      fireEvent.click(stop()!)
      expect(onCancel).toHaveBeenCalledTimes(1)
    })

    // 独立 review 第 1 条：点得太早（pull 还在做合并前检查、命令没到后端），后端一个都没停到。
    // 这时不能一直置灰成「停止中…」，否则命令真跑起来卡住时用户再也停不了
    it('后端一个都没停到时，按钮重新可点', async () => {
      const onCancel = vi.fn(async () => 0)
      mountBusy('pull', onCancel)
      await act(async () => { fireEvent.click(stop()!) })
      expect(onCancel).toHaveBeenCalledTimes(1)
      expect(stop()!.disabled).toBe(false)
      expect(stop()!.textContent).toBe('■ 停止')
    })

    it('停止请求失败时，按钮重新可点', async () => {
      const onCancel = vi.fn(async () => { throw new Error('boom') })
      mountBusy('fetch', onCancel)
      await act(async () => { fireEvent.click(stop()!) })
      expect(stop()!.disabled).toBe(false)
    })

    it('停到了就保持「停止中…」，直到这次执行结束', async () => {
      const onCancel = vi.fn(async () => 1)
      mountBusy('push', onCancel)
      await act(async () => { fireEvent.click(stop()!) })
      expect(stop()!.disabled).toBe(true)
      expect(stop()!.textContent).toBe('停止中…')
    })

    it('空闲时、stash 执行中、没给 onCancel 时都没有', () => {
      const onCancel = vi.fn(async () => 1)
      const { unmount } = mountBusy(null, onCancel)
      expect(stop()).toBeNull()
      unmount()
      const second = mountBusy('stash', onCancel)
      expect(stop()).toBeNull()
      second.unmount()
      mountBusy('fetch')
      expect(stop()).toBeNull()
    })

    it('执行结束再开始下一次，按钮重新可点', () => {
      const onCancel = vi.fn(async () => 1)
      const r = mountBusy('push', onCancel)
      fireEvent.click(stop()!)
      const rerender = (busy: ToolbarRunner['busy']) =>
        r.rerender(
          <Toolbar
            branch="main"
            upstream={null}
            onRun={async () => {}}
            commandContext={{ worktree: 'C:/repo', branch: 'main', headHash: null }}
            customCommands={CUSTOM}
            capabilities={ALL_CAPABILITIES}
            runner={runner({ busy })}
            onCancel={onCancel}
          />,
        )
      rerender(null)
      expect(stop()).toBeNull()
      rerender('push')
      expect(stop()!.disabled).toBe(false)
    })
  })

  it('SVN 更新期间 updating 为真，结束后回到假', async () => {
    let finish: () => void = () => {}
    const onSvnUpdate = vi.fn(() => new Promise<void>((r) => { finish = r }))
    const { result } = renderHook(() => useToolbarRunner({ branch: 'w', onRun: async () => {}, onSvnUpdate }))
    let pending: Promise<void> = Promise.resolve()
    act(() => { pending = result.current.svnUpdate() })
    await waitFor(() => expect(result.current.updating).toBe(true))
    await act(async () => { finish(); await pending })
    expect(result.current.updating).toBe(false)
  })
})

describe('Toolbar 的「按组提交…」（计划 2026-12-17-svn-group-commit-pr1 Task 6）', () => {
  it('在「交付」旁边；点了只打开框', () => {
    const open = vi.fn()
    mount(null, open)
    const b = svnButton('svn-group-commit')
    expect(b.textContent).toBe('按组提交…')
    expect(b.previousElementSibling?.getAttribute('data-action')).toBe('svn-deliver')
    fireEvent.click(b)
    expect(open).toHaveBeenCalledTimes(1)
  })

  it('同步被拦住时与「交付」一起禁用，悬停说明原因', () => {
    mount('上次按组提交没有收尾，先用上方横幅里的按钮处理', vi.fn())
    expect(svnButton('svn-group-commit').disabled).toBe(true)
    expect(svnButton('svn-group-commit').title).toBe('上次按组提交没有收尾，先用上方横幅里的按钮处理')
  })

  it('没接入口时不显示', () => {
    mount(null)
    expect(document.querySelector('[data-action="svn-group-commit"]')).toBeNull()
  })
})
