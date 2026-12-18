// 用 git fast-import 造一个大提交量的性能 fixture 仓库（只给 GUI 原型测量用）。
//
// 用法：node scripts/make-git-perf-fixture.mjs <目标目录> [提交数，默认 50000]
//
// 形态：master 主线 + 最多 8 条同时存活的特性分支，分支会合并回主线，
// 让 commit graph 出现多条 lane 和合并线。提交说明中英混排，用来看 CJK 渲染。
// 最后一个提交大改 src/big_table.rs（3000 行删 + 3000 行增），给 diff 视图用。
// 同一提交数下输出是确定的（固定种子的伪随机数）。
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync } from 'node:fs';
import { resolve } from 'node:path';

const [, , targetArg, countArg] = process.argv;
if (!targetArg) {
  console.error('用法：node scripts/make-git-perf-fixture.mjs <目标目录> [提交数]');
  process.exit(2);
}
const target = resolve(targetArg);
const total = Number(countArg ?? 50000);
if (!Number.isInteger(total) || total < 100) {
  console.error(`提交数必须是 ≥100 的整数，收到：${countArg}`);
  process.exit(2);
}
if (existsSync(target)) {
  // 不覆盖已有目录：防止误指到真实仓库
  console.error(`目标已存在，拒绝覆盖：${target}`);
  process.exit(1);
}

/** 固定种子的 mulberry32，保证可复现 */
function rng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = rng(20261218);
const pick = (arr) => arr[Math.floor(rand() * arr.length)];

const VERBS = ['fix', 'feat', 'refactor', 'perf', 'docs', 'test', 'chore'];
const SCOPES = ['graph', 'diff', 'branch', 'stash', 'worktree', 'toolbar', 'engine'];
const ZH = [
  '修复滚动时 lane 错位',
  '提交图在合并处多画了一条线',
  '暂存区选中多个文件后右键菜单失效',
  '大文件 diff 打开很慢',
  '分支列表按最近使用排序',
  '中文路径在状态栏显示成乱码',
  '统一错误提示的文案',
];
const EN = [
  'handle empty pathspec',
  'cache layout between refreshes',
  'avoid double invoke on focus',
  'support detached HEAD',
  'tidy up imports',
];

function message(i) {
  const head = `${pick(VERBS)}(${pick(SCOPES)}): ${rand() < 0.6 ? pick(ZH) : pick(EN)} ${i}`;
  return rand() < 0.3 ? `${head}\n\n- What: 调整 ${pick(SCOPES)} 的实现\n- Why: 复现于第 ${i} 次提交\n` : `${head}\n`;
}

/** 生成 Rust 风格的大文件，供 diff 视图做语法高亮 */
function bigTable(variant) {
  const lines = [];
  lines.push('// 自动生成的查找表（fixture）', 'pub struct Entry { pub id: u32, pub name: &\'static str, pub weight: f64 }', '');
  lines.push('pub const TABLE: &[Entry] = &[');
  for (let i = 0; i < 6000; i += 1) {
    // variant 1 时改动一半的行（偶数行），diff 约 3000 删 + 3000 增
    const changed = variant === 1 && i % 2 === 0;
    const weight = changed ? (i * 1.5).toFixed(2) : (i * 0.5).toFixed(2);
    const name = changed ? `"条目_${i}_v2"` : `"entry_${i}"`;
    lines.push(`    Entry { id: ${i}, name: ${name}, weight: ${weight} }, // ${changed ? '已调整权重' : 'original'}`);
  }
  lines.push('];', '');
  return `${lines.join('\n')}\n`;
}

mkdirSync(target, { recursive: true });

// 去掉所有 GIT_* 环境变量：在 git hook 或某些 IDE 任务里 GIT_DIR / GIT_WORK_TREE / GIT_INDEX_FILE
// 可能已被设置，那样下面的 init / fast-import / checkout -f 会打到那个真实仓库上，而不是新目录
const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.toUpperCase().startsWith('GIT_')));

