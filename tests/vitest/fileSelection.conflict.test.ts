import { describe, expect, it } from 'vitest'
import { changesRows, firstConflictSelection } from '@/engine/fileSelection'
import type { FileChange, FileStatus, StatusData } from '@/engine/types'

const file = (path: string, status: FileStatus): FileChange => ({
  path, status, additions: 0, deletions: 0,
})

const status = (unstaged: FileChange[], staged: FileChange[] = []): StatusData => ({ staged, unstaged })

describe('firstConflictSelection（第 50 条：点横幅跳到第一个冲突文件）', () => {
  it('选中 Unstaged 里显示在最上面的冲突文件，锚点同一行', () => {
    const s = status([
      file('a.txt', 'modified'),
      file('z.txt', 'conflicted'),
      file('m.txt', 'conflicted'),
    ])
    expect(firstConflictSelection(s)).toEqual({ section: 'unstaged', paths: ['m.txt'], anchor: 'm.txt' })
  })

  it('按树的显示顺序：含冲突的文件夹排在同层的冲突文件前面，不是按路径字母序', () => {
    // 按路径字母序是 a.txt 在前；树里含冲突的排在同层最前（文件夹先于文件），所以 zz/ 排第一，
    // 没有冲突的 lib/ 排在冲突文件 a.txt 后面
    const s = status([
      file('a.txt', 'conflicted'),
      file('lib/x.ts', 'modified'),
      file('zz/b.ts', 'conflicted'),
    ])
    expect(changesRows(s).unstaged).toEqual(['zz/', 'zz/b.ts', 'a.txt', 'lib/', 'lib/x.ts'])
    expect(firstConflictSelection(s)?.paths).toEqual(['zz/b.ts'])
  })

  it('Windows 反斜杠路径原样保留：选中、stage、冲突查找都按 git 报上来的写法对', () => {
    const s = status([file('src\\b.ts', 'conflicted'), file('src\\a.ts', 'modified')])
    expect(firstConflictSelection(s)?.paths).toEqual(['src\\b.ts'])
  })

  it('没有冲突时为 null（横幅不可点）', () => {
    expect(firstConflictSelection(status([file('a.txt', 'modified')], [file('b.txt', 'added')]))).toBeNull()
  })

  it('两个区都空时为 null', () => {
    expect(firstConflictSelection(status([]))).toBeNull()
  })
})
