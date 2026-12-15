import { useEffect, useRef, useState } from 'react'
import { AUTO_FETCH_BUSY_RETRY_MS, AUTO_FETCH_TICK_MS, sameAutoFetch, type AutoFetchStatus } from '../engine/autoFetch'
import { checkAutoFetch } from '../store/autoFetchStore'

/**
 * 后台自动 Fetch 的计时：每 [`AUTO_FETCH_TICK_MS`] 问一次后端（`checkAutoFetch`），返回最近一次的状态。
 *
 * - 挂上时不马上问：恢复会话时一排标签同时挂上，不该一启动就同时去连远程。
 * - 工具栏操作在跑（`busy`）时这一分钟跳过；后端也会挡，这里先挡掉一次没必要的 IPC。
 * - 上一次回来之后才排下一次，后端正在 fetch 时不会叠着再问。
 * - 后端答 `busy`（一次只跑一个，没轮到）时 [`AUTO_FETCH_BUSY_RETRY_MS`] 后就再问，不等满一分钟。
 * - 问失败只记日志、不改状态：命令本身报错是罕见的（参数错、仓库刚被删），每分钟弹一次红条不值得。
 *
 * 所有标签都挂载着（App 用 display:none 藏起没显示的），没显示的标签也照常计时，标签上的 ↓N 才是新的。
 */
export function useAutoFetch(path: string | null, isGit: boolean, busy: boolean): AutoFetchStatus | null {
  const [status, setStatus] = useState<AutoFetchStatus | null>(null)
  // busy 用 ref 读：放进 effect 依赖的话，每点一次工具栏按钮计时就重来一次，一直点就一直不问
  const busyRef = useRef(busy)
  busyRef.current = busy

  useEffect(() => {
    setStatus(null)
    if (!path || !isGit) return
    let disposed = false
    let timer: number | undefined
    const schedule = (ms: number) => {
      if (!disposed) timer = window.setTimeout(ask, ms)
    }
    const ask = async () => {
      let next = AUTO_FETCH_TICK_MS
      if (!busyRef.current) {
        try {
          const s = await checkAutoFetch(path)
          if (s.outcome === 'busy') next = AUTO_FETCH_BUSY_RETRY_MS
          // 内容没变就留着原来的对象：多数时候答的都一样，不必每分钟重画一次整个标签
          if (!disposed) setStatus((prev) => (sameAutoFetch(prev, s) ? prev : s))
        } catch (err) {
          console.warn('自动 Fetch 检查失败', err)
        }
      }
      schedule(next)
    }
    schedule(AUTO_FETCH_TICK_MS)
    return () => {
      disposed = true
      window.clearTimeout(timer)
    }
  }, [path, isGit])

  return status
}
