// @vitest-environment jsdom
import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ActivityChip, ToastLayer, copyWithToast } from '@/components/FeedbackLayer'
import { feedback } from '@/store/feedbackStore'

afterEach(() => {
  for (const t of feedback.snapshot().toasts) feedback.dismiss(t.id)
  for (const j of feedback.snapshot().jobs) feedback.end(j)
})

describe('ActivityChip', () => {
  it('只显示自己标签的事', () => {
    const { container } = render(<ActivityChip scope="D:/b" />)
    act(() => { feedback.start('体检基线', { scope: 'D:/a' }) })
    expect(container.textContent).toBe('')
    act(() => { feedback.start('切换到 x', { scope: 'D:/b' }) })
    expect(container.textContent).toContain('切换到 x')
    act(() => { for (const j of feedback.snapshot().jobs) feedback.end(j) })
  })

  it('没有活时不占位；一件事显示名字；多件显示件数，点开列出来', () => {
    const { container } = render(<ActivityChip />)
    expect(container.textContent).toBe('')
    let a!: ReturnType<typeof feedback.start>
    act(() => { a = feedback.start('体检基线', { detail: '和服务器核对' }) })
    expect(screen.getByTestId('activity-chip').textContent).toContain('体检基线')
    act(() => { feedback.start('切换到 work') })
    expect(screen.getByTestId('activity-chip').textContent).toContain('2 项进行中')
    fireEvent.click(screen.getByTestId('activity-chip'))
    expect(container.querySelectorAll('.fb-pop-row')).toHaveLength(2)
    expect(container.textContent).toContain('和服务器核对')
    act(() => { feedback.end(a, '体检完成') })
    expect(screen.getByTestId('activity-chip').textContent).toContain('切换到 work')
    // 收尾放在 act 里：还有活时胶囊每半秒重画一次
    act(() => { for (const j of feedback.snapshot().jobs) feedback.end(j) })
  })
})

describe('ToastLayer', () => {
  it('显示提示；动作按钮先关掉提示再执行', () => {
    render(<ToastLayer />)
    const run = vi.fn()
    act(() => { feedback.toast({ tone: 'ok', text: '已删除 stash@{0}', sub: 'On work: x', action: { label: '撤销', run } }) })
    expect(screen.getByText('已删除 stash@{0}')).toBeTruthy()
    fireEvent.click(screen.getByText('撤销'))
    expect(run).toHaveBeenCalledTimes(1)
    expect(screen.queryByText('已删除 stash@{0}')).toBeNull()
  })

  it('别的标签的提示：带上仓库名，点「查看」先切到那个标签再执行（独立 review 第 2 条）', () => {
    const onActivateScope = vi.fn(() => true)
    const run = vi.fn()
    render(<ToastLayer activeScope="D:/work/jkk" onActivateScope={onActivateScope} />)
    act(() => { feedback.toast({ tone: 'ok', text: '基线已通过体检', scope: 'D:/work/game-client', action: { label: '查看', run } }) })
    expect(screen.getByText(/game-client ·/)).toBeTruthy()
    fireEvent.click(screen.getByText('查看'))
    expect(onActivateScope).toHaveBeenCalledWith('D:/work/game-client')
    expect(run).toHaveBeenCalledTimes(1)
  })

  it('那个标签已经关了：不执行动作，说一句', () => {
    const run = vi.fn()
    render(<ToastLayer activeScope="D:/work/jkk" onActivateScope={() => false} />)
    act(() => { feedback.toast({ tone: 'ok', text: '基线已通过体检', scope: 'D:/work/game-client', action: { label: '查看', run } }) })
    fireEvent.click(screen.getByText('查看'))
    expect(run).not.toHaveBeenCalled()
    expect(screen.getByText(/game-client 的标签已经关了/)).toBeTruthy()
  })

  it('最后一个标签也关了（没有当前标签）：同样说一句，不是点了没反应', () => {
    const run = vi.fn()
    render(<ToastLayer activeScope={undefined} onActivateScope={() => false} />)
    act(() => { feedback.toast({ tone: 'ok', text: '基线已通过体检', scope: 'D:/work/game-client', action: { label: '查看', run } }) })
    fireEvent.click(screen.getByText('查看'))
    expect(run).not.toHaveBeenCalled()
    expect(screen.getByText(/game-client 的标签已经关了/)).toBeTruthy()
  })

  it('不依赖标签的动作（撤销）：标签关了也照样执行，也不切标签', () => {
    const run = vi.fn()
    const onActivateScope = vi.fn(() => false)
    render(<ToastLayer activeScope="D:/work/jkk" onActivateScope={onActivateScope} />)
    act(() => { feedback.toast({ tone: 'ok', text: '已删除', scope: 'D:/work/game-client', action: { label: '撤销', standalone: true, run } }) })
    fireEvent.click(screen.getByText('撤销'))
    expect(run).toHaveBeenCalledTimes(1)
    expect(onActivateScope).not.toHaveBeenCalled()
  })

  it('同一个仓库路径写法不同（大小写、斜杠）也算本标签', () => {
    render(<ToastLayer activeScope={'D:\\Work\\JKK'} onActivateScope={() => true} />)
    act(() => { feedback.toast({ tone: 'ok', text: '已删除', scope: 'd:/work/jkk' }) })
    expect(screen.queryByText(/jkk ·/)).toBeNull()
  })

  it('本标签的提示不带仓库名，点动作也不切标签', () => {
    const onActivateScope = vi.fn()
    render(<ToastLayer activeScope="D:/work/jkk" onActivateScope={onActivateScope} />)
    act(() => { feedback.toast({ tone: 'ok', text: '已删除', scope: 'D:/work/jkk', action: { label: '撤销', run: () => {} } }) })
    expect(screen.queryByText(/jkk ·/)).toBeNull()
    fireEvent.click(screen.getByText('撤销'))
    expect(onActivateScope).not.toHaveBeenCalled()
  })

  it('× 关掉；error 用 alert 角色', () => {
    render(<ToastLayer />)
    act(() => { feedback.toast({ tone: 'error', text: '出错了' }) })
    expect(screen.getByRole('alert').textContent).toContain('出错了')
    fireEvent.click(screen.getByLabelText('关闭'))
    expect(screen.queryByText('出错了')).toBeNull()
  })
})

describe('copyWithToast', () => {
  it('写进剪贴板并提示；剪贴板不可用时给错误提示', async () => {
    const writeText = vi.fn(async () => {})
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
    await copyWithToast('abc123', '完整提交号')
    expect(writeText).toHaveBeenCalledWith('abc123')
    expect(feedback.snapshot().toasts.at(-1)).toMatchObject({ tone: 'ok', text: '已复制完整提交号', sub: 'abc123' })

    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async () => { throw new Error('denied') } } })
    await copyWithToast('x', '路径')
    expect(feedback.snapshot().toasts.at(-1)).toMatchObject({ tone: 'error', text: '没能复制路径' })
  })
})
