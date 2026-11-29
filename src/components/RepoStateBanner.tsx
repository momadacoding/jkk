interface RepoStateBannerProps {
  /** `repoStateBanner` 算好的文案 */
  text: string
  /**
   * 跳到第一个冲突文件；`null` 表示没有冲突可跳，横幅只是一段文字。
   * 有冲突时横幅是最显眼的位置，只显示数字却点不动，用户还得自己去找（第 50 条）。
   */
  onOpenConflict: (() => void) | null
}

/** merge / rebase / cherry-pick / revert 进行中的顶部横幅。 */
export function RepoStateBanner({ text, onOpenConflict }: RepoStateBannerProps) {
  if (!onOpenConflict) return <div className="banner-state">{text}</div>
  return (
    <button
      type="button"
      className="banner-state banner-state-link"
      title="打开 Local Changes，选中第一个冲突文件"
      onClick={onOpenConflict}
    >
      {text}
    </button>
  )
}
