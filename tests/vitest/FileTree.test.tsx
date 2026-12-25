// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { cleanup, render } from '@testing-library/react'
import { FileTree } from '@/components/FileTree'
import { buildFileTree } from '@/engine/fileTree'

afterEach(cleanup)

/** 图标前面有几个占位元素：每个都占宽度，同层的行数目不同，图标和名字就对不齐。 */
function leadingCount(row: Element): number {
  return Array.from(row.children).findIndex((el) => el.classList.contains('ft-icon'))
}

describe('FileTree 同层对齐', () => {
  it('没有状态的文件（整仓文件树）与同层文件夹的图标前占位相同', () => {
    const nodes = buildFileTree([
      { path: 'src/a.ts', status: null },
      { path: 'README.md', status: null },
    ])
    const { container } = render(
      <FileTree nodes={nodes} selectedPath={null} onSelect={() => {}} defaultOpen={false} />,
    )
    const dir = container.querySelector<HTMLElement>('.ft-dir')!
    const file = container.querySelector<HTMLElement>('.ft-file')!

    expect(file.style.paddingLeft).toBe(dir.style.paddingLeft)
    expect(leadingCount(dir)).toBe(1)
    expect(leadingCount(file)).toBe(1)
  })

  it('有状态的文件（Changes 页）仍显示角标', () => {
    const nodes = buildFileTree([{ path: 'README.md', status: 'modified' }])
    const { container } = render(<FileTree nodes={nodes} selectedPath={null} onSelect={() => {}} />)

    expect(container.querySelector('.ft-file .ft-badge.modified')?.textContent).toBe('M')
  })
})
