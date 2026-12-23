import { toErrorMessage } from '../engine/errors'
import type { FeedbackStore } from './feedbackStore'

export interface RestoreStashRequest {
  path: string
  oid: string
  message: string
  fb: FeedbackStore
  /** 后端 `stash_store`。 */
  store: (args: { path: string; oid: string; message: string }) => Promise<unknown>
  /** 放回之后重读 stash 列表。 */
  refresh: () => Promise<void>
}

/**
 * 删 stash 之后的「撤销」。
 *
 * 失败在提示里报、并留着「重试」，不走顶部红条：oid 只记在这条提示里，提示没了就只能 `git fsck`；
 * 标签关掉之后红条也没人看得到（PR 266 独立 review 第 2 条）。只要仓库路径，不依赖标签还开着。
 */
export async function restoreStash(r: RestoreStashRequest): Promise<void> {
  const { path, oid, message, fb } = r
  try {
    await fb.track('恢复 stash', () => r.store({ path, oid, message }), {
      scope: path,
      ok: '已恢复，放回了 stash 列表最上面',
    })
  } catch (err) {
    fb.toast({
      tone: 'error',
      text: `没能恢复 stash：${toErrorMessage(err)}`,
      sub: message,
      scope: path,
      action: { label: '重试', standalone: true, run: () => void restoreStash(r) },
    })
    return
  }
  // 刷新失败不算没恢复：说成失败的话，重试会放回两条。列表下次刷新时会对上
  await r.refresh().catch(() => {})
}
