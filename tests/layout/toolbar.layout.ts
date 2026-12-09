import { expect, test, type Page } from '@playwright/test'

/** 四个 git 按钮的位置与大小。 */
function rects(page: Page) {
  return page.evaluate(() =>
    ['fetch', 'pull', 'push', 'stash'].map((a) => {
      const r = document.querySelector(`[data-action="${a}"]`)!.getBoundingClientRect()
      return { a, left: r.left, width: r.width }
    }),
  )
}

// 用户报的问题：鼠标停在一个按钮上，按住 Ctrl 后文字变长、按钮变宽、后面的按钮往右挪，
// 一点就点到了旁边那个。jsdom 不做布局，只能在这里真量；顺带用真实的 Ctrl+点击
// 确认跑的是变体（变体只看点击事件的 ctrlKey，按钮上看不出 Ctrl 状态）
test('鼠标停在 Pull 上按住 Ctrl：四个按钮不动，点下去是 Pull (rebase)', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 })
  await page.goto('/tests/layout/harness.html?scenario=toolbar-ctrl')
  await expect(page.locator('[data-action="stash"]')).toBeVisible()

  const before = await rects(page)
  const pull = page.locator('[data-action="pull"]')
  await pull.hover()
  await page.keyboard.down('Control')
  const after = await rects(page)
  // 不挪鼠标，就在原地点下去
  await page.mouse.down()
  await page.mouse.up()
  await page.keyboard.up('Control')

  expect(after).toEqual(before)
  await expect
    .poll(() => page.evaluate(() => (window as unknown as { __toolbarRuns?: unknown[] }).__toolbarRuns))
    .toEqual([{ command: 'pull', args: { rebase: true } }])
})
