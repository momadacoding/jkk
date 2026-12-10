import { describe, expect, it } from 'vitest'
import { createAttentionTracker, describeAttention } from '@/engine/attention'

const blocked = (...entries: [string, string][]) =>
  new Map(entries.map(([path, reason]) => [path, { path, reason }]))

describe('describeAttention（使用报告 9.5）', () => {
  it('没有被挡下的仓库：没有提醒', () => {
    expect(describeAttention(blocked())).toBeNull()
  })

  it('一个仓库：仓库名 + 原因，仓库名保留大小写', () => {
    expect(describeAttention(blocked(['D:\\work\\ProjA', '重放有冲突（A.lua）']))).toBe(
      'ProjA 没有自动跟进：重放有冲突（A.lua）',
    )
  })

  it('几个仓库：写个数和名字，原因太长放不下，点开窗口看', () => {
    expect(describeAttention(blocked(['C:/a/ProjA', 'x'], ['C:/b/ProjB', 'y']))).toBe(
      '2 个仓库没有自动跟进：ProjA、ProjB',
    )
  })

  it('同名的仓库（同一个工程的几份工作副本）多带一级目录，分得出是哪个（独立 review 第 8 条）', () => {
    expect(
      describeAttention(blocked(['D:/trunk/ProjA', 'x'], ['D:\\branches\\x\\ProjA', 'y'])),
    ).toBe('2 个仓库没有自动跟进：trunk/ProjA、x/ProjA')
  })

  it('只有一个被挡下，但开着同名的别的仓库：名字照样只写一级（同名只在被挡下的几个之间比）', () => {
    expect(describeAttention(blocked(['D:/trunk/ProjA', '冲突']))).toBe('ProjA 没有自动跟进：冲突')
  })
})

/** 记下每次发给后端的 (原因, 要不要闪)。 */
function tracked() {
  const sent: [string | null, boolean][] = []
  const tracker = createAttentionTracker((reason, flash) => sent.push([reason, flash]))
  return { sent, tracker }
}

describe('createAttentionTracker', () => {
  it('第一次被挡下：挂提醒并闪一次', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/wc/ProjA', '重放有冲突')
    expect(sent).toEqual([['ProjA 没有自动跟进：重放有冲突', true]])
  })

  it('同一个原因重复上报（组件重新渲染）：不再发', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/wc/ProjA', '重放有冲突')
    tracker.report('C:/wc/ProjA', '重放有冲突')
    expect(sent).toHaveLength(1)
  })

  it('原因换了：再闪一次，那是一件新的事', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/wc/ProjA', '重放有冲突')
    tracker.report('C:/wc/ProjA', '没能向服务器核对新基线')
    expect(sent.at(-1)).toEqual(['ProjA 没有自动跟进：没能向服务器核对新基线', true])
  })

  it('原因没了（跟进了、条件变了）：撤掉，不闪', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/wc/ProjA', '重放有冲突')
    tracker.report('C:/wc/ProjA', null)
    expect(sent.at(-1)).toEqual([null, false])
  })

  it('从来没挂过：上报「没有」不发任何东西', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/wc/ProjA', null)
    tracker.report('C:/wc/ProjA', '')
    tracker.report('C:/wc/ProjA', '   ')
    expect(sent).toEqual([])
  })

  it('路径写法不同（大小写、反斜杠、尾部斜杠）算同一个仓库', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:\\WC\\ProjA', '重放有冲突')
    tracker.report('c:/wc/proja/', null)
    expect(sent.at(-1)).toEqual([null, false])
  })

  it('几个仓库时其中一个换了原因：汇总文字不变，也要再闪一次（独立 review 第 3 条）', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/a/ProjA', '重放有冲突')
    tracker.report('C:/b/ProjB', 'y')
    const before = sent.length
    tracker.report('C:/a/ProjA', '没能向服务器核对新基线')
    expect(sent.slice(before)).toEqual([['2 个仓库没有自动跟进：ProjA、ProjB', true]])
  })

  it('两个标签各有原因：一个撤了，另一个的提醒还在，不为剩下的那个再闪', () => {
    const { sent, tracker } = tracked()
    tracker.report('C:/a/ProjA', 'x')
    tracker.report('C:/b/ProjB', 'y')
    expect(sent.at(-1)).toEqual(['2 个仓库没有自动跟进：ProjA、ProjB', true])
    tracker.report('C:/a/ProjA', null)
    expect(sent.at(-1)).toEqual(['ProjB 没有自动跟进：y', false])
    tracker.report('C:/b/ProjB', null)
    expect(sent.at(-1)).toEqual([null, false])
  })
})
