import { describe, expect, it } from 'vitest'
import { decide, findCiTrigger, splitCommands } from '../../scripts/ci-guard.mjs'

const hit = (cmd: string) => findCiTrigger(cmd) as string | null

describe('ci-guard：会触发 CI 的命令要拦下', () => {
  it.each([
    'git tag v0.10.7',
    'git tag -a v0.10.7 -m "release"',
    'git -C C:/repo tag v1.0.0',
    'git push origin v0.10.7',
    'git push origin refs/tags/v0.10.7',
    'git push origin HEAD:refs/tags/v1',
    'git push origin :v0.10.6',
    'git push --tags',
    'git push origin master --follow-tags',
    'git push --mirror origin',
    'gh workflow run release.yml --ref master',
    'gh run rerun 47669064547',
    'gh run rerun 47669064547 --failed',
    'gh release create v0.10.8 --generate-notes',
    'gh api -X POST repos/o/r/actions/workflows/release.yml/dispatches -f ref=master',
    'gh api -X POST repos/o/r/actions/runs/1/rerun-failed-jobs',
  ])('%s', (cmd) => {
    expect(hit(cmd)).not.toBeNull()
  })

  it.each([
    // 复合命令里藏在后面
    'git add -A && git commit -m x && git tag v1.2.3',
    'cd repo; git push origin v1.2.3',
    // PowerShell 的写法
    '& git tag v1.2.3',
    '$(git push origin v1.2.3)',
    "& 'C:\\Program Files\\Git\\cmd\\git.exe' push --tags",
    '/usr/bin/git tag v1',
    // 换一层壳
    'bash -c "git push --tags"',
    "pwsh -NoProfile -Command 'gh workflow run release.yml'",
    'cmd /c git tag v9',
    // 带环境变量前缀
    'GIT_TRACE=1 git push origin v1',
  ])('%s', (cmd) => {
    expect(hit(cmd)).not.toBeNull()
  })

  // 独立 review 第 2、3、4 条：这些写法原来都放过去了
  it.each([
    'if true; then git push --tags; fi',
    'out=$(git push origin v1)',
    'env GIT_TRACE=1 git tag v1',
    'env -i git tag v1',
    'command git push --tags',
    'echo $(git tag v1)',
    'echo `git tag v1`',
    '& { git push --tags }',
    'if ($true) { git tag v1 }',
    'for t in a; do git push origin v1; done',
    'git commit -m "see <<EOF style"\ngit push --tags',
    'bash -lc "git push --tags"',
    'sh -ec "git tag v1"',
    'pwsh -Com "gh workflow run release.yml"',
    'CMD /C gh run rerun 1',
    'git push origin refs/tags/vendor-1',
    'git tag vendor-snapshot',
  ])('%s', (cmd) => {
    expect(hit(cmd)).not.toBeNull()
  })

  it('PowerShell -EncodedCommand 解出来再查', () => {
    const enc = Buffer.from('git push --tags', 'utf16le').toString('base64')
    expect(hit(`pwsh -NoProfile -EncodedCommand ${enc}`)).not.toBeNull()
    expect(hit(`powershell -enc ${enc}`)).not.toBeNull()
    const ok = Buffer.from('git status', 'utf16le').toString('base64')
    expect(hit(`pwsh -e ${ok}`)).toBeNull()
  })
})

