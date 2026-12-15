import { invoke } from './ipc'
import type { AutoFetchStatus } from '../engine/autoFetch'

/**
 * 问后端这个仓库要不要自动 Fetch（后端 `auto_fetch(path)`）。到期时后端当场跑完一次 fetch 才返回，
 * 可能要几秒到一分钟；没到期、关着、没有远程时马上返回。
 */
export function checkAutoFetch(path: string): Promise<AutoFetchStatus> {
  return invoke<AutoFetchStatus>('auto_fetch', { path })
}
