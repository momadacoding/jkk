# svn 子进程生命周期（GitHub 第 205 条）— 实现日志

没有单独的计划文件：范围在 2026-12-06 的对话里逐条定下（见下方「范围」），本文件同时充当计划与决策记录。

## 范围（2026-12-06 对话定下）

| Task | 内容 |
|---|---|
| T1 | `engine/proc.rs` 起的 svn / git 子进程放进全局 Job Object（kill-on-close）；外部工具（BC、编辑器、TortoiseSVN）不进 |
| T2 | 后台服务器核对的 `svn ls -R` 加 10 分钟超时，超时记「未核对」，不报错 |
| T3 | 子进程计时日志加「调用点」字段；fixture 里尝试复现两条刷新入口并发跑同一条 `svn status`。复现了就修，没复现就在 issue 留言、issue 保持打开 |

## 进度总账

| Task | 状态 | 产出文件 | 验证 |
|---|---|---|---|
| T1 | 完成 | `src-tauri/src/engine/proc.rs`、`src-tauri/src/engine/svn_cli.rs`、`src-tauri/Cargo.toml`、`src-tauri/tests/proc_app_job.rs` | `cargo test --test proc_app_job` 3 passed（含对照组）；`svn_cli` 单测 `only_read_only_subcommands_end_with_the_app` |
| T2 | 完成 | `src-tauri/src/engine/svn_server_set.rs`、`svn_cli::run_svn_targets_deadline`、`src-tauri/tests/svn_server_set.rs` | `cargo test --test svn_server_set` 21 passed |
| T3 | 完成（复现了，修复留到后续，见下） | `svn_cli::Running`、`perf::ProcTimer::start` 的 `caller` | `svn_cli` 单测 2 条（登记 / 真 svn 并发）；`pnpm tauri dev` 打开 svn-20k fixture，warn 记到 11 次 |

全量 Rust：`cargo test --lib` 261 passed；132 个测试二进制分 12 批（`-j 2 --test-threads=4`）跑完，
唯一失败是 `no_console_window::every_output_goes_through_the_timed_wrapper`（新加的 spawn 没进允许表），
已修，并发现 `#[cfg(test)]` 放在文件前部会让该扫描提前停止，已改。

## 决策条目

### T1 子进程进 Job

**偏离计划：只放只读的 svn 子命令，不放 git、不放 svn 写操作。**
对话里定的是「proc.rs 起的 svn/git 子进程都进 Job」。动手时发现：托盘「退出」直接 `app.exit(0)`
（`desktop.rs`），不等正在跑的操作；MSI 升级时 Restart Manager 也会让 jkk 退出。kill-on-close 会把
半路的 `svn update` / `git commit` 一起杀掉，留下被锁的工作副本或 `index.lock`，比留一个孤儿进程糟得多。
这与对话第 5 问里「写操作不能杀」的理由相同，所以收窄到 `svn_cli::ends_with_app` 认的只读子命令
（info / status / ls / log / cat / diff / blame / propget / proplist / mergeinfo 及其缩写）。git 这次
不进：第 205 条看到的两个进程都是 svn，git 的只读 CLI 调用没有观察到残留，要做再按同样的白名单办。

**计划没写的坑：std 的 `Command::output()` 拿不到子进程句柄。** 要放进 Job 必须先 `spawn`。新加的
`proc::output_ending_with_app` 显式设 stdin=null、stdout/stderr=piped（与 `output()` 内部的默认一致），
再 `wait_with_output`。所有走它的调用点都没自己设 stdio（`svn_follow_mark` 设的 stdin=null 相同）。

**管不到的窗口：** spawn 到 `AssignProcessToJobObject` 之间子进程起的孙进程不在 Job 里。std 不给主线程
句柄，没法 `CREATE_SUSPENDED`；`PROC_THREAD_ATTRIBUTE_JOB_LIST` 要不稳定的 `raw_attribute`。窗口是微秒级。

**`JOB_OBJECT_LIMIT_BREAKAWAY_OK`：** 子进程若自己带 `CREATE_BREAKAWAY_FROM_JOB` 起孙进程，没有这个
标志 CreateProcess 会「拒绝访问」失败。放行它们：明确要求脱离的进程本来就不该跟着结束。

**为什么是安全的：** Job 建不起来、放不进去只记日志，子进程照常跑，退回原来的行为；进 Job 的只有只读命令，
被结束最多是这次读没读完，jkk 本身也已经在退出。`windows` crate 只加 feature（`Win32_System_JobObjects`、
`Win32_Security`），不新增 crate，`Cargo.lock` 不变。

**测试怎么证明真的结束了：** `tests/proc_app_job.rs` 把测试二进制自己当父进程再起一次，起一个 60 秒的
`ping` 后直接 `exit`。进 Job 的一组 5 秒内消失；不进的对照组 2 秒后还在——没有对照，前者通过说明不了什么。
写测试时踩到：ping 继承了 helper 的 stdout 管道句柄，外层 `output()` 会等 ping 结束（59 秒），改成读到
PID 那一行就停。

### T2 服务器清单超时

**计划没写的坑：不能直接换成 `run_svn_deadline`。** 它的 message 只留一行 `: E` 错误；一次列多个 target 时
哪个 target 列不出来只写在 `W160013` 警告行里，`failing_units` 靠完整 stderr 点名（独立 review 第 5 条，
测试 `a_depth_excluded_subtree_in_a_second_root_is_reported_under_that_root` 钉着）。新加
`run_svn_targets_deadline`：按批、带超时、非 0 退出时 message 是完整 stderr。两条 deadline 函数共用
`wait_svn_deadline`。

