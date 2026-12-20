// TS 版（src/engine）与 Rust 版（gpui/view）提交图布局的逐行对照：车道、分支归属、连线。
// 用法见 gpui/view/parity/README.md。文件名不带 .test：根目录的 vitest 没有 include，带了会被 pnpm test 收进去
import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, it } from 'vitest'
import { computeLayout } from '../../../src/engine/layout'
import { computePaths } from '../../../src/engine/paths'
import { computeLaneBranches, formatLaneBranch } from '../../../src/engine/laneBranch'
import { withWorkdirRow } from '../../../src/engine/workdir'

const ROOT = join(__dirname, '../../..')
const EXE = join(ROOT, 'gpui/target/release/examples/layout_dump.exe')
const DIR = join(ROOT, 'gpui/target/parity')
mkdirSync(DIR, { recursive: true })

type Dump = { head: string | null; commits: { id: string; parents: string[] }[]; refs: any[]; rust: { lanes: number[]; laneBranch: (string | null)[]; segments: any[] } }

function tsSide(d: Dump) {
  const commits = withWorkdirRow(d.commits.map((c) => ({ ...c, author: '', time: 0, message: '' })), d.head)
  const rows = computeLayout(commits, d.refs)
  const lb = computeLaneBranches(commits, d.refs)
  const segments = computePaths(rows, 28, 20).flatMap((p) =>
    p.segments.map((s) => [Number(p.id.slice(5)), s.x1, s.y1, s.x2, s.y2, s.curve, s.cornerAtTop, s.dashed]))
  return {
    lanes: rows.map((r) => r.lane),
    laneBranch: commits.map((c) => { const b = lb.get(c.id); return b ? formatLaneBranch(b) : null }),
    segments,
  }
}

function compare(name: string, d: Dump) {
  const ts = tsSide(d)
  const firstDiff = ts.lanes.findIndex((l, i) => l !== d.rust.lanes[i])
  expect(firstDiff, `${name} 车道第一处不一致在第 ${firstDiff} 行`).toBe(-1)
  expect(d.rust.lanes.length).toBe(ts.lanes.length)
  expect(d.rust.laneBranch, `${name} 分支归属`).toEqual(ts.laneBranch)
  expect(d.rust.segments, `${name} 连线`).toEqual(ts.segments)
  return { rows: ts.lanes.length, maxLane: Math.max(...ts.lanes), segs: ts.segments.length }
}

// ---- 随机图 ----
function rng(seed: number) {
  let s = seed >>> 0
  return () => { s = (s * 1664525 + 1013904223) >>> 0; return s / 2 ** 32 }
}

function randomGraph(seed: number, n: number) {
  const r = rng(seed)
  const pick = <T,>(a: T[]) => a[Math.floor(r() * a.length)]
  type C = { id: string; parents: string[]; by: string }
  const made: C[] = []
  const tips = new Map<string, string>() // 分支名 → tip
  const svn = seed % 3 === 0
  let svnRev = 0
  const add = (branch: string, parents: string[]) => {
    const id = `c${made.length}`
    made.push({ id, parents, by: branch }); tips.set(branch, id); return id
  }
  add('master', [])
  if (svn) { svnRev = 1; made[0].id = 'svn:1'; tips.set('master', 'svn:1') }
  for (let i = 1; i < n; i++) {
    const x = r()
    const names = [...tips.keys()]
    if (svn && x < 0.12) {
      svnRev++
      const id = `svn:${svnRev}`
      made.push({ id, parents: [tips.get('master')!], by: 'master' }); tips.set('master', id)
    } else if (x < 0.3) {
      const from = pick(made.slice(Math.max(0, made.length - 40)))
      add(`b${i}`, [from.id])
    } else if (x < 0.75 || names.length < 2) {
      const b = pick(names); add(b, [tips.get(b)!])
    } else if (x < 0.92) {
      const a = pick(names), b = pick(names)
      if (a !== b) { add(a, [tips.get(a)!, tips.get(b)!]); if (r() < 0.5) tips.delete(b) }
    } else if (names.length > 3) {
      const b = pick(names); if (b !== 'master') tips.delete(b) // 删分支：只留提交
    }
  }
  const commits = made.slice().reverse().map(({ id, parents }) => ({ id, parents }))
  const refs: any[] = []
  const ref = (name: string, hash: string, kind: string, extra: any = {}) =>
    refs.push({ name, hash, kind, ahead: null, behind: null, madeHere: [], ...extra })
  for (const [b, tip] of tips) {
    if (r() < 0.75) {
      const madeHere = made.filter((c) => c.by === b && r() < 0.6).map((c) => c.id)
      if (r() < 0.1) madeHere.push('gone-oid')
      ref(`refs/heads/${b}`, tip, 'branch', { madeHere })
    }
    if (r() < 0.4) {
      // 远程分支：有时与本地同一提交，有时在更老的提交上
      const older = made.find((c) => c.by === b && r() < 0.3)?.id ?? tip
      ref(`refs/remotes/origin/${b}`, r() < 0.5 ? tip : older, 'remote')
    }
  }
  if (r() < 0.5) ref('refs/tags/v1', pick(made).id, 'tag')
  ref('refs/heads/stale', 'not-in-graph', 'branch')
  const head = r() < 0.15 ? null : pick(made).id
  if (head) ref('HEAD', head, 'head')
  return { head, commits, refs }
}

it('本仓库自身的历史（只读）', () => {
  const out = join(DIR, 'self.json')
  execFileSync(EXE, [ROOT, out])
  console.log('self', compare('self', JSON.parse(readFileSync(out, 'utf8'))))
})

it('随机图 200 组', () => {
  const stats: any[] = []
  for (let seed = 1; seed <= 200; seed++) {
    const n = seed <= 190 ? 20 + (seed * 37) % 400 : 50000
    const input = join(DIR, `in-${seed}.json`), out = join(DIR, `out-${seed}.json`)
    writeFileSync(input, JSON.stringify(randomGraph(seed, n)))
    execFileSync(EXE, ['--from-json', input, out])
    stats.push(compare(`seed ${seed}`, JSON.parse(readFileSync(out, 'utf8'))))
  }
  const big = stats.slice(190)
  console.log('random', stats.length, 'maxLane', Math.max(...stats.map((s) => s.maxLane)), 'big', JSON.stringify(big[0]))
})
