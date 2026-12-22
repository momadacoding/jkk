/**
 * 工具栏和分支 / stash / worktree 面板共用的「跑一条 git 写命令、再刷新」。
 *
 * 抽出来是为了能单测：两处原来都写在 `RepoTab` 的 `useCallback` 里，组件太大没法直接测。
 */

import { wasEndedByUs } from '../engine/errors'

export interface GitOpDeps {
  invoke: (cmd: string, args: Record<string, unknown>) => Promise<unknown>
  clearError: () => void
  reportError: (err: unknown) => void
}

/**
 * 命令成功就清掉顶部的错误条：它不会自己消失，上一次断网时 push 留下的错误会一直挂着，
 * 网络好了、下一次操作也成功了，它还在，看着像这次也失败了。
 *
 * 清在命令返回之后、刷新之前：刷新失败报的错是最后一个，要留在横幅上；
 * 清在命令开始前的话，长时间的 push 跑着的时候旧错误先没了，失败了又冒回来，横幅会闪一下。
 *
 * **自己不抛**：失败都交给 `reportError`，与原来两处的 `try/catch` 一致。
 *
 * 返回命令本身成没成（刷新失败不算命令失败）：调用方据此决定给不给「已完成」的提示，
 * 失败时它已经报过错，不能再说一句「已切换」（计划 2026-12-22-ui-feedback Task 2）。
 */
export async function runGitOp(
  d: GitOpDeps,
  cmd: string,
  args: Record<string, unknown>,
  refresh: () => Promise<void>,
): Promise<boolean> {
  try {
    await d.invoke(cmd, args)
  } catch (err) {
    d.reportError(err)
    // 超时或用户停止时命令可能做了一半，照样刷新。不清错误：横幅要留着说明发生了什么
    if (!wasEndedByUs(err)) return false
    try {
      await refresh()
    } catch (refreshErr) {
      d.reportError(refreshErr)
    }
    return false
  }
  d.clearError()
  try {
    await refresh()
  } catch (err) {
    d.reportError(err)
  }
  return true
}
