// Claude Code 的 PreToolUse hook：拦下会额外触发 / 重跑 GitHub Actions 的命令（AGENTS.md §4.6）。
//
// 为什么：仓库是私有的，Actions 按分钟收费，Windows runner 还按 2 倍计。发版的正路是
// `scripts/release.ps1`：先预检、绿了才打 tag，tag 构建查到预检就跳过测试（约 45 分钟）。
// 2026-12-07 手工打了 v0.10.7 的 tag，测试落进 tag 构建、又碰上慢 runner，一次跑了约 100 分钟。
// 光写记忆和规范拦不住下一次，所以做成机器检查。
//
// 拦什么（只看 Bash / PowerShell 工具的命令文本）：
// - `git tag <v…>`：建 v 开头的 tag。release.yml 的触发条件是 tag `v*`，任何 v 开头的 tag 都算。
//   列出、删除本地 tag 不拦
// - `git push` 带 `--tags` / `--follow-tags` / `--mirror`，或推 `refs/tags/v…`，或推整个就是版本号的名字
//   （`v1.2.3`）。`vite-upgrade`、`v2-redesign` 这类分支名不拦：分支不触发 workflow（独立 review 第 1 条）。
//   已知盲区：本地恰好有一个叫 `vendor` 的 tag 时 `git push origin vendor` 推的是它，这里认不出
// - `gh workflow run`、`gh run rerun`、`gh release create`（会在远端建 tag）
// - `gh api` 打到 `/dispatches`、`/rerun`、`/rerun-failed-jobs`
//
// 不拦：`pwsh -File scripts/release.ps1 …`——脚本里的 git / gh 是它自己的子进程，hook 看不到，
// 这正是想要的。确实要绕开脚本时，由用户自己在输入框用 `!` 运行。
//
// 解析是「够用」级别的：按引号切词；引号外的 `; & | ( ) { }`、反引号、`$(` 和换行都当分隔符，
// 于是 `x=$(git …)`、`if …; then git …`、`& { git … }` 里的命令各自成段；跳过 bash heredoc 与
// PowerShell here-string 的正文；段首的 `VAR=…`、`env`、`command`、`if/then/do` 之类跳过之后看
// 第一个词。`bash -lc` / `pwsh -Command` / `-EncodedCommand` / `cmd /c` 里的命令解出来递归再看。
// 引号里的文字是数据（提交说明里提到这些命令不算）。