**超时值 10 分钟是拍的**（大仓库正常耗时没实测，第 79 条），超时经已有的 `Err → NotChecked` 分支落成
「列举 … 的服务器内容失败：等了 600 秒，SVN 服务器没有响应」。测试用 `audit_server_set_within` 传 0 超时，
并以同仓库正常超时下是 `Matched` 作对照。

### T3 并发的同一条 `svn status`

**偏离计划：证据写常规日志，不只写性能日志。** `--perf` 平时不开，第 205 条的证据来自日常使用时的进程
列表。所以新加 `svn_cli::Running`：只读 svn 起来时登记（工作目录 + 参数），同一条还在跑时再起一次就
`log::warn!`，写出两边的调用点（`#[track_caller]` 一路传到业务代码）、线程、先起那条已跑多久。性能
记录的 `proc` 条目也加了 `caller`。只记不拦：后到的可能就是要读此刻的状态（R3c），顶替会被骗过。

**复现：复现了。** 2026-12-07 用 `pnpm tauri dev`（隔离 identifier）打开 `perf-fixtures/svn-20k/wc`，
不做任何操作，打开标签后 2～4 秒内新加的 warn 记了 11 次：`svn status --xml`（`svn_wc.rs:114`）、
`svn info --xml`（`svn_wc.rs:78`）、`svn status -v --no-ignore …`（`svn_dirty.rs:102`），还有一次
`svn ls -R`。临时加 backtrace（未提交）看到的入口：

| 重复的命令 | 起它的 Tauri 命令 |
|---|---|
| `svn status --xml`（`enumerate_wcs` 找 external） | `svn_fetch_log`、`svn_read_log`（`repo_uuid` 与 `log_targets` 各一次）、`svn_server_audit` |

根因：打开标签 / 刷新时前端并发调用几条互相独立的 SVN 命令，每条都先 `svn_wc::enumerate_wcs`，发出
逐字相同的 `svn status --xml` / `svn info`；`with_scan_cache` 只在单个线程里有效，跨命令不共用。公司机器上
一遍 status 约 4 秒（2026-11-07 报告 3.4 节），于是两条叠在一起，与第 205 条「7 秒内两个参数相同的
`svn status`」吻合。dev 窗口开着 React StrictMode，effect 会跑两遍，`svn_fetch_log` 出现 3 次里可能有
dev 才有的份；不同命令之间的重叠不受它影响。

**偏离计划：复现了但这次不修。** 对话里定的是「复现了就在同一个 PR 修」。修法有多条路，影响面不清（AGENTS.md §3
要求先给方案）：

| 方案 | 做法 | 风险 |
|---|---|---|
| A | `enumerate_wcs` 跨线程 single-flight：同一条还在跑时，后到的等它、共用结果 | 后到的拿到的是它开始之前读的布局。同步流程在 `svn update` 之后要读新布局，后台那条若是 update 之前起的、且没登记 `background_read`，会把旧布局交给同步流程，要逐个入口论证 |
| B | 进程内按 wc.db 时间戳缓存 `enumerate_wcs` 的结果 | 嵌套 external 的 wc.db 要先枚举才知道，键取不全 |
| C | 前端把打开标签时的几条 SVN 读串起来，或合成一条命令 | 改动在前端编排，命令各自的刷新时机都要重排 |

这几条只是多花时间、不会残留，也不锁工作副本；先把证据和方案留在第 205 条里，issue 保持打开。

## 独立 review（`/code-review high`，2026-12-07）

无高危。7 条处理如下：

| 条 | 问题 | 处理 |
|---|---|---|
| 1 | svn+ssh 超时时只结束 svn.exe，ssh 与两条读管道的线程留下，每次重试多一份 | **未修，留后续**：属原有 `run_svn_deadline` 的行为（Task 0 已记「未实测」），没有 svn+ssh fixture 验不了；要么每条带超时的命令单独一个嵌套 Job、到点 `TerminateJobObject`，要么按父 PID 结束子孙。记进第 205 条 |
| 2 | `svn_health::excluded_files_at_floor` 的 `svn ls -R` 仍无超时 | **未修，留后续**：原有问题；它在持锁流程里，加超时会改变体检的结论口径，要单独定。记进第 205 条 |
| 3 | 重复 warn 写整串参数，一行可到两万多字符 | 已修：`brief_args` 截到 200 字符并报剩余个数，补单测 |
| 4 | 测试名说「不留着进程」，实际只看结论 | 已修：改名 `…_is_not_checked_rather_than_an_error`，注明进程结束由 deadline 测试管 |
| 5 | 超时按批给，N 批等 N 倍；文案说「服务器没有响应」不准 | 已修：整条命令一个截止时间；文案改「超过 N 秒还没跑完」。按批累计的差别没有专门的测试（要造「前几批慢但成功」的服务器），靠代码审读 |
| 6 | 放进 Job 一直失败时只有 debug 日志 | 已修：第一次失败记 warn |
| 7 | `helper` 平时空跑也算通过 | 已修：`#[ignore]`，外层带 `--ignored` 起 |

review 之后重跑：`cargo fmt --check`、`cargo clippy --all-targets` 干净；`cargo test --lib svn_cli::` 12 passed；
`proc_app_job`、`svn_server_set`、`no_console_window`、`perf_log`、`svn_health` 全过。全量 132 个二进制是在
review 修改之前跑的，之后的改动只碰日志截断、带超时多 target 的截止时间、Job 失败日志和测试本身。
