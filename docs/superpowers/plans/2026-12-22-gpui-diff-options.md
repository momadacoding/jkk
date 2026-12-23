# GPUI 迁移阶段 1c 补充：diff 工具栏

> 规格：`docs/superpowers/specs/2026-12-19-gpui-migration-design.md`。用户试用 1c 后指出 diff 功能不完备，所以把原定阶段 2 的 diff 工具栏提前到 1d 之前。
> 实现日志：[2026-12-22-gpui-diff-options-decisions.md](2026-12-22-gpui-diff-options-decisions.md)

**目标**：提交详情的 diff 有 Tauri 版 `DiffView` 工具栏的全部开关，取值、默认值、档位与说明文字一致。

**结构**：判断逻辑放 `jkk-view`（`gpui/view/src/diff/`），与 `src/engine/diff{Prefs,Eol,Split}.ts` 对应；绘制和读取放 `gpui/app`。不改引擎。

| Task | 产出 | 验证 |
|---|---|---|
| 1 开关与存档 | `diff/prefs.rs` | 对应 `diffPrefs.test.ts` |
| 2 忽略换行符 | `diff/eol.rs` | 对应 `diffEol.test.ts` |
| 3 显示不可见字符 | `diff/invisible.rs`，`patch.rs` 接上 | 标记后能逐字还原 |
| 4 准备 diff 时按开关处理 | `app/src/prepare.rs` | 真实 fixture 仓库 |
| 5 工具栏、重读、存盘 | `app/src/{detail,prefs_file}.rs` | 真实窗口截图 |
| 6 验证与 review | 日志 | `gpui/` 三项检查、独立 review |

**重点防的输入**：整个文件从 LF 换成 CRLF；只补了末尾换行；源文件里本来就有 `·` `→`；坏的或旧的存档；大提交（只列文件）；开关调成读不出来时还能调回去；读取途中连续切换开关。

**不做**：工作区文件列表与 File Tree 页（阶段 2），外部 diff、右键菜单、文件历史（阶段 3），语法高亮（Tauri 版也没有，需要新依赖）。
