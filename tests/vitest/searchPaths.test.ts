import { describe, expect, it } from 'vitest'
import {
  chunk,
  IDLE_SEARCH_PATHS,
  missingGitOids,
  missingSvnRevs,
  searchPathNote,
  shortPathError,
} from '@/engine/searchPaths'
import type { CommitNode } from '@/engine/types'

function commit(id: string, extra: Partial<CommitNode> = {}): CommitNode {
  return { id, parents: [], author: 'A', time: 0, message: 'm', ...extra }
}

describe('missingGitOids', () => {
  const delivered = commit('d1')
  const commits = [
    commit('g1'),
    commit('svn:5', { vcs: 'svn', svnRev: 5, deliveredFrom: [delivered, commit('g1')] }),
    commit('g2'),
  ]

  it('git 行与已交付提交，按行序去重；svn 节点的 id 不算', () => {
    expect(missingGitOids(commits, new Map(), new Set())).toEqual(['g1', 'd1', 'g2'])
  })

  it('已经有路径、或已经试过的不再给', () => {
    expect(missingGitOids(commits, new Map([['g1', []]]), new Set(['d1']))).toEqual(['g2'])
  })

  it('空图：空列表', () => {
    expect(missingGitOids([], new Map(), new Set())).toEqual([])
  })
})

describe('missingSvnRevs', () => {
  it('只取 svn 节点的 revision，去重、跳过已有和试过的', () => {
    const commits = [
      commit('svn:9', { vcs: 'svn', svnRev: 9 }),
      commit('g'),
      commit('svn:7', { vcs: 'svn', svnRev: 7 }),
      commit('svn:3', { vcs: 'svn', svnRev: 3 }),
      commit('svn:9b', { vcs: 'svn', svnRev: 9 }),
      commit('svn:x', { vcs: 'svn' }),
    ]
    expect(missingSvnRevs(commits, new Map([[7, []]]), new Set([3]))).toEqual([9])
  })
})

describe('chunk', () => {
  it('按大小切，最后一批可以不满', () => {
    expect(chunk([1, 2, 3, 4, 5], 2)).toEqual([[1, 2], [3, 4], [5]])
    expect(chunk([], 2)).toEqual([])
    expect(chunk([1, 2], 0)).toEqual([[1], [2]])
  })
})

describe('shortPathError', () => {
  it('连不上服务器、没有权限各给一句话，不把 svn 原文整段塞进搜索栏', () => {
    const offline = {
      code: 'svn_cli',
      message: "svn: E170013: Unable to connect to a repository at URL 'file:///x'\r\nsvn: E180001: Unable to open repository\r\n",
    }
    expect(shortPathError(offline)).toBe('连不上 SVN 服务器')
    expect(shortPathError({ code: 'svn_cli', message: 'svn: E170001: Authorization failed' })).toBe('SVN 账号没登录成功，或没有读权限')
    // http 拒绝、svnserve 登录失败都先报一行 E170013
    for (const code of ['E175013', 'E170001', 'E215004']) {
      const message = `svn: E170013: Unable to connect to a repository at URL 'https://x/svn'\nsvn: ${code}: x`
      expect(shortPathError({ code: 'svn_cli', message })).toBe('SVN 账号没登录成功，或没有读权限')
    }
  })

  it('其余的取第一行、去掉 code 前缀，过长截断', () => {
    expect(shortPathError({ code: 'git_cli', message: 'fatal: bad object deadbeef\nmore' })).toBe('fatal: bad object deadbeef')
    expect(shortPathError('x'.repeat(200))).toBe(`${'x'.repeat(80)}…`)
    expect(shortPathError(null)).toBe('null')
  })
})

describe('searchPathNote', () => {
  it('空闲时不说话', () => {
    expect(searchPathNote(IDLE_SEARCH_PATHS)).toBeNull()
  })

  it('加载、补拉、失败、截断各一句，用分号连起来', () => {
    expect(searchPathNote({ ...IDLE_SEARCH_PATHS, loadingGit: true, svnFetching: 12 })).toBe(
      '正在读取改动文件…；正在从服务器补 12 个 SVN 提交的改动文件…',
    )
    expect(searchPathNote({ ...IDLE_SEARCH_PATHS, svnError: '连不上服务器', truncated: 2 })).toBe(
      'SVN 提交的改动文件没补到（连不上服务器）；2 个提交只存了部分文件',
    )
  })
})
