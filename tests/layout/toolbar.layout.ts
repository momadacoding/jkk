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
// 一点就点到了旁边那个。jsdom 不做布局，只能在这里真量
test('按住 Ctrl 前后，Fetch / Pull / Push / Stash 位置和宽度都不变', async ({ page }) => {
  await page.setViewportSize({ width: 800, height: 600 })
  await page.goto('/tests/layout/harness.html?scenario=toolbar-ctrl')
  await expect(page.locator('[data-action="stash"]')).toBeVisible()

  const before = await rects(page)
  // 鼠标停在 Pull 正中，再按住 Ctrl：变体文字出现，鼠标下面仍是 Pull
  const pull = page.locator('[data-action="pull"]')
  await pull.hover()
  await page.keyboard.down('Control')
  // 等 Ctrl 状态真的渲染出来。不能用 toHaveText：两种文字一直都在 DOM 里（隐藏的那份占位），
  // 它在按下 Ctrl 之前就成立，量到的会是按下之前的位置
  await expect(pull).toHaveClass(/\bvariant\b/)
  await expect(page.getByRole('button', { name: /^Pull \(rebase\)/ })).toBeVisible()
  const after = await rects(page)
  const box = (await pull.boundingBox())!
  const hit = await page.evaluate(
    ({ x, y }) => document.elementFromPoint(x, y)?.closest('[data-action]')?.getAttribute('data-action'),
    { x: box.x + box.width / 2, y: box.y + box.height / 2 },
  )
  await page.keyboard.up('Control')

  expect(after).toEqual(before)
  expect(hit).toBe('pull')
})
