import { describe, expect, it } from 'vitest'
import { openAncestors } from '@/engine/fileTree'

describe('openAncestors', () => {
  it('去掉文件的各级上层目录，别的收起目录不动', () => {
    const collapsed = new Set(['src', 'src/sub', 'lib'])
    expect([...openAncestors(collapsed, 'src/sub/b.ts')]).toEqual(['lib'])
  })

  it('Windows 反斜杠路径：目录 key 是正斜杠，照样对得上', () => {
    const collapsed = new Set(['src', 'src/sub'])
    expect([...openAncestors(collapsed, 'src\\sub\\b.ts')]).toEqual([])
  })

  it('没有要展开的上层目录时返回同一个集合（不触发多余的重渲染）', () => {
    const collapsed = new Set(['lib'])
    expect(openAncestors(collapsed, 'src/b.ts')).toBe(collapsed)
    expect(openAncestors(collapsed, 'b.ts')).toBe(collapsed)
  })

  it('不修改入参', () => {
    const collapsed = new Set(['src'])
    openAncestors(collapsed, 'src/b.ts')
    expect([...collapsed]).toEqual(['src'])
  })
})
