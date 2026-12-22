import { expect, test } from '@playwright/test'

// 按组提交框里保存 LuaJIT 路径失败：设置行在右栏的滚动区里，上面还有警告，错误挂在它下面。
// 不滚过去的话错误落在右栏可视区外，看起来像点了「保存」什么都没发生（2026-12-22 Windows 实机）
for (const size of [
  { width: 800, height: 600 },
  { width: 800, height: 400 },
]) {
  test(`保存 LuaJIT 失败时错误就在眼前 @ ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size)
    await page.goto('/tests/layout/harness.html?scenario=group-commit-luajit-long')
    await page.locator('.gc-luajit .gc-link').click()
    const save = page.locator('.gc-luajit-edit button.primary')
    // 实机的位置：设置行正好停在可视区底边，错误出在它下面
    await save.evaluate((e) => e.scrollIntoView({ block: 'end' }))
    await save.click()
    const error = page.locator('.gc-luajit .dlg-warning')
    await expect(error).toBeAttached()
    // 按滚动容器裁剪后的可见部分算，不只看在不在窗口里
    await expect(error).toBeInViewport()
  })
}
