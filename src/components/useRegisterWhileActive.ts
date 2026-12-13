import { useEffect } from 'react'

/**
 * 只在 `active` 时把 `value` 登记给 `register`，不再活动或卸载时登记 null。
 *
 * 用于命令面板：App 让所有仓库标签保持挂载，面板只该看到当前活动那个标签的分支和命令。
 * 切标签时旧标签的注销和新标签的登记落在同一次提交里，React 先跑完所有 effect 的清理
 * 再跑新的 effect，所以最后留下的总是新标签。
 */
export function useRegisterWhileActive<T>(
  active: boolean,
  register: ((value: T | null) => void) | undefined,
  value: T,
): void {
  useEffect(() => {
    if (!active || !register) return
    register(value)
    return () => register(null)
  }, [active, register, value])
}
