// @vitest-environment jsdom
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup } from '@testing-library/react'
import { SvnExtensionsDialog } from '@/components/SvnExtensionsDialog'
import type { ExtensionsPreview } from '@/engine/svnExtensions'

afterEach(cleanup)

const empty = { total: 0, paths: [] }

function preview(over: Partial<ExtensionsPreview> = {}): ExtensionsPreview {
  return {
    current: ['.cs'],
    added: ['.md'],
    files: 3,
    modified: { total: 1, paths: ['Code/a.md'] },
    svnAdded: empty,
    unversioned: 0,
    blocking: empty,
    ...over,
  }
}

function button(name: string): HTMLButtonElement {
  return screen.getByRole('button', { name }) as HTMLButtonElement
}

function type(text: string) {
  fireEvent.change(screen.getByLabelText(/要追加的扩展名/), { target: { value: text } })
}

describe('SvnExtensionsDialog', () => {
  it('没输入时「预览」置灰，显示现在的清单', () => {
    render(
      <SvnExtensionsDialog current={['.cs', '.lua']} preview={vi.fn()} append={vi.fn()} onClose={vi.fn()} />,
    )
    expect(button('预览').disabled).toBe(true)
    expect(screen.getByText(/现在的清单：\.cs、\.lua/)).toBeTruthy()
  })

  it('预览之后主按钮变成「纳入」，交给 append 的是预览里规范化过的清单', async () => {
    const doPreview = vi.fn().mockResolvedValue(preview({ added: ['.md'] }))
    const append = vi.fn().mockResolvedValue(undefined)
    render(<SvnExtensionsDialog current={['.cs']} preview={doPreview} append={append} onClose={vi.fn()} />)
    type('md, .MD')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(button('纳入')).toBeTruthy())
    expect(doPreview).toHaveBeenCalledWith(['.md'])
    expect(screen.getByText('会纳入 3 个文件（白名单目录里扩展名为 .md 的）。')).toBeTruthy()
    expect(screen.getByText('Code/a.md')).toBeTruthy()
    fireEvent.click(button('纳入'))
    await waitFor(() => expect(append).toHaveBeenCalledWith(['.md']))
  })

  it('改了输入，之前的预览就作废，主按钮退回「预览」', async () => {
    const doPreview = vi.fn().mockResolvedValue(preview())
    render(<SvnExtensionsDialog current={['.cs']} preview={doPreview} append={vi.fn()} onClose={vi.fn()} />)
    type('.md')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(button('纳入')).toBeTruthy())
    type('.md .json')
    expect(screen.queryByRole('button', { name: '纳入' })).toBeNull()
    expect(button('预览').disabled).toBe(false)
    expect(screen.queryByText(/会纳入/)).toBeNull()
  })

  it('有挡住追加的文件时「纳入」置灰并列出它们', async () => {
    const doPreview = vi.fn().mockResolvedValue(
      preview({ blocking: { total: 1, paths: [{ path: 'Code/e.md', status: 'deleted' }] } }),
    )
    const append = vi.fn()
    render(<SvnExtensionsDialog current={['.cs']} preview={doPreview} append={append} onClose={vi.fn()} />)
    type('.md')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(button('纳入').disabled).toBe(true))
    expect(screen.getByText('Code/e.md（已删除）')).toBeTruthy()
    fireEvent.click(button('纳入'))
    expect(append).not.toHaveBeenCalled()
  })

  it('预览、纳入失败的错误显示在框里，框不关', async () => {
    const doPreview = vi
      .fn()
      .mockRejectedValueOnce({ code: 'svn_extensions_invalid', message: '扩展名 ".ｍｄ" 含不允许的字符' })
      .mockResolvedValue(preview())
    const append = vi.fn().mockRejectedValue({ code: 'include_set_mismatch', message: '没有纳入新的扩展名' })
    const onClose = vi.fn()
    render(<SvnExtensionsDialog current={['.cs']} preview={doPreview} append={append} onClose={onClose} />)
    type('.ｍｄ')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('不允许的字符'))
    type('.md')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(button('纳入')).toBeTruthy())
    expect(screen.queryByRole('alert')).toBeNull()
    fireEvent.click(button('纳入'))
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('没有纳入新的扩展名'))
    expect(onClose).not.toHaveBeenCalled()
  })

  it('纳入进行中关不掉：取消置灰、Esc 不关，失败的错误才有地方显示', async () => {
    let fail: (e: unknown) => void = () => {}
    const append = vi.fn(
      () =>
        new Promise<void>((_, reject) => {
          fail = reject
        }),
    )
    const onClose = vi.fn()
    render(
      <SvnExtensionsDialog
        current={['.cs']}
        preview={vi.fn().mockResolvedValue(preview())}
        append={append}
        onClose={onClose}
      />,
    )
    type('.md')
    fireEvent.click(button('预览'))
    await waitFor(() => expect(button('纳入')).toBeTruthy())
    fireEvent.click(button('纳入'))
    await waitFor(() => expect(button('正在纳入…')).toBeTruthy())
    expect(button('取消').disabled).toBe(true)
    // 输入框也锁住：改一个字预览就作废，「正在纳入…」会变回置灰的「预览」
    expect((screen.getByLabelText(/要追加的扩展名/) as HTMLInputElement).disabled).toBe(true)
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).not.toHaveBeenCalled()
    fail({ code: 'io', message: '下面的文件没能还原' })
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('没能还原'))
    expect(button('取消').disabled).toBe(false)
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(onClose).toHaveBeenCalled()
  })

  it('读不出现在的清单时显示原因，预览置灰', () => {
    render(
      <SvnExtensionsDialog
        current={null}
        loadError="上一次纳入扩展名没有收尾"
        preview={vi.fn()}
        append={vi.fn()}
        onClose={vi.fn()}
      />,
    )
    type('.md')
    expect(screen.getByRole('alert').textContent).toContain('没有收尾')
    expect(screen.queryByText(/读取中/)).toBeNull()
    expect(button('预览').disabled).toBe(true)
  })
})
