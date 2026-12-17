import { afterEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import type { AppSettingsView } from '@/engine/appSettings'
import { saveAllSettings, setShortcutRecording } from '@/store/appSettingsStore'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }))
const invokeMock = vi.mocked(invoke)

afterEach(() => invokeMock.mockReset())

/** 手动控制每次 invoke 什么时候完成，模拟后端线程池上的乱序。 */
function deferredInvokes() {
  const pending: Array<() => void> = []
  invokeMock.mockImplementation(
    () => new Promise((resolve) => { pending.push(() => resolve(undefined)) }),
  )
  return pending
}

describe('setShortcutRecording', () => {
  it('串行发送：前一次没完成，后一次不发出去', async () => {
    const pending = deferredInvokes()
    const first = setShortcutRecording(true)
    const second = setShortcutRecording(false)
    await Promise.resolve()
    await Promise.resolve()
    // 只有 true 发出去了；false 要等它完成
    expect(invokeMock.mock.calls).toEqual([['set_shortcut_recording', { recording: true }]])

    pending[0]()
    await first
    await vi.waitFor(() => expect(invokeMock).toHaveBeenCalledTimes(2))
    expect(invokeMock.mock.calls[1]).toEqual(['set_shortcut_recording', { recording: false }])
    pending[1]()
    await second
  })

  it('前一次失败不卡住后面的调用', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    invokeMock.mockRejectedValueOnce(new Error('boom')).mockResolvedValueOnce(undefined)
    await setShortcutRecording(true)
    await setShortcutRecording(false)
    expect(invokeMock.mock.calls.map(([, args]) => args)).toEqual([{ recording: true }, { recording: false }])
    expect(warn).toHaveBeenCalledTimes(1)
    warn.mockRestore()
  })
})

describe('saveAllSettings', () => {
  /** 假后端：三条命令各管各的字段，返回存下之后的全部设置；`failNext` 让某条命令失败一次。 */
  function fakeBackend() {
    const saved: AppSettingsView = {
      closeToTray: true, trayAvailable: true, showShortcut: null, shortcutError: null, defaultShortcut: 'Ctrl+Alt+J',
      svnAutoFollow: true, autoFetch: true, autoFetchMinutes: 30,
    }
    const state = { saved, failNext: null as string | null }
    invokeMock.mockImplementation(async (cmd, args) => {
      if (state.failNext === cmd) { state.failNext = null; throw new Error('写不进去') }
      const a = args as Record<string, never>
      if (cmd === 'set_svn_auto_follow') saved.svnAutoFollow = a.enabled
      if (cmd === 'set_auto_fetch') { saved.autoFetch = a.enabled; saved.autoFetchMinutes = a.minutes }
      return { ...saved }
    })
    return state
  }
  const cmds = () => invokeMock.mock.calls.map(([cmd]) => cmd)

  it('只发改了的那几条', async () => {
    fakeBackend()
    await saveAllSettings(true, null, true, { enabled: true, minutes: 30 })
    expect(cmds()).toEqual(['save_app_settings'])
    await saveAllSettings(true, null, true, { enabled: true, minutes: 15 })
    expect(cmds().slice(1)).toEqual(['save_app_settings', 'set_auto_fetch'])
  })

  // 独立 review 第 10 条：和「打开框时的值」比的话，第二次保存会以为自动跟进没改、不发，框关了、值却还是错的
  it('存到一半失败，改回来再存，落下的是最后选的', async () => {
    const b = fakeBackend()
    b.failNext = 'set_auto_fetch'
    await expect(saveAllSettings(true, null, false, { enabled: true, minutes: 15 })).rejects.toThrow()
    expect(b.saved.svnAutoFollow).toBe(false)
    await saveAllSettings(true, null, true, { enabled: true, minutes: 15 })
    expect(b.saved.svnAutoFollow).toBe(true)
    expect(b.saved.autoFetchMinutes).toBe(15)
  })
})