import { readFileSync, realpathSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const SEPARATORS = new Set([';', '&', '|', '(', ')', '{', '}', '`'])

/**
 * 按引号切词、按分隔符分段。返回 `string[][]`：每段一组词。
 *
 * - bash heredoc（引号外的 `<<WORD` / `<<'WORD'` / `<<-WORD`）：从下一行起到单独一行 `WORD` 为止跳过
 * - PowerShell here-string（行尾的 `@'` / `@"`）：到以 `'@` / `"@` 开头的行为止，整体算一个词
 */
export function splitCommands(text) {
  const segments = []
  let words = []
  let word = ''
  let inWord = false
  let quote = null
  let heredoc = null
  let hereString = null
  const endWord = () => {
    if (inWord) words.push(word)
    word = ''
    inWord = false
  }
  const endSegment = () => {
    endWord()
    if (words.length) segments.push(words)
    words = []
  }
  const lines = text.split('\n')
  for (let li = 0; li < lines.length; li++) {
    let line = lines[li]
    if (heredoc !== null) {
      if (line.replace(/^\t+/, '').trimEnd() === heredoc) heredoc = null
      continue
    }
    if (hereString !== null) {
      if (!line.startsWith(hereString + '@')) continue
      // here-string 结束：它是一个词，`'@` 之后同一行的内容照常解析
      words.push('<here-string>')
      line = line.slice(2)
      hereString = null
    }
    let pendingHeredoc = null
    for (let i = 0; i < line.length; i++) {
      const c = line[i]
      if (quote) {
        if (c === quote) quote = null
        else word += c
        continue
      }
      if ((c === "'" || c === '"') && line[i - 1] === '@' && line.slice(i + 1).trim() === '') {
        // `@'` 在行尾：PowerShell here-string 开始。去掉已经记进词里的 `@`
        word = word.slice(0, -1)
        endWord()
        hereString = c
        break
      }
      if (c === "'" || c === '"') {
        quote = c
        inWord = true
        continue
      }
      if (c === '<' && line[i + 1] === '<') {
        const m = /^<<-?\s*(['"]?)([A-Za-z_][A-Za-z0-9_]*)\1/.exec(line.slice(i))
        if (m) {
          pendingHeredoc = m[2]
          endWord()
          i += m[0].length - 1
          continue
        }
      }
      if (c === '$' && line[i + 1] === '(') {
        endSegment()
        i++
        continue
      }
      if (SEPARATORS.has(c)) {
        endSegment()
        continue
      }
      if (c === ' ' || c === '\t' || c === '\r') {
        endWord()
        continue
      }
      word += c
      inWord = true
    }
    if (hereString !== null) continue
    if (quote) {
      // 引号跨行：换行属于这个词
      word += '\n'
      continue
    }
    endSegment()
    if (pendingHeredoc) heredoc = pendingHeredoc
  }
  endSegment()
  return segments
}

/** 段首可以跳过、后面才是真正命令的词：shell 关键字与只是「再起一个命令」的包装。 */
const TRANSPARENT = new Set([
  'if', 'then', 'elif', 'else', 'fi', 'do', 'done', 'while', 'until', 'for', '!', 'time',
  'env', 'command', 'exec', 'nohup', 'sudo', 'builtin', 'xargs', 'foreach', 'foreach-object', '%',
])

/** 去掉段首的 `VAR=value`、`$env:X = …` 之外的透明词，返回从命令名开始的词。 */
function commandWords(words) {
  let i = 0
  while (i < words.length) {
    const w = words[i]
    if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(w) || TRANSPARENT.has(w.toLowerCase())) {
      i++
      continue
    }
    // `env -i …`、`xargs -n1 …` 这类包装自己的选项
    if (i > 0 && w.startsWith('-') && TRANSPARENT.has(words[i - 1].toLowerCase())) {
      i++
      continue
    }
    break
  }
  return words.slice(i)
}

/** `git.exe`、`C:\...\git.exe`、`/usr/bin/git` 都认成 `git`。 */
function baseName(word) {
  return path.basename(word.replace(/\\/g, '/')).toLowerCase().replace(/\.(exe|cmd|bat)$/, '')
}

/** git 的全局选项（`-C <dir>`、`-c k=v` 等）之后的子命令及其参数。 */
function gitSub(args) {
  let i = 0
  while (i < args.length && args[i].startsWith('-')) {
    if (['-C', '-c', '--git-dir', '--work-tree', '--namespace'].includes(args[i])) i++
    i++
  }
  return { sub: args[i], rest: args.slice(i + 1) }
}

const TAG_VALUE_FLAGS = new Set(['-m', '-F', '-u', '--message', '--file', '--local-user', '--cleanup'])
const TAG_NON_CREATE = new Set([
  '--list', '--delete', '--verify', '--contains', '--no-contains', '--points-at', '--merged',
  '--no-merged', '--sort', '--format', '--column',
])

/** `git tag` 的这个参数说明是「列出 / 删除 / 校验」而不是新建。短选项可以合写（`-ln`、`-n5`）。 */
function isNonCreateTagFlag(a) {
  if (TAG_NON_CREATE.has(a.split('=')[0])) return true
  return /^-(n\d*|[a-z]*[ldv][a-z]*\d*)$/.test(a)
}

/** 建 tag 时的名字会不会触发 release workflow（`tags: 'v*'`）。 */
const triggersRelease = (name) => /^v/.test(name)

/** push 的一个 refspec 端点是不是 release tag：显式的 `refs/tags/v…`，或整个就是版本号的名字
 *  （`v1`、`v0.10.7`、`v1.2.3-rc1`）。`v2-redesign` 这类带别的词的当分支，不拦。 */
function pushesReleaseTag(part) {
  const p = part.replace(/^\+/, '')
  if (p.startsWith('refs/tags/')) return triggersRelease(p.slice('refs/tags/'.length))
  return /^v\d+(\.\d+)*(-[0-9A-Za-z.]*\d[0-9A-Za-z.]*)?$/.test(p)
}

function checkGit(args) {
  const { sub, rest } = gitSub(args)
  if (sub === 'tag') {
    if (rest.some(isNonCreateTagFlag)) return null
    for (let i = 0; i < rest.length; i++) {
      const a = rest[i]
      if (TAG_VALUE_FLAGS.has(a)) {
        i++
        continue
      }
      if (a.startsWith('-')) continue
      return triggersRelease(a)
        ? `手工建 tag \`${a}\`：推上去就会触发 release workflow（tag \`v*\`）`
        : null
    }
    return null
  }
  if (sub === 'push') {
    for (const a of rest) {
      if (a === '--tags' || a === '--follow-tags' || a === '--mirror') {
        return `\`git push ${a}\` 会把 tag 一起推上去，触发 release workflow`
      }
      if (a.startsWith('-')) continue
      // refspec：`v1.2.3`、`refs/tags/v1`、`HEAD:refs/tags/v1`、`:v1`（删远端 tag）、`+v1`
      if (a.split(':').some((p) => p && pushesReleaseTag(p))) {
        return `\`git push … ${a}\` 推的是 release tag，会触发 release workflow`
      }
    }
  }
  return null
}

function checkGh(args) {
  const [a0, a1] = args
  if (a0 === 'workflow' && a1 === 'run') return '`gh workflow run` 会手动触发一次 workflow'
  if (a0 === 'run' && a1 === 'rerun') return '`gh run rerun` 会重跑一次 workflow'
  if (a0 === 'release' && a1 === 'create') return '`gh release create` 会在远端建 tag，触发 release workflow'
  if (a0 === 'api' && args.some((a) => /\/(dispatches|rerun|rerun-failed-jobs)\b/.test(a))) {
    return '`gh api` 调的是触发 / 重跑 workflow 的接口'
  }
  return null
}

/**
 * 包了一层 shell 时，里面要再查的命令文本；不是 shell 或没带命令时返回 `null`。
 *
 * - POSIX shell：`-c` 可以和别的短选项合写（`bash -lc`、`sh -ec`）
 * - PowerShell：参数名可以缩写（`-c`、`-Com`、`-Command`）；`-EncodedCommand`（`-e`、`-ec`、`-enc` …）
 *   是 UTF-16LE 的 base64，解出来再查
 * - cmd：`/c`、`/k`，不分大小写
 */
function innerCommand(name, args) {
  if (['bash', 'sh', 'zsh', 'dash'].includes(name)) {
    const k = args.findIndex((a) => /^-[a-z]*c[a-z]*$/i.test(a) && !a.startsWith('--'))
    return k >= 0 && k + 1 < args.length ? args[k + 1] : null
  }
  if (name === 'pwsh' || name === 'powershell') {
    for (let k = 0; k < args.length; k++) {
      const flag = args[k].toLowerCase()
      if (flag.length >= 2 && '-encodedcommand'.startsWith(flag) && flag !== '-') {
        // `-e` / `-ec` / `-en` … 都是 -EncodedCommand 的缩写
        if (k + 1 >= args.length) return null
        try {
          return Buffer.from(args[k + 1], 'base64').toString('utf16le')
        } catch {
          return null
        }
      }
      if (flag.length >= 2 && '-command'.startsWith(flag)) {
        return args.slice(k + 1).join(' ')
      }
    }
    return null
  }
  if (name === 'cmd') {
    const k = args.findIndex((a) => /^\/[ck]$/i.test(a))
    return k >= 0 ? args.slice(k + 1).join(' ') : null
  }
  return null
}

/** 一段命令文本里第一处会触发 CI 的命令的说明；没有返回 `null`。 */
export function findCiTrigger(text, depth = 0) {
  if (depth > 3) return null
  for (const seg of splitCommands(text)) {
    const words = commandWords(seg)
    if (!words.length) continue
    const name = baseName(words[0])
    const args = words.slice(1)
    let hit = null
    if (name === 'git') hit = checkGit(args)
    else if (name === 'gh') hit = checkGh(args)
    else {
      const inner = innerCommand(name, args)
      if (inner) hit = findCiTrigger(inner, depth + 1)
    }
    if (hit) return hit
  }
  return null
}

export const DENY_HINT =
  '本仓库是私有仓库，GitHub Actions 按分钟收费（Windows runner 2 倍），见 AGENTS.md §4.6。' +
  '发版只走 `pwsh -NoProfile -File scripts/release.ps1 -Version X.Y.Z -Publish`（先预检，tag 构建跳过测试）。' +
  '不要换写法绕过；确实要绕开脚本时，请用户自己在输入框用 `!` 运行这条命令。'

/** hook 的处理：输入是 Claude Code 传来的 JSON，返回要打印的 JSON 字符串；放行时返回 `null`。 */
export function decide(input) {
  const tool = input?.tool_name
  if (tool !== 'Bash' && tool !== 'PowerShell') return null
  const command = input?.tool_input?.command
  if (typeof command !== 'string') return null
  const hit = findCiTrigger(command)
  if (!hit) return null
  return JSON.stringify({
    hookSpecificOutput: {
      hookEventName: 'PreToolUse',
      permissionDecision: 'deny',
      permissionDecisionReason: `${hit}。${DENY_HINT}`,
    },
  })
}

function main() {
  let input
  try {
    input = JSON.parse(readFileSync(0, 'utf8'))
  } catch (e) {
    // 读不懂输入时放行：一个坏掉的守卫不该把所有命令都挡住
    process.stderr.write(`ci-guard: 读不懂 hook 输入，放行：${e}\n`)
    return 0
  }
  const out = decide(input)
  if (out) process.stdout.write(out + '\n')
  return 0
}

/** 是不是被直接运行（而不是被测试 import）。两边都取真实路径再比：项目目录经 junction、
 *  符号链接或 8.3 短路径进来时，`argv[1]` 与 `import.meta.url` 字面不同（独立 review 第 5 条）。 */
function isMain() {
  if (!process.argv[1]) return false
  try {
    const norm = (p) => {
      const r = realpathSync.native(p)
      return process.platform === 'win32' ? r.toLowerCase() : r
    }
    return norm(process.argv[1]) === norm(fileURLToPath(import.meta.url))
  } catch {
    return false
  }
}

if (isMain()) process.exitCode = main()
