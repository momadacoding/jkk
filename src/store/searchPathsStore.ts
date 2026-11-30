import { useEffect, useMemo, useRef, useState } from 'react'
import type { PathLookup } from '../engine/commitSearch'
import { samePath } from '../engine/path'
import {
  chunk,
  GIT_PATH_BATCH,
  IDLE_SEARCH_PATHS,
  missingGitOids,
  missingSvnRevs,
  shortPathError,
  SVN_PATH_BATCH,
  type SearchPathStatus,
} from '../engine/searchPaths'
import type { CommitNode } from '../engine/types'
import { readCommitPaths, svnFetchLogPaths, svnReadLogPaths, type RevPaths } from './repoStore'

/** 一个仓库的已读结果。换仓库就整份换掉：SVN revision 号只在一个仓库里有意义。 */
interface Session {
  path: string
  git: Map<string, readonly string[]>
  svn: Map<number, readonly string[]>
  triedGit: Set<string>
  triedSvn: Set<number>
  truncated: number
  running: boolean
  /** 跑着的时候图上又多了行：跑完再来一轮。 */
  dirty: boolean
  /** 补拉失败过就不再联网：连不上服务器时每多出一行就再等一次超时，没有意义。 */
  svnOffline: boolean
}

function newSession(path: string): Session {
  return {
    path,
    git: new Map(),
    svn: new Map(),
    triedGit: new Set(),
    triedSvn: new Set(),
    truncated: 0,
    running: false,
    dirty: false,
    svnOffline: false,
  }
}

export interface SearchPaths {
  /** 已读到的路径。只有读到新的一批时才换引用，搜索索引据此重建。 */
  lookup: PathLookup
  status: SearchPathStatus
}

/**
 * 搜索时按需读提交图上每一行的改动路径（设计 `2026-11-30-graph-search-by-path-design.md` §4.2–4.3）。
 *
 * - 只在 `searching` 时读，不在加载图时读；
 * - git 提交每批 200 个读本地；SVN 先读本地路径文件，没有的再从服务器每批 100 个补；
 * - 同一时间只跑一轮，跑着时图上多出的行等这一轮结束再补；试过的不再试；
 * - 写回前比对仓库路径（`samePath`，同 `refreshSvnBranchesBehind`）：读的时候切走了就丢掉结果。
 */
export function useSearchPaths(
  repoPath: string,
  commits: readonly CommitNode[],
  searching: boolean,
  isSvn: boolean,
): SearchPaths {
  const session = useRef<Session>(newSession(repoPath))
  if (!samePath(session.current.path, repoPath)) session.current = newSession(repoPath)
  const commitsRef = useRef(commits)
  commitsRef.current = commits
  const [version, setVersion] = useState(0)
  const [status, setStatus] = useState<SearchPathStatus>(IDLE_SEARCH_PATHS)

  useEffect(() => {
    if (!searching) return
    const s = session.current
    if (s.running) {
      s.dirty = true
      return
    }
    // 当前会话还是不是这个仓库的：切仓库后旧的一轮读回来的东西不能写进新仓库
    const live = () => session.current === s
    // 值没变就返回原对象：每轮收尾都会 patch 一次，换成新对象会让上层重渲染、effect 再跑一轮
    const patch = (p: Partial<SearchPathStatus>) => {
      if (!live()) return
      setStatus((old) => {
        const changed = (Object.keys(p) as (keyof SearchPathStatus)[]).some((k) => old[k] !== p[k])
        return changed ? { ...old, ...p } : old
      })
    }
    const takeSvn = (rows: RevPaths[]) => {
      for (const r of rows) {
        s.svn.set(r.rev, r.paths)
        if (r.truncated) s.truncated += 1
      }
      if (rows.length > 0 && live()) setVersion((v) => v + 1)
    }
    const run = async () => {
      s.running = true
      try {
        do {
          s.dirty = false
          const gitTodo = missingGitOids(commitsRef.current, s.git, s.triedGit)
          if (gitTodo.length > 0) patch({ loadingGit: true })
          for (const batch of chunk(gitTodo, GIT_PATH_BATCH)) {
            for (const o of batch) s.triedGit.add(o)
            try {
              const rows = await readCommitPaths(s.path, batch)
              if (!live()) return
              for (const r of rows) {
                s.git.set(r.oid, r.paths)
                if (r.truncated) s.truncated += 1
              }
              if (rows.length > 0) setVersion((v) => v + 1)
            } catch (err) {
              console.warn('读提交的改动文件失败，这一批只按文本搜：', err)
              patch({ gitError: shortPathError(err) })
            }
          }
          patch({ loadingGit: false, truncated: s.truncated })

          if (!isSvn) continue
          const svnTodo = missingSvnRevs(commitsRef.current, s.svn, s.triedSvn)
          if (svnTodo.length === 0) continue
          // 先读本地：不联网，有的直接用
          try {
            const rows = await svnReadLogPaths(s.path, svnTodo)
            if (!live()) return
            takeSvn(rows)
          } catch (err) {
            console.warn('读本地的 SVN 改动文件失败，改从服务器补：', err)
          }
          if (s.svnOffline) {
            // 不再联网：本地也没有的就算试过了，免得每多一行都把它们再读一遍
            for (const r of svnTodo) s.triedSvn.add(r)
            continue
          }
          const remote = svnTodo.filter((r) => !s.svn.has(r))
          let left = remote.length
          for (const batch of chunk(remote, SVN_PATH_BATCH)) {
            patch({ svnFetching: left })
            for (const r of batch) s.triedSvn.add(r)
            try {
              const rows = await svnFetchLogPaths(s.path, batch)
              if (!live()) return
              takeSvn(rows)
            } catch (err) {
              s.svnOffline = true
              console.warn('从服务器补 SVN 改动文件失败，本次不再联网：', err)
              patch({ svnError: shortPathError(err) })
              break
            }
            left -= batch.length
          }
          patch({ svnFetching: 0, truncated: s.truncated })
        } while (s.dirty && live())
      } finally {
        s.running = false
        patch({ loadingGit: false, svnFetching: 0 })
      }
    }
    void run()
  }, [searching, commits, repoPath, isSvn])

  // 换仓库：状态回到空闲
  useEffect(() => {
    setStatus(IDLE_SEARCH_PATHS)
    setVersion((v) => v + 1)
  }, [repoPath])

  const current = session.current
  // Map 是原地改的，依赖里的 version 只为在读到新一批时换一个引用，让搜索索引重建
  const lookup = useMemo<PathLookup>(
    () => ({ git: current.git, svn: current.svn }),
    [current, version],
  )
  return { lookup, status }
}
