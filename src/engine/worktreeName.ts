/**
 * 新建 worktree 时用户起的名字（计划 2026-12-22-ui-feedback Task 6）。
 *
 * 名字会成为 `<主仓库>/.worktrees/<名字>` 的目录名，`git worktree add` 不带 `-b` 时还会用它当
 * 新分支名（`$(basename <path>)`）。所以它得同时是安全的单级目录名和合法的分支名：不带路径分隔、
 * 不能是 `.` / `..`、不带 Windows 文件名禁用的字符、不带 git 分支名禁用的写法。
 * 原来「+」不问名字，直接建 `wt-<时间戳>`，建完才知道叫什么。
 */

/**
 * 不合法时返回原因（给人看），合法返回 null。`taken` 是已有 worktree 的目录名，`branches` 是本地
 * 分支名（不带 `refs/heads/`）：和已有分支同名时 `git worktree add` 会检出那条分支而不是新建，
 * 它若已在别处检出还会直接失败，与框里说的「建一条同名分支」不符。
 */
export function worktreeNameProblem(
  raw: string,
  taken: readonly string[] = [],
  branches: readonly string[] = [],
): string | null {
  const name = raw.trim()
  if (name === '') return '名字不能为空。'
  if (/[\\/]/.test(name)) return '名字里不能有 / 或 \\，它只是 .worktrees 下的一级目录。'
  if (name.startsWith('.') || name.startsWith('-')) return '名字不能以 . 或 - 开头。'
  // Windows 文件名禁用字符 + git 分支名禁用字符（git check-ref-format）+ 空白
  if (/[\s<>:"|?*~^[\]\x00-\x1f\x7f]/.test(name)) return '名字里不能有空格或 < > : " | ? * ~ ^ [ ] 这些字符。'
  if (name.includes('..') || name.includes('@{')) return '名字里不能有 .. 或 @{。'
  if (name.endsWith('.') || name.toLowerCase().endsWith('.lock')) return '名字不能以 . 或 .lock 结尾。'
  if (name.length > 100) return '名字太长了，100 个字符以内。'
  // git 不收的分支名：`@` 单独一个，`HEAD` 会被当成提交检出成游离 HEAD
  if (name === '@' || name.toUpperCase() === 'HEAD') return `${name} 不能当分支名，换一个。`
  // Windows 保留的设备名，带不带扩展名都不能当目录名
  if (/^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\..*)?$/i.test(name)) return `${name} 是 Windows 保留的名字，换一个。`
  const lower = name.toLowerCase()
  // Windows 上目录名不分大小写：已有 Foo 时再建 foo 会撞上
  if (taken.some((t) => t.toLowerCase() === lower)) return `已经有一个叫 ${name} 的 worktree 了。`
  if (branches.some((b) => b.toLowerCase() === lower)) return `已经有一条叫 ${name} 的分支了，换一个名字。`
  return null
}

/** 预填的名字：原来自动起的那种，用户直接回车也能建。 */
export function defaultWorktreeName(now: number): string {
  return `wt-${now}`
}
