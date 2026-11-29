// @vitest-environment jsdom
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { RepoStateBanner } from '@/components/RepoStateBanner'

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