describe('ci-guard：正常命令放行', () => {
  it.each([
    'pwsh -NoProfile -File scripts/release.ps1 -Version 0.10.8 -Publish',
    'pwsh -NoProfile -File scripts/release.ps1 -Version 0.10.8 -DryRun',
    'git push origin master',
    'git push -u origin worktree-foo',
    'git push --force-with-lease origin worktree-foo',
    'git tag',
    'git tag -l "v0.10.*"',
    'git tag --sort=-creatordate',
    'git tag --contains HEAD',
    'git tag -d v0.10.7',
    // 不是 v 开头的 tag 不触发 release workflow
    'git tag backup-before-rebase',
    'gh run list --workflow release.yml',
    'gh run view 47669064547 --log',
    'gh run watch 47669064547 --exit-status',
    'gh release view v0.10.7',
    'gh release edit v0.10.7 --draft=false',
    'gh pr create --draft --title x --body y',
    'gh api repos/o/r/actions/runs',
    'git log --oneline -3',
    // 独立 review 第 1 条：v 开头的普通分支不触发 workflow
    'git push -u origin vite-upgrade',
    'git push origin HEAD:verify-fix',
    'git push --force-with-lease origin +v2-redesign',
    // 第 6 条：合写的短选项、-n<num> 只是列出
    'git tag -n5 "v0.*"',
    'git tag -ln v0.10.*',
    // 第 8 条：非 v 的 tag 走 refs/tags/ 也不触发
    'git push origin refs/tags/backup-1',
    // 包了一层 shell、里面是正常命令
    'bash -lc "git status"',
    'pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/release.ps1 -Version 0.10.8',
    'cmd /c git log -1',
    'git rev-parse HEAD@{1}',
  ])('%s', (cmd) => {
    expect(hit(cmd)).toBeNull()
  })

  it('PowerShell here-string 里的撇号和文字不算命令（独立 review 第 7 条）', () => {
    const cmd = ["git commit -m @'", "it's done", 'git push --tags is bad', "'@", 'git log -1'].join('\n')
    expect(hit(cmd)).toBeNull()
    expect(hit(cmd + '\ngit tag v3')).not.toBeNull()
    // here-string 结束那一行后面接的命令照查
    expect(hit(["gh pr create --body @'", 'x', "'@; git push --tags"].join('\n'))).not.toBeNull()
  })

  it('提交说明、echo 里提到这些词不算', () => {
    expect(hit('git commit -m "发版不要手工 git tag v1，也别 git push --tags"')).toBeNull()
    expect(hit("echo 'gh workflow run release.yml'")).toBeNull()
    expect(hit('gh pr create --body "以后先 gh run rerun 再说"')).toBeNull()
  })

  it('heredoc 正文是数据，不是命令', () => {
    const cmd = [
      "git commit -q -F - <<'EOF'",
      'fix: x',
      '',
      'git push --tags',
      'gh workflow run release.yml',
      'EOF',
      'git log --oneline -1',
    ].join('\n')
    expect(hit(cmd)).toBeNull()
    // heredoc 结束之后的命令照查
    expect(hit(cmd + '\ngit push origin v2')).not.toBeNull()
  })

  it('跨行的引号整体是一个词', () => {
    expect(splitCommands('git commit -m "a\ngit tag v1"')).toEqual([['git', 'commit', '-m', 'a\ngit tag v1']])
    expect(hit('git commit -m "a\ngit tag v1"')).toBeNull()
  })
})

describe('ci-guard：hook 输入输出', () => {
  it('拦下时给出 deny 和理由', () => {
    const out = decide({ tool_name: 'Bash', tool_input: { command: 'git push origin v1' } })
    const parsed = JSON.parse(out as string)
    expect(parsed.hookSpecificOutput.hookEventName).toBe('PreToolUse')
    expect(parsed.hookSpecificOutput.permissionDecision).toBe('deny')
    expect(parsed.hookSpecificOutput.permissionDecisionReason).toContain('scripts/release.ps1')
  })

  it('PowerShell 工具同样拦', () => {
    expect(decide({ tool_name: 'PowerShell', tool_input: { command: 'git tag v1' } })).not.toBeNull()
  })

  it('别的工具、缺字段、放行的命令都不输出', () => {
    expect(decide({ tool_name: 'Write', tool_input: { content: 'git tag v1' } })).toBeNull()
    expect(decide({ tool_name: 'Bash', tool_input: {} })).toBeNull()
    expect(decide({})).toBeNull()
    expect(decide(null)).toBeNull()
    expect(decide({ tool_name: 'Bash', tool_input: { command: 'git status' } })).toBeNull()
  })
})
