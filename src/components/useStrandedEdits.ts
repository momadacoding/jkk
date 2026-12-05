import { useEffect, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { svnSyncStrandedEdits } from '../store/repoStore'
import { createSingleFlight } from '../engine/singleFlight'
import { samePath } from '../engine/path'
import { nextStrandedEdits, type StrandedEdits } from '../engine/syncRecovery'

/**
 * 更新停在恢复框上时，有没有别的程序在改 git 管的文件（设计 2026-12-05 §5.5）。`path` 为 null 时
 * 不查（没有恢复框）。
 *
 * 这时同步锁放开、监听没挂起，`repo-changed` 照常来（后端已去抖）。框一打开查一次，之后每来一次查一次，
 * 同一时间只跑一轮（`createSingleFlight`：跑着时又来的等这一轮完再补跑）。同步正在进行时后端返回空，
 * 提醒暂时收起，「继续」失败后的那次 `repo-changed` 再查回来。
 */
export function useStrandedEdits(path: string | null): StrandedEdits | null {
  const [edits, setEdits] = useState<StrandedEdits | null>(null)
  useEffect(() => {
    setEdits(null)
    if (!path) return
    let alive = true
    const flights = createSingleFlight()
    const check = () => {
      void flights
        .run('stranded-edits', () => svnSyncStrandedEdits(path))
        .then((files) => {
          if (alive) setEdits((prev) => nextStrandedEdits(prev, files, Date.now()))
        })
        // 查不了只是少一句提醒，「继续」时 S4 照旧拦下并说清原因。上一次的结果留着：
        // 一次读失败（比如撞上 TortoiseSVN 的写锁）不代表那个程序停了
        .catch((err) => console.warn('查停住期间的改动失败：', err))
    }
    check()
    let unlisten: (() => void) | undefined
    void listen<string>('repo-changed', (e) => {
      if (samePath(e.payload, path)) check()
    }).then((fn) => {
      if (alive) unlisten = fn
      else fn()
    })
    return () => {
      alive = false
      unlisten?.()
    }
  }, [path])
  return edits
}
