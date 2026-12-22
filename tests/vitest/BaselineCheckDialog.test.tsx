// @vitest-environment jsdom
import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import { BaselineCheckDialog } from '@/components/BaselineCheckDialog'

const handlers = () => ({ onHide: vi.fn(), onClose: vi.fn(), onRebuild: vi.fn() })

describe('BaselineCheckDialog', () => {
  it('核对中：标题、计时、只有「放到后台」；Esc 也是放到后台，不是关掉', () => {
    const h = handlers()
    render(<BaselineCheckDialog state={{ phase: 'running', started: 0, visible: true }} now={7_400} {...h} />)
    expect(screen.getByText('正在体检基线')).toBeTruthy()
    expect(screen.getByText(/已用 7 秒/)).toBeTruthy()
    const buttons = screen.getAllByRole('button').map((b) => b.textContent)
    expect(buttons).toEqual(['放到后台'])
    fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' })
    expect(h.onHide).toHaveBeenCalledTimes(1)
    expect(h.onClose).not.toHaveBeenCalled()
  })

  it('通过：只有「知道了」，没有原来那个没意义的 Cancel', () => {
    const h = handlers()
    render(<BaselineCheckDialog state={{ phase: 'done', health: { status: 'verified', rev: 4821, unverified: [] }, visible: true }} {...h} />)
    expect(screen.getByText(/基线已通过体检/)).toBeTruthy()
    expect(screen.getAllByRole('button').map((b) => b.textContent)).toEqual(['知道了'])
    fireEvent.click(screen.getByText('知道了'))
    expect(h.onClose).toHaveBeenCalled()
  })

  it('基线在撒谎：清单进警告条，主按钮是「重建基线」，旁边可以先不管', () => {
    const h = handlers()
    render(<BaselineCheckDialog state={{ phase: 'done', health: { status: 'lying', files: ['a/b.cs', 'c.json'] }, visible: true }} {...h} />)
    expect(document.querySelector('.dlg-warning')?.textContent).toContain('a/b.cs')
    expect(screen.getAllByRole('button').map((b) => b.textContent)).toEqual(['先不管', '重建基线'])
    fireEvent.click(screen.getByText('重建基线'))
    expect(h.onRebuild).toHaveBeenCalled()
  })

  it('没能核对：说清楚不代表基线有问题，原话在警告条里', () => {
    const h = handlers()
    render(<BaselineCheckDialog state={{ phase: 'failed', message: 'svn: E170013: Unable to connect', visible: true }} {...h} />)
    expect(screen.getByText('没能完成体检')).toBeTruthy()
    expect(screen.getByText(/不代表基线有问题/)).toBeTruthy()
    expect(document.querySelector('.dlg-warning')?.textContent).toContain('E170013')
  })
})
