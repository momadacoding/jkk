// @vitest-environment jsdom
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { RepoStateBanner } from '@/components/RepoStateBanner'
import { operationControls } from '@/engine/conflicts'

describe('RepoStateBanner（第 50 条）', () => {
  it('给了 onOpenConflict 时是一个按钮，点击调用它', () => {
    const onOpen = vi.fn()
    render(<RepoStateBanner text="merge in progress · 2 个文件有冲突" onOpenConflict={onOpen} />)
    const button = screen.getByRole('button', { name: /2 个文件有冲突/ })
    fireEvent.click(button)
    expect(onOpen).toHaveBeenCalledTimes(1)
  })

  it('没有冲突可跳时只是文字，不是按钮', () => {
    render(<RepoStateBanner text="merge in progress · 没有未解决的冲突，提交以完成合并" onOpenConflict={null} />)
    expect(screen.queryByRole('button')).toBeNull()
    expect(screen.getByText(/提交以完成合并/)).toBeTruthy()
  })
})

describe('RepoStateBanner 的 Continue / Abort（第 51 条）', () => {
  const noop = () => {}

  it('可用时点击分别调用 onContinue / onAbort', () => {
    const onContinue = vi.fn()
    const onAbort = vi.fn()
    render(
      <RepoStateBanner
        text="rebase in progress"
        onOpenConflict={null}
        controls={operationControls('rebase', 0, null)}
        busy={false}
        onContinue={onContinue}
        onAbort={onAbort}
      />,
    )
    fireEvent.click(screen.getByRole('button', { name: '继续 rebase' }))
    fireEvent.click(screen.getByRole('button', { name: '放弃 rebase' }))
    expect(onContinue).toHaveBeenCalledTimes(1)
    expect(onAbort).toHaveBeenCalledTimes(1)
  })

  it('还有冲突：Continue 置灰，原因放在 title 上；Abort 照常可点', () => {
    render(
      <RepoStateBanner
        text="merge in progress · 2 个文件有冲突"
        onOpenConflict={noop}
        controls={operationControls('merge', 2, null)}
        busy={false}
        onContinue={noop}
        onAbort={noop}
      />,
    )
    const cont = screen.getByRole('button', { name: '继续合并' }) as HTMLButtonElement
    expect(cont.disabled).toBe(true)
    expect(cont.title).toBe('还有 2 个冲突文件未解决，解决并暂存之后才能继续')
    expect((screen.getByRole('button', { name: '放弃合并' }) as HTMLButtonElement).disabled).toBe(false)
  })

  it('命令在途时两个按钮都不可用：连点会对同一个操作跑两次 --continue', () => {
    render(
      <RepoStateBanner
        text="merge in progress"
        onOpenConflict={null}
        controls={operationControls('merge', 0, null)}
        busy
        onContinue={noop}
        onAbort={noop}
      />,
    )
    expect((screen.getByRole('button', { name: '继续合并' }) as HTMLButtonElement).disabled).toBe(true)
    expect((screen.getByRole('button', { name: '放弃合并' }) as HTMLButtonElement).disabled).toBe(true)
  })
})
