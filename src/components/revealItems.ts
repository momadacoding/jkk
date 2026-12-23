import type { MenuItem } from './ContextMenu'

export const REVEAL_LABEL = '在文件管理器中打开'

/**
 * 文件右键菜单里的「在文件管理器中打开」。只对右键点中的那一项，不跟随多选。
 *
 * 不传 `reveal` 时一项都不加（组件单独挂载、测试）。工作区里已经没有的文件不置灰：
 * 后端会改为打开离它最近的、还在的文件夹。
 */
export function revealItems(reveal: ((file: string) => void) | undefined, file: string): MenuItem[] {
  return reveal ? [{ label: REVEAL_LABEL, onSelect: () => reveal(file) }] : []
}
