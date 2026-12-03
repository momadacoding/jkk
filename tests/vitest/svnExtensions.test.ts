import { describe, expect, it } from 'vitest'
import {
  blockingLabel,
  parseExtensionsInput,
  previewLines,
  type ExtensionsPreview,
} from '@/engine/svnExtensions'

const empty = { total: 0, paths: [] }

function preview(over: Partial<ExtensionsPreview> = {}): ExtensionsPreview {
  return {
    current: ['.cs'],
    added: ['.md'],
    files: 0,
    modified: empty,
    svnAdded: empty,
    unversioned: 0,
    blocking: empty,
    ...over,
  }
}

describe('parseExtensionsInput', () => {
  it('英文逗号、中文逗号、顿号、分号、空白都能分隔', () => {
    expect(parseExtensionsInput('.md, .json，.txt、.xml；.yml\n.ini  .cfg')).toEqual([
      '.md',
      '.json',
      '.txt',
      '.xml',
      '.yml',
      '.ini',
      '.cfg',
    ])
  })

  it('没写句点的补上，*.md 当成 .md', () => {
    expect(parseExtensionsInput('md *.json cs.meta')).toEqual(['.md', '.json', '.cs.meta'])
  })

  it('同一批里大小写不同的重复只留第一个，空输入得到空列表', () => {
    expect(parseExtensionsInput('.md .MD md')).toEqual(['.md'])
    expect(parseExtensionsInput('  ， 、 ')).toEqual([])
  })

  it('单独一个 * 原样交给后端，由它说明为什么不收', () => {
    expect(parseExtensionsInput('*')).toEqual(['*'])
  })

  it('全角字符不在这里改写，交给后端报出是哪个字符', () => {
    expect(parseExtensionsInput('．md')).toEqual(['.．md'])
  })
})

describe('previewLines', () => {
  it('没有文件时说明以后新建的也会纳入', () => {
    expect(previewLines(preview())).toEqual([
      '白名单目录里现在没有扩展名为 .md 的文件。纳入之后，新建的这类文件会出现在「本地改动」里。',
    ])
  })

  it('分别说明本地改过的、已 svn add 的、不在 SVN 里的会怎么出现', () => {
    const lines = previewLines(
      preview({
        added: ['.md', '.json'],
        files: 12,
        modified: { total: 3, paths: ['a.md'] },
        svnAdded: { total: 2, paths: ['b.md'] },
        unversioned: 4,
      }),
    )
    expect(lines).toEqual([
      '会纳入 12 个文件（白名单目录里扩展名为 .md、.json 的）。',
      '其中 3 个你本地改过：纳入后出现在「本地改动」里，可以提交到分支、再交付。',
      '2 个已 svn add 还没提交：纳入后显示成新文件。',
      '4 个不在 SVN 里：纳入后显示成新文件（未跟踪），git 不认 svn:ignore。',
    ])
  })

  it('全部是 SVN 里干净的文件时只说总数', () => {
    expect(previewLines(preview({ files: 5 }))).toEqual([
      '会纳入 5 个文件（白名单目录里扩展名为 .md 的）。',
    ])
  })
})

describe('blockingLabel', () => {
  it('把 SVN 状态翻成中文，认不出的原样显示', () => {
    expect(blockingLabel('deleted')).toBe('已删除')
    expect(blockingLabel('missing')).toBe('丢失')
    expect(blockingLabel('replaced')).toBe('已替换')
    expect(blockingLabel('conflicted')).toBe('冲突')
    expect(blockingLabel('obstructed')).toBe('被占用')
    expect(blockingLabel('incomplete')).toBe('没更新完')
    expect(blockingLabel('weird')).toBe('weird')
  })
})