const run = (args, opts = {}) =>
  new Promise((ok, fail) => {
    const p = spawn('git', args, {
      cwd: target,
      env,
      stdio: [opts.stdin ? 'pipe' : 'inherit', opts.capture ? 'pipe' : 'inherit', 'inherit'],
    });
    let out = '';
    p.stdout?.on('data', (d) => (out += d));
    p.on('error', fail);
    p.on('exit', (code) => (code === 0 ? ok(out) : fail(new Error(`git ${args.join(' ')} 退出码 ${code}`))));
    if (opts.stdin) {
      // git 中途退出时 stdin 会 EPIPE，交给上面的 exit 码去报错，而不是让脚本崩溃
      p.stdin.on('error', () => {});
      opts.stdin(p.stdin);
    }
  });

await run(['init', '-q', '-b', 'master']);
// 写入前再确认一次：git 认的仓库就是刚建的这个目录
const gitDir = resolve((await run(['rev-parse', '--absolute-git-dir'], { capture: true })).trim());
if (gitDir.toLowerCase() !== resolve(target, '.git').toLowerCase()) {
  console.error(`git 仓库位置不对，拒绝写入：期望 ${resolve(target, '.git')}，实际 ${gitDir}`);
  process.exit(1);
}

const chunks = [];
const enc = new TextEncoder();
const data = (s) => {
  const bytes = enc.encode(s);
  chunks.push(`data ${bytes.length}\n`, s, '\n');
};

let mark = 0;
let time = 1700000000;
let mainTip = 0;
/** 存活的特性分支：{ name, tip } */
const features = [];
let featureSeq = 0;

function commit(ref, parents, msg, files) {
  mark += 1;
  time += 60 + Math.floor(rand() * 3600);
  const who = pick(['alice', 'bob', 'carol', 'dave']);
  chunks.push(`commit ${ref}\nmark :${mark}\n`);
  chunks.push(`author ${who} <${who}@example.com> ${time} +0800\n`);
  chunks.push(`committer ${who} <${who}@example.com> ${time} +0800\n`);
  data(msg);
  if (parents[0]) chunks.push(`from :${parents[0]}\n`);
  for (const p of parents.slice(1)) chunks.push(`merge :${p}\n`);
  for (const [path, content] of files) {
    chunks.push(`M 100644 inline ${path}\n`);
    data(content);
  }
  return mark;
}

const smallFile = (i) => [`src/mod_${i % 200}.rs`, `// rev ${i}\npub fn f${i % 200}() -> u32 { ${i} }\n`];

mainTip = commit('refs/heads/master', [], 'chore: 初始化仓库\n', [['src/big_table.rs', bigTable(0)], ['README.md', '# fixture\n']]);

for (let i = 1; i < total - 1; i += 1) {
  const r = rand();
  if (r < 0.08 && features.length < 8) {
    featureSeq += 1;
    const name = `feature/f${featureSeq}`;
    const tip = commit(`refs/heads/${name}`, [mainTip], message(i), [smallFile(i)]);
    features.push({ name, tip });
  } else if (r < 0.16 && features.length > 0) {
    const idx = Math.floor(rand() * features.length);
    const [f] = features.splice(idx, 1);
    mainTip = commit('refs/heads/master', [mainTip, f.tip], `Merge branch '${f.name}'\n`, [smallFile(i)]);
  } else if (r < 0.6 && features.length > 0) {
    const f = pick(features);
    f.tip = commit(`refs/heads/${f.name}`, [f.tip], message(i), [smallFile(i)]);
  } else {
    mainTip = commit('refs/heads/master', [mainTip], message(i), [smallFile(i)]);
  }
}
mainTip = commit('refs/heads/master', [mainTip], 'perf(engine): 重排查找表权重（大 diff 测试用）\n', [['src/big_table.rs', bigTable(1)]]);

console.log(`写入 ${mark} 个提交，${features.length} 条未合并分支 → ${target}`);
await run(['fast-import', '--quiet'], {
  stdin: (stdin) => {
    for (const c of chunks) stdin.write(c);
    stdin.end();
  },
});
await run(['checkout', '-q', '-f', 'master']);
console.log('完成');
