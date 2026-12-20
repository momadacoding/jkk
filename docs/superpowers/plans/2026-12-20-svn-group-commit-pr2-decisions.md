# 按组提交到 SVN（PR2：L1 + L2）实现日志

计划：`docs/superpowers/plans/2026-12-20-svn-group-commit-pr2.md`。按 AGENTS.md §2.1：进度总账每完成一个 Task 立即更新；
决策条目按 Task 分节，每节覆盖「偏离计划 / 计划的错误 / 计划没写的坑 / 为什么这么改是安全的」四类。

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| 0 实测与依赖接入 | 未开始（写计划时已在 scratch 里先测了一部分，见下） | | |
| 1 读版本与解析的公共部分 | 未开始 | | |
| 2 L1 tree-sitter | 未开始 | | |
| 3 L1 LuaJIT 与路径设置 | 未开始 | | |
| 4 L2 名字依赖 | 未开始 | | |
| 5 提交前核对警告 | 未开始 | | |
| 6 前端 | 未开始 | | |
| 7 收尾 | 未开始 | | |

## 写计划时（2026-12-20）

在 scratch 目录（不在仓库里）跑的实测，结论已写进计划的「已实测的事实」表。Task 0 要在仓库里把它们固化成测试。

- crate：tree-sitter 0.27.3、tree-sitter-lua 0.5.0、tree-sitter-c-sharp 0.25.0，Linux 上一起编过，ABI 都是 15。Windows MSVC 没测。
- tree-sitter 的错误位置：Lua 少 `end` 时 MISSING 节点在文件末尾或下一条语句，父节点起始行才是没闭合的块；C# 少 `}` 只有一个整文件范围的 ERROR。
  所以计划不承诺 C# 括号问题的精确行号。
- tree-sitter-lua 按 Lua 5.4 解析，放行 `//`、`<const>`；LuaJIT 2.1 两者都报错。LuaJIT 放行 BOM 与首行 `#!`。
- `git grep -o -w -F` 多 `-e` 一次查完，输出带匹配到的名字；没匹配退出码 1。
- 计划写完后 master 合进了 #254：引擎搬到 `src-tauri/core`（crate jkk-core）。计划里的引擎路径与加依赖的 `Cargo.toml` 已改成 core 下的。

### 偏离 spec（计划阶段就定下的，review 时逐条核对）

| 偏离 | 原因 |
|---|---|
| LuaJIT 不从 PATH 自动找（spec §6 写「默认从 PATH 找」） | L1 是硬阻断；项目不是 LuaJIT 时，PATH 上的 luajit 会把 5.3+ 写法判成错误，误拦 |
| N_U 用「T 与 HEAD 不同的文件」代替「U 改过的每个文件」 | 两者等价（HEAD = T + U），不用逐个提交列文件；仅本地的提交也自然算进 U |
| C# 也抽引用（spec 只写了 C# 定义） | S 的 C# 调 U 新加的 C# 方法是同一类依赖；与 N_U 取交集后噪音很小 |
| Lua 文件顶层 `local x = …` 算定义 | 同文件里 U 加的顶层 local 被 S 用到，拆开后变成未定义的全局 |
| L1 只报每个文件前 3 个错误 | 后面的多是同一处错误的连锁反应 |
