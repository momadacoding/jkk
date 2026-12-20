use crate::error::Result;
use git2::{BranchType, Repository};
use serde::Serialize;

/// 检出了待删分支的那个 worktree。
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeTarget {
    /// worktree 目录名，界面上显示这个。
    pub name: String,
    /// 完整路径，`git worktree remove` 要用它。
    pub path: String,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DeleteInfo {
    /// 对应的远程分支简称，如 `origin/feat/x`；没有就是 None，界面上不显示勾选框。
    pub upstream: Option<String>,
    /// 上游所在的远程名，如 `origin`。删远程分支时要用。
    pub remote: Option<String>,
    /// 该分支在远程上的名字（去掉远程名前缀），如 `feat/x`。
    ///
    /// 不让前端去切 `origin/feat/x` 这个字符串：远程名本身可以带斜杠，
    /// 按第一个 `/` 切会把分支名切错。
    pub remote_branch: Option<String>,
    /// 上面那条远程分支是该远程的**默认分支**，界面不该提供「同时删远程」。
    ///
    /// 后端护栏（[`ensure_deletable_on_remote`]）会拦下这一刀，但那太晚了：
    /// 前端的删除顺序是 worktree → 远程 → 本地分支，勾选框放着不管的话用户会
    /// 先看到 worktree 目录被搬走、标签被关掉，然后才收到一句「不能删」。
    ///
    /// 判据只查本地的 `refs/remotes/<remote>/HEAD`（弹框那条路径上不能走网络），
    /// 所以是**尽力而为**：查不到就是 false，勾选框照常出现，届时由预检和护栏兜底
    /// （要连 worktree 一起删时前端先调 [`check_deletable_on_remote`]）。
    pub remote_protected: bool,
    /// 有多少提交只在这个分支上、不在 [`compared_to`](Self::compared_to) 上。
    ///
    /// 界面拿它提示「删了就找不回来」。语义对齐 `git branch -d` 的判断：
    /// 它正是在这个数不为 0 时拒绝删除。
    pub unmerged: usize,
    /// 上面那个数是拿哪个 ref 比出来的，如 `main`、`origin/main`。
    ///
    /// 必须显示出来。**不写清楚的话这个数字无从判断**：用 worktree 时主仓库的
    /// HEAD 常年停在某个不相干的地方，甚至是游离的，只说「不在当前分支上」
    /// 等于什么都没说。挑的是候选目标里落下最少的那个，见 [`merge_targets`]。
    pub compared_to: String,
    /// `unmerged` 不为 0，但分支的内容其实已经全在当前 HEAD 上了。
    ///
    /// squash merge 会把 N 个提交压成一个**全新的提交对象**，SHA 全变，于是
    /// 原分支上那几个提交确实不是 HEAD 的祖先，`unmerged` 照实报了个大于 0 的
    /// 数——数字是真的，它暗示的风险却是假的：内容早就进去了。GitHub 默认走
    /// squash 的话，每合并一个分支就要误报一次，喊到最后真有未合并提交时也不会
    /// 有人看了。
    ///
    /// 判据见 [`content_is_already_in_head`]。
    pub content_merged: bool,
    /// `content_merged` 是靠哪个已合并 PR 的合并点（`headRefOid`）证明的；
    /// 分支自己就认得出来、或根本没认出来时为 None。
    ///
    /// 本地分支落后于合并点时（别处又推了提交再合并），squash 提交对应的是合并点的
    /// 净改动，分支自己的 patch-id 对不上，只有换成合并点去比才认得出。界面据此说清
    /// 「这些提交在哪个 PR 里」，否则一句「改动已经进去了」和分支的实际内容对不上号。
    pub merged_via: Option<String>,
    /// `content_merged` 为真时，内容实际是在哪个目标上找到的，如 `main`、`feat/a`。
    ///
    /// 不一定等于 [`compared_to`](Self::compared_to)：那是报数用的、落下最少的目标，
    /// 而内容可能是在别的候选（比如当前 HEAD）上找到的。叠 PR 时尤其如此——合进
    /// `feat/a` 的 PR 不等于进了 main，界面若照 `compared_to` 说「进了 main」就是在说谎。
    pub merged_into: Option<String>,
    /// 检出了这个分支的 worktree（主工作区除外），没有就是 None。
    ///
    /// 这不是锦上添花的信息：分支被 worktree 占着时 `git branch -D` 会直接拒绝
    /// （`cannot delete branch 'x' used by worktree at '...'`），非删掉那个
    /// worktree 不可。界面据此多给一个勾选框。
    pub worktree: Option<WorktreeTarget>,
}

/// 找出这个分支在远程上的**同名副本**。
///
/// 返回值的用途只有一个：删本地分支时顺手把远程那条也删掉。所以这里要的不是
/// 「我从哪儿 pull」，而是「远程上哪条 ref 是这个分支自己」，两者不是一回事。
///
/// **不能直接采信配置的上游。** `git checkout -b <name> origin/master` 会把
/// `branch.<name>.merge` 设成 `refs/heads/master`（autoSetupMerge 的默认行为），
/// 上游因此指向主干而不是这个分支自己。真实仓库上踩过：删 `chore/release-0.4.0`
/// 时弹框提议删的是 `origin/master`，`push --delete` 真发出去了，靠 GitHub 的
/// 默认分支保护（`refusing to delete the current branch`）才没删成——起点换成
/// `origin/develop` 这类非默认分支的话，那一下会成功。
///
/// 所以上游只在**远程侧的名字和本地分支同名**时才采纳；不同名就当它没提供
/// 任何信息，落到下面扫各远程同名 ref 的兜底。兜底本身也是必要的：用
/// `git push` 而不是 `git push -u` 推上去的分支根本没有上游配置，只看上游会以为
/// 它没有远程分支，勾选框就不会出现。
fn find_remote_branch(repo: &Repository, short: &str) -> Option<(String, String, String)> {
    let full = format!("refs/heads/{short}");

    if let Ok(branch) = repo.find_branch(short, BranchType::Local) {
        if let Ok(upstream) = branch.upstream() {
            if let Ok(Some(shorthand)) = upstream.name() {
                let remote = repo
                    .branch_upstream_remote(&full)
                    .ok()
                    .and_then(|buf| buf.as_str().map(|s| s.to_string()));
                if let Some(remote) = remote {
                    // 前缀切不掉就说明这个上游根本不属于它自称的那个远程，
                    // 同样按「拿不到可信信息」处理，交给下面的兜底
                    if let Some(on_remote) = shorthand.strip_prefix(&format!("{remote}/")) {
                        if on_remote == short {
                            return Some((shorthand.to_string(), remote, on_remote.to_string()));
                        }
                    }
                }
            }
        }
    }

    for remote in repo.remotes().ok()?.iter().flatten() {
        let shorthand = format!("{remote}/{short}");
        if repo
            .find_reference(&format!("refs/remotes/{shorthand}"))
            .is_ok()
        {
            return Some((shorthand, remote.to_string(), short.to_string()));
        }
    }
    None
}

/// patch-id 兜底时最多往回扫多少个提交。
///
/// 这一步只在快路径没结论时才跑，每个提交都要算一次 diff。删一个很旧的分支时
/// `merge-base..HEAD` 可能上千，扫到底会把弹框卡住；扫不完就当作没合并，
/// 顶多多显示一次警告。
const PATCHID_SCAN_LIMIT: usize = 500;

/// 算 patch-id 用的 diff 选项：**不带上下文行**。
///
/// 这不是为了省字节，是正确性问题。patch-id 会剥掉 hunk 头里的行号，但**不剥
/// 上下文行**。squash 提交的补丁是相对「合并时的主干」算出来的，分支的净改动是
/// 相对**分叉点**算出来的；分叉之后、squash 之前主干动过的行会落进两边各自的
/// 上下文，于是增删的行一字不差，指纹却不一样——而「合并之前主干先合了别的 PR」
/// 正是 GitHub 上最普通的一天。
///
/// 真实仓库上复现过：分支改了 33 个文件，其中 32 个的补丁完全一致，只有 README
/// 因为中间那个 PR 删掉了它的一行上下文而对不上。整体指纹是全有或全无的，一个
/// 文件差一行上下文就把整个判定拖下水。压到零上下文后两边立刻一致。
///
/// 代价是判定略微放宽：同样的增删行出现在文件里的**另一个位置**也会算命中。
/// 这一项只决定警告的措辞，真正的护栏是照实报出来的 `unmerged` 数；比起每
/// squash 合并一个分支就误报一次、喊到最后没人再看，这个放宽是划算的。
fn no_context_diff() -> git2::DiffOptions {
    let mut opts = git2::DiffOptions::new();
    opts.context_lines(0);
    opts
}

/// 分支自己的那部分改动，是不是已经在当前 HEAD 上了。
///
/// **不能拿两边的整棵 tree 去比。** 那只在分支不落后于主干时才成立，而最常见的
/// 情形恰恰是「合并完主干继续往前走」——主干上随便多一个无关提交，整棵树就对
/// 不上了。实测一个已 squash 合并的分支：全树 diff 报 14 个文件有差异，全是合并
/// **之后**主干上的新工作，跟这个分支毫无关系。
///
/// 所以要问的是「分支的贡献进去了吗」，分两步：
///
/// 1. **只比分支碰过的那些路径**。便宜（不扫历史），且覆盖绝大多数「合并完就删」。
///    分支改过的文件在目标上一字不差，就说明它的活已经落地。
/// 2. 第一步不成立时才上 **patch-id**：把分支的净改动整体算一个指纹，去
///    `merge-base..目标` 里找同指纹的提交。第一步失败有两种原因——目标后来又改了
///    这些文件（其实早合并了），或者分支上有 squash 之后的新提交（真没合并）——
///    只有 patch-id 分得开。
///
/// 注意第 2 步算的是**净改动的整体指纹**，不是逐个提交比对；`git cherry` 那样
/// 逐个比对认不出 squash，因为 N 个补丁被合成了 1 个。而且这个指纹必须**在零
/// 上下文下**算，见 [`no_context_diff`]。
///
/// 任何一步出错都当作 false：这一项只决定警告用什么颜色，宁可多喊一次狼来了，
/// 也不要因为算不出来就把真正的未合并提交轻描淡写过去。
/// `deep` 为假时只跑第一步。判「没合并」要把整个扫描跑完才收工，对每个候选目标
/// 都跑一遍实测能到两秒多；深挖只留给最可能命中的那个目标，其余的用便宜的那一步
/// 兜一下就够了。
fn content_is_already_in(
    repo: &Repository,
    branch_oid: git2::Oid,
    target: git2::Oid,
    deep: bool,
) -> bool {
    (|| {
        let base = repo.merge_base(target, branch_oid).ok()?;

        let base_tree = repo.find_commit(base).ok()?.tree().ok()?;
        let branch_tree = repo.find_commit(branch_oid).ok()?.tree().ok()?;
        let head_tree = repo.find_commit(target).ok()?.tree().ok()?;

        // 分支从分叉点以来碰过哪些路径。零上下文只影响 patch-id，不影响这里要的
        // 文件清单——delta 是按文件给的，跟带几行上下文无关。
        let mut patch_opts = no_context_diff();
        let own = repo
            .diff_tree_to_tree(Some(&base_tree), Some(&branch_tree), Some(&mut patch_opts))
            .ok()?;
        if own.deltas().len() == 0 {
            return Some(true); // 分支什么都没改，删了当然不丢东西
        }
        let paths: Vec<Vec<u8>> = own
            .deltas()
            .flat_map(|d| [d.old_file().path_bytes(), d.new_file().path_bytes()])
            .flatten()
            .map(|p| p.to_vec())
            .collect();

        let mut only_own_paths = git2::DiffOptions::new();
        for p in &paths {
            only_own_paths.pathspec(p.as_slice());
        }

        // 第一步：只比这些路径
        let scoped = repo
            .diff_tree_to_tree(
                Some(&head_tree),
                Some(&branch_tree),
                Some(&mut only_own_paths),
            )
            .ok()?;
        if scoped.deltas().len() == 0 {
            return Some(true);
        }
        if !deep {
            return Some(false);
        }

        // 第二步：patch-id 兜底
        let want = own.patchid(None).ok()?;
        let mut walk = repo.revwalk().ok()?;
        walk.push(target).ok()?;
        walk.hide(base).ok()?;
        for oid in walk.take(PATCHID_SCAN_LIMIT).flatten() {
            let commit = repo.find_commit(oid).ok()?;
            // 合并提交没有单一的「这个提交改了什么」，跳过
            if commit.parent_count() != 1 {
                continue;
            }
            let parent_tree = commit.parent(0).ok()?.tree().ok()?;
            let tree = commit.tree().ok()?;

            // 先用限定路径的 diff 筛一道。要找的那个提交必定碰过分支改的文件，
            // 碰都没碰过的连算 patch-id 都不用——主干上绝大多数提交都属于这类。
            // 少了这一道筛，判「未合并」时要对 500 个提交逐个算完整 diff，
            // 实测慢到两三秒，而这恰恰是最常见的情形。
            let touched = repo
                .diff_tree_to_tree(Some(&parent_tree), Some(&tree), Some(&mut only_own_paths))
                .ok()?;
            if touched.deltas().len() == 0 {
                continue;
            }

            let diff = repo
                .diff_tree_to_tree(Some(&parent_tree), Some(&tree), Some(&mut patch_opts))
                .ok()?;
            if diff.patchid(None).ok()? == want {
                return Some(true);
            }
        }
        Some(false)
    })()
    .unwrap_or(false)
}

/// 「合并进哪里算数」的候选目标，按显示名 + commit 给出。
///
/// **不能只看 HEAD。** 实测踩过：主仓库处于游离 HEAD，停在某个功能分支的 tip 上，
/// 那个 tip 落后主干两个提交、正好缺了目标分支的 squash 合并提交，于是一个早就
/// 合并进 main 的分支被判成「有 2 个提交没合并」。数字相对 HEAD 是对的，但用户
/// 想知道的从来都是「进主干了吗」。用 worktree 的人尤其容易撞上——主仓库的 HEAD
/// 常年停在某个不相干的地方。
///
/// 候选顺序：主干（本地的默认分支优先，其次远程的），最后才是 HEAD。三个都算，
/// 取最有利的结果——只要这些活在任何一处留着，删掉分支就不丢东西。
fn merge_targets(repo: &Repository) -> Vec<(String, git2::Oid)> {
    let mut out: Vec<(String, git2::Oid)> = Vec::new();
    let mut push = |name: String, oid: git2::Oid| {
        if !out.iter().any(|(_, o)| *o == oid) {
            out.push((name, oid));
        }
    };

    // 默认分支叫什么，先问 origin/HEAD，问不到再按常见名字猜
    let default_name = repo
        .find_reference("refs/remotes/origin/HEAD")
        .ok()
        .and_then(|r| r.resolve().ok())
        .and_then(|r| r.shorthand().map(|s| s.to_string()))
        .and_then(|s| s.strip_prefix("origin/").map(|s| s.to_string()));

    let names: Vec<String> = match default_name {
        Some(n) => vec![n],
        None => vec!["main".to_string(), "master".to_string()],
    };
    for n in names {
        if let Ok(b) = repo.find_branch(&n, BranchType::Local) {
            if let Some(oid) = b.get().target() {
                push(n.clone(), oid);
            }
        }
        // 本地那条可能很久没 pull 了，远程跟踪分支一并算上
        if let Ok(b) = repo.find_branch(&format!("origin/{n}"), BranchType::Remote) {
            if let Some(oid) = b.get().target() {
                push(format!("origin/{n}"), oid);
            }
        }
    }

    if let Some(oid) = repo.head().ok().and_then(|h| h.target()) {
        let name = repo
            .head()
            .ok()
            .and_then(|h| h.shorthand().map(|s| s.to_string()))
            .unwrap_or_else(|| "HEAD".to_string());
        push(name, oid);
    }
    out
}

/// 找出检出了这个分支的 worktree。
///
/// **跳过主工作区**：它删不掉（`git worktree remove` 拒绝），给出勾选框只会
/// 是个死路。主工作区占着某个分支时让 git 的原话直接报出来更诚实。
///
/// 查不出来（`git worktree list` 失败、仓库根本没有 worktree）就当作没有：
/// 这一项只影响多不多一个勾选框，不该因为它让整个确认框打不开。
fn find_worktree(path: &str, name: &str) -> Option<WorktreeTarget> {
    crate::engine::worktree::read_worktrees(path)
        .ok()?
        .into_iter()
        .find(|w| !w.is_main && w.branch == name)
        .map(|w| WorktreeTarget {
            name: w.name,
            path: w.path,
        })
}

/// 把 `origin/feat/x` 这种完整简称拆成（远程名, 远程上的分支名）。
///
/// 不能简单按第一个 `/` 切：远程名本身可以带斜杠。所以拿仓库里真实配置的
/// 远程名去匹配，并且**取最长的那个匹配**——同时存在 `origin` 和 `origin/mirror`
/// 两个远程时，`origin/mirror/x` 只有取长的才切得对。
pub fn split_remote_ref(path: &str, remote_ref: &str) -> Result<(String, String)> {
    let repo = Repository::open(path)?;
    let mut best: Option<(String, String)> = None;
    for remote in repo.remotes()?.iter().flatten() {
        if let Some(rest) = remote_ref.strip_prefix(&format!("{remote}/")) {
            let better = best
                .as_ref()
                .map(|(r, _): &(String, String)| remote.len() > r.len())
                .unwrap_or(true);
            if better {
                best = Some((remote.to_string(), rest.to_string()));
            }
        }
    }
    best.ok_or_else(|| {
        crate::error::GitError::new("bad_ref", format!("{remote_ref} 不属于任何已配置的远程"))
    })
}

/// 本地记下的「这个远程的默认分支」——`refs/remotes/<remote>/HEAD` 指向谁。
///
/// **信不太过。** 这条 ref 只有 clone 会写、只有 `git remote set-head` 会更新，
/// 所以它可能过期（远程把 master 改名成 main 之后本地还指着 master），也可能
/// 压根不存在（`git remote add` 接上来的远程就没有）；它还可能是条直接 ref
/// 而不是符号 ref，那样 `symbolic_target` 会返回 None。
///
/// 因此它只用在两个地方：一是弹框打开时的界面提示（那条路径上不能走网络），
/// 二是 [`ensure_deletable_on_remote`] 问不到远程时的兜底。
fn remote_default_branch(repo: &Repository, remote: &str) -> Option<String> {
    let head = repo
        .find_reference(&format!("refs/remotes/{remote}/HEAD"))
        .ok()?;
    head.symbolic_target()?
        .strip_prefix(&format!("refs/remotes/{remote}/"))
        .map(|s| s.to_string())
}

/// 直接问：你的 HEAD 指着哪条分支。`ask` 是 [`PushTarget::ask`]。
///
/// 输出形如 `ref: refs/heads/main\tHEAD`，后面还跟一行 oid，只取符号引用那行。
/// 问不到（断网、没权限、远程 URL 是坏的）就是 None——那种情况下紧接着的
/// `push` 本来也发不出去。
fn remote_default_branch_from_network(path: &str, ask: &str) -> Option<String> {
    let out = crate::engine::git_remote::run_git_remote(
        path,
        &["ls-remote", "--symref", "--", ask, "HEAD"],
    )
    .ok()?;
    default_branch_in(&out)
}

/// 从 `ls-remote --symref ... HEAD` 的输出里取 HEAD 指向的分支名。
fn default_branch_in(ls_remote: &str) -> Option<String> {
    ls_remote
        .lines()
        .find_map(|line| line.strip_prefix("ref: "))
        .and_then(|rest| rest.split('\t').next())
        .and_then(|r| r.strip_prefix("refs/heads/"))
        .map(|s| s.to_string())
}

/// `ls-remote` 的输出里有没有 `wanted`（完整 ref 名）这一行。
///
/// 按 ref 名**整段相等**认：ls-remote 的模式是按后缀匹配的，`refs/heads/feat/x` 这个模式
/// 也会匹配到 `refs/heads/team/refs/heads/feat/x` 这种名字，只看有没有输出会认错。
fn ref_in(ls_remote: &str, wanted: &str) -> bool {
    ls_remote
        .lines()
        .any(|line| line.split('\t').nth(1) == Some(wanted))
}

/// 只问 `wanted` 这条 ref 在不在。问不到为 None。
fn ref_on_target(path: &str, ask: &str, wanted: &str) -> Option<bool> {
    let out =
        crate::engine::git_remote::run_git_remote(path, &["ls-remote", "--", ask, wanted]).ok()?;
    Some(ref_in(&out, wanted))
}

/// 探测一个 push 目标：这条分支在不在，顺带替护栏问好默认分支。问不到为 None。
///
/// 走缓存的 [`prefetch`](crate::engine::remote_head_cache::PrefetchCache::prefetch)，
/// 交给缓存的仍只是默认分支名，护栏的安全边界一条不变。缓存因为结果还新鲜、或已有查询在
/// 路上而**不跑**这次查询时，拿不到存在性，再单独问一次这条分支。
fn probe_target(path: &str, remote: &str, target: &PushTarget, wanted: &str) -> Option<bool> {
    use crate::engine::remote_head_cache::{global, TTL};
    let key = remote_head_cache_key(path, remote, target);
    let mut ran = false;
    let mut present = None;
    global().prefetch(&key, TTL, || {
        ran = true;
        let out = crate::engine::git_remote::run_git_remote(
            path,
            &["ls-remote", "--symref", "--", &target.ask, "HEAD", wanted],
        )
        .ok()?;
        present = Some(ref_in(&out, wanted));
        default_branch_in(&out)
    });
    if ran {
        present
    } else {
        ref_on_target(path, &target.ask, wanted)
    }
}

/// 用户勾上「顺便删远程」时调：远程上还有没有这条分支。**只读**，不碰本地任何 ref。
///
/// - `Some(true)`：至少一个 push 目标上还有，删除有事可做。
/// - `Some(false)`：每个 push 目标都明确答了没有。PR 合并时 GitHub 的 `deleteBranchOnMerge`
///   已经删了它、本地没 `fetch --prune` 的典型情况。
/// - `None`：有 push 目标问不到，不知道。界面不能据此下任何结论。
///
/// 不在这里清掉过期的跟踪 ref：这时用户还没确认任何删除，而且清掉之后弹框的重查会
/// 退到别的远程上的同名分支（`find_remote_branch`），勾选框就指向一条用户没选过的分支。
/// 清理放在删除完成之后，见 [`forget_gone_remote_branch`]。
///
/// 和 [`prefetch_remote_default`] 用同一次 `ls-remote`，不为存在性多握一次手。
pub fn probe_remote_branch(path: &str, remote: &str, branch: &str) -> Option<bool> {
    let wanted = format!("refs/heads/{branch}");
    let wanted = wanted.as_str();
    let targets = push_targets(path, remote);
    let answers: Vec<Option<bool>> = std::thread::scope(|scope| {
        let handles: Vec<_> = targets
            .iter()
            .map(|target| scope.spawn(move || probe_target(path, remote, target, wanted)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok().flatten())
            .collect()
    });
    if answers.contains(&Some(true)) {
        return Some(true);
    }
    if answers.is_empty() || answers.iter().any(Option::is_none) {
        return None;
    }
    Some(false)
}

/// 探测答了「远程上已经没有」、用户确认的删除做完之后调：清掉本地过期的跟踪 ref。
///
/// 只在 push 目标就是 fetch 侧（按远程名问的那种）时清。跟踪 ref 镜像的是 fetch 侧，pushurl
/// 指向别处时 push 目标上没有说明不了 fetch 侧也没有。判断只读本地配置，不走网络。
///
/// 尽力而为：删除已经完成，清理失败不能反过来让删除显示成失败。
pub fn forget_gone_remote_branch(path: &str, remote: &str, branch: &str) {
    if let [only] = push_targets(path, remote).as_slice() {
        if only.ask == remote {
            drop_stale_tracking_refs(path, remote, branch);
        }
    }
}

/// `git push <remote>` 会到达的一个仓库。
struct PushTarget {
    /// 它的地址，进缓存 key：改了 URL 之后不拿旧目标的默认分支给新目标把关。
    url: String,
    /// 交给 `ls-remote` 的参数。
    ///
    /// 能用远程名就用远程名：`remote.<name>.proxy`、`uploadpack` 这些配置只认名字，push
    /// 是按名字走的，问 URL 的话 push 通得过而这次查询可能失败，护栏就无依据放行了。
    /// 只有 push 目标和 fetch 地址不一样时才只能问 URL，那时名字问到的是 fetch 侧。
    ask: String,
}

/// `git push <remote>` 实际会到达的所有仓库。
///
/// 护栏保护的是**被删的那个仓库**，所以要问 push 目标，不是 fetch URL：配了 pushurl
/// 时两者可以是不同的服务器。走 CLI 不走 libgit2：删除用的是 CLI 的 push，这条命令已经
/// 把 pushurl、多值、`insteadOf` / `pushInsteadOf` 都算进去了，和 push 同一个口径。
///
/// 读不出来时退回远程名本身，由 ls-remote 按名字解析，和没有这一步时一样。
fn push_targets(path: &str, remote: &str) -> Vec<PushTarget> {
    let urls = |args: &[&str]| -> Vec<String> {
        crate::engine::git_cli::run_git(path, args)
            .map(|out| out.lines().map(str::to_string).collect())
            .unwrap_or_default()
    };
    let by_name = |url: &str| PushTarget {
        url: url.to_string(),
        ask: remote.to_string(),
    };
    let push = urls(&["remote", "get-url", "--push", "--all", "--", remote]);
    match push.as_slice() {
        [] => vec![by_name(remote)],
        // 多个地址时按名字只会问到第一个，必须逐个问 URL，所以这里只认单值
        [only] if urls(&["remote", "get-url", "--all", "--", remote]) == push => {
            vec![by_name(only)]
        }
        _ => push
            .iter()
            .map(|url| PushTarget {
                url: url.clone(),
                ask: url.clone(),
            })
            .collect(),
    }
}

/// 缓存 key：仓库路径 + 远程名 + push 目标的地址。
fn remote_head_cache_key(path: &str, remote: &str, target: &PushTarget) -> String {
    format!("{path}\0{remote}\0{}", target.url)
}

/// 这次查到的答案要不要留给后面那次删除，见 [`refuse_default_branch`]。
#[derive(Clone, Copy)]
enum Answer {
    /// 真正删除前的护栏：答案用完即弃。
    Consume,
    /// 删除序列开头的预检：答案留给紧接着的护栏，不多连一次网。
    Keep,
}

/// 用户表明要删远程时调用：提前问好默认分支，点确认时护栏不必再握一次手。
///
/// 只读、无副作用，失败也不报——失败不留痕，护栏到时会自己问。已有查询在路上时直接
/// 返回，不排队占线程。多个 push 目标同时问：一个一个问的话每个都是一次握手的时间，
/// 用户点确认时后面的还没轮到，前一个卡住时更是永远轮不到。
pub fn prefetch_remote_default(path: &str, remote: &str) {
    use crate::engine::remote_head_cache::{global, TTL};
    let targets = push_targets(path, remote);
    std::thread::scope(|scope| {
        for target in &targets {
            scope.spawn(move || {
                let key = remote_head_cache_key(path, remote, target);
                global().prefetch(&key, TTL, || {
                    remote_default_branch_from_network(path, &target.ask)
                });
            });
        }
    });
}

/// 同 [`prefetch_remote_default`]，按侧边栏给的 `origin/feat/x` 形式定位远程。
///
/// 拆分放后端的理由同 [`split_remote_ref`]：远程名可以带斜杠。
pub fn prefetch_remote_default_for_ref(path: &str, remote_ref: &str) {
    if let Ok((remote, _)) = split_remote_ref(path, remote_ref) {
        prefetch_remote_default(path, &remote);
    }
}

/// 删远程分支之前拦一道：远程的默认分支一律不给删。
///
/// 不能把这个判断外包给服务端。GitHub 确实会用 `refusing to delete the current
/// branch` 挡住默认分支，但那是**运气**：自建的 Gitea / 裸仓库未必配了这条
/// 拒绝规则，而且受保护的只有默认分支一条，删错成别的分支照样成功。
///
/// 这道护栏防的是「算错了要删哪条分支」这一类 bug——[`find_remote_branch`] 就
/// 出过一次（把 upstream 当成同名远程分支，删 `chore/release-0.4.0` 时提议删
/// `origin/master`）。那个具体的缺陷已经修掉，但代价是不对称的：拦错了用户去
/// 命令行删一次就完事，放过了是别人的主干没了。
///
/// **先问远程，本地 ref 只当兜底。** 反过来的话 [`remote_default_branch`] 的
/// 两个毛病会正好落在最坏的地方：`git remote add` 加的远程（fork 工作流里的
/// `upstream`，也就是别人的主仓库）根本没有那条 ref，护栏直接放行；本地 ref
/// 过期时护栏还会去保护一个已经不存在的旧名字，把现役的默认分支放过去。
///
/// **问的是 push 目标，每一个都问**，见 [`push_targets`]：`git push` 会推到所有
/// pushurl，所以任何一个的默认分支都不能删。fetch 侧的默认分支不看，那个仓库不会被动到。
///
/// 那次 ls-remote 是一整趟 SSH 握手（实测到 GitHub 3 秒多，和 push 一样贵），
/// 所以用户表明要删远程时会提前发出去（删除弹框走 [`probe_remote_branch`]，侧边栏走
/// [`prefetch_remote_default_for_ref`]），这里优先
/// 复用那个结果，安全边界见 [`crate::engine::remote_head_cache`]。
///
/// 两条路都问不出来时**放行**：这时候要么是断网（push 一样会失败），要么这个
/// 远程真的没有默认分支，没有依据就不该拦着用户干活。本地 ref 记的是 fetch 侧，
/// 但问不到 push 目标时它仍是手里唯一的依据，宁可多拦。
pub fn ensure_deletable_on_remote(path: &str, remote: &str, branch: &str) -> Result<()> {
    refuse_default_branch(path, remote, branch, Answer::Consume)
}

/// 同 [`ensure_deletable_on_remote`]，但不删任何东西，答案留给紧接着的那次删除。
///
/// 删除序列的第一步不可撤销时用它：先确认走到远程那一步不会被拦。
pub fn check_deletable_on_remote(path: &str, remote: &str, branch: &str) -> Result<()> {
    refuse_default_branch(path, remote, branch, Answer::Keep)
}

/// 在远程上删掉 `branch`。远程上本来就没有这条分支时**算成功**，并删掉本地过期的跟踪 ref。
///
/// 常见来源：GitHub 的 `deleteBranchOnMerge` 在 PR 合并时已经删了 head 分支，本地没
/// `fetch --prune`，`origin/x` 还挂着，删除弹框照着它提议「顺便删远程」。用户要的结果是
/// 「远程上没有这条分支」，已经成立；报错只会让人以为删除序列出了事。
///
/// 护栏（默认分支不给删）由调用方先跑，这里只管 push。
///
/// 跟踪 ref 删的是本地的、fetch 侧的镜像。pushurl 和 fetch URL 不同时，它和 git 自己
/// 在 `push --delete` 成功后的做法一致（git 也会删跟踪 ref，不管 fetch 侧还有没有）。
pub fn push_delete(path: &str, remote: &str, branch: &str) -> Result<()> {
    // 后台自动 fetch 让路，直到跟踪 ref 也清完：它可能早就读好了远程的分支清单，会把刚删的
    // `<remote>/<branch>` 再写回来
    let _quiet = crate::engine::auto_fetch::global().yield_to_foreground(path, None);
    // 要按 stderr 文本认「已经不在」，必须固定成英文：这条消息在 git 里是可翻译的，
    // 装了中文语言包的 git 会说别的话。代价是这条命令的其他报错也变成英文
    let err = match crate::engine::git_remote::run_git_remote_env(
        path,
        &["push", remote, "--delete", branch],
        &[("LC_ALL", "C"), ("LANGUAGE", "C")],
    ) {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    if !only_says_remote_ref_is_gone(&err.message, branch) {
        return Err(err);
    }
    drop_stale_tracking_refs(path, remote, branch);
    Ok(())
}

/// stderr 是否**只**在说「远程上没有这条分支」。
///
/// 有多个 pushurl 时一次 push 会推好几处，一处说「不在」、另一处失败也是可能的，那时
/// 不能当成功。所以按白名单逐行认：那句「不在」、它固定跟着的 `failed to push some refs`、
/// 另一处删成功时的 `To <url>` 与 ` - [deleted]`、服务端的 `remote:` 提示。**认不出的行
/// 一律当失败**——认错的代价是退回原来的报错，而认漏的代价是把没删成说成删掉了。
fn only_says_remote_ref_is_gone(stderr: &str, branch: &str) -> bool {
    let gone = format!("error: unable to delete '{branch}': remote ref does not exist");
    let mut saw_gone = false;
    for line in stderr.lines() {
        if line == gone {
            saw_gone = true;
        } else if !(line.trim().is_empty()
            || line.starts_with("error: failed to push some refs to ")
            || line.starts_with("To ")
            || line.starts_with(" - [deleted]")
            || line.starts_with("remote:"))
        {
            return false;
        }
    }
    saw_gone
}

/// 删掉 `branch` 在本地的跟踪 ref。**尽力而为**：失败不报。
///
/// 远程上没有这条分支已经成立，这一步只是清理；`.lock` 撞上并发 fetch 之类的失败
/// 若往上报，弹框会把一个已经达成的删除说成失败，那正是这次要修的问题。
///
/// 跟踪 ref 的名字按该远程的 fetch refspec 映射，不硬编码 `refs/remotes/<remote>/`：
/// 自定义 refspec 下硬编码的名字可能不是它，甚至是别的 ref。
fn drop_stale_tracking_refs(path: &str, remote: &str, branch: &str) {
    let Ok(repo) = Repository::open(path) else {
        return;
    };
    let Ok(remote) = repo.find_remote(remote) else {
        return;
    };
    let head = format!("refs/heads/{branch}");
    for spec in remote.refspecs() {
        if spec.direction() != git2::Direction::Fetch || !spec.src_matches(&head) {
            continue;
        }
        let Some(tracking) = spec
            .transform(&head)
            .ok()
            .and_then(|b| b.as_str().map(String::from))
        else {
            continue;
        };
        // update-ref -d 对不存在的 ref 也返回成功，不必先查
        let _ = crate::engine::git_cli::run_git(path, &["update-ref", "-d", &tracking]);
    }
}

fn refuse_default_branch(path: &str, remote: &str, branch: &str, answer: Answer) -> Result<()> {
    use crate::engine::remote_head_cache::{global, MAX_WAIT, TTL};
    for target in push_targets(path, remote) {
        let key = remote_head_cache_key(path, remote, &target);
        let query = || remote_default_branch_from_network(path, &target.ask);
        let default = match answer {
            Answer::Consume => global().take_or_query(&key, TTL, MAX_WAIT, query),
            Answer::Keep => global().peek_or_query(&key, TTL, MAX_WAIT, query),
        }
        .or_else(|| {
            Repository::open(path)
                .ok()
                .and_then(|repo| remote_default_branch(&repo, remote))
        });
        if default.as_deref() == Some(branch) {
            return Err(crate::error::GitError::new(
                "protected_branch",
                format!("{branch} 是 {remote} 的默认分支，不能删除。确实要删请在命令行操作。"),
            ));
        }
    }
    Ok(())
}

/// 远程分支该检出成哪个本地分支名，以及这个本地分支是不是已经存在。
pub fn local_target_for(path: &str, remote_ref: &str) -> Result<(String, bool)> {
    let (_, local) = split_remote_ref(path, remote_ref)?;
    let repo = Repository::open(path)?;
    let exists = repo.find_branch(&local, BranchType::Local).is_ok();
    Ok((local, exists))
}

/// 删除分支前要在确认框里显示的信息。不借助任何 PR 信息。
pub fn delete_info(path: &str, name: &str) -> Result<DeleteInfo> {
    delete_info_with_merged_heads(path, name, &[])
}

/// 一次最多试几个合并点。每个都可能跑一遍 patch-id 扫描，而弹框在等它。
const MAX_MERGED_HEADS: usize = 10;

/// 同 [`delete_info`]，另外拿这个分支已合并 PR 的合并点（`headRefOid`）兜底认 squash。
///
/// 合并点只是**候选**，不信任 GitHub 说的「已合并」：PR 可能合进的是别的 base。
/// 放行要本地 git 同时证明两件事——
/// 1. 本地分支是合并点的祖先（分支上的提交全在合并点的历史里）；
/// 2. 合并点的内容已经在主干上（同 [`content_is_already_in`] 的判据）。
///
/// 非法 oid、本地没有的对象、与分支无祖先关系的合并点一律忽略，退回原来的判定。
///
/// 已知的放宽：合并点上若有提交**撤销**了分支的某些改动，那部分改动不会在主干上，
/// 这里仍判为已合并。那是 PR 自己做出的取舍，不是删分支造成的丢失。
pub fn delete_info_with_merged_heads(
    path: &str,
    name: &str,
    merged_heads: &[String],
) -> Result<DeleteInfo> {
    let repo = Repository::open(path)?;
    let (upstream, remote, remote_branch) = match find_remote_branch(&repo, name) {
        Some((u, r, b)) => (Some(u), Some(r), Some(b)),
        None => (None, None, None),
    };

    // 只查本地那条 ref，不走网络：这个函数是右键弹框打开时同步调的，
    // 那条路径上加一次 ls-remote 往返就是几百毫秒的白屏。
    // 查不到时勾选框照常出现，真正的护栏在 ensure_deletable_on_remote
    let remote_protected = match (&remote, &remote_branch) {
        (Some(r), Some(b)) => remote_default_branch(&repo, r).as_deref() == Some(b.as_str()),
        _ => false,
    };

    // 算不出来就当作「零个未合并、目标是 HEAD」：这两项只用于多显示一行提示，
    // 不该因为它们失败而让整个确认框打不开
    let (unmerged, compared_to, content_merged, merged_via, merged_into) = (|| {
        let branch_oid = repo
            .find_branch(name, BranchType::Local)
            .ok()?
            .get()
            .target()?;
        let targets = merge_targets(&repo);
        if targets.is_empty() {
            return None;
        }

        // 挑落下最少的那个目标来报数——这些活只要在任何一处留着就不算丢
        let mut best: Option<(String, git2::Oid, usize)> = None;
        for (label, oid) in &targets {
            let ahead = repo
                .graph_ahead_behind(branch_oid, *oid)
                .map(|(a, _)| a)
                .unwrap_or(usize::MAX);
            if best.as_ref().is_none_or(|(_, _, n)| ahead < *n) {
                best = Some((label.clone(), *oid, ahead));
            }
            if ahead == 0 {
                break;
            }
        }
        let (label, best_oid, ahead) = best?;
        if ahead == 0 || ahead == usize::MAX {
            return Some((0, label, false, None, None));
        }

        // 提交对象没进去，内容可能已经进去了（squash / rebase 合并）。落下最少的
        // 那个目标最可能已经含着这些活，深挖它；其余的只跑便宜的第一步兜一下。
        // 返回内容实际在哪个目标上找到——它不一定是上面报数用的那个
        let in_targets = |oid: git2::Oid| -> Option<String> {
            if content_is_already_in(&repo, oid, best_oid, true) {
                return Some(label.clone());
            }
            targets
                .iter()
                .filter(|(_, t)| *t != best_oid)
                .find(|(_, t)| content_is_already_in(&repo, oid, *t, false))
                .map(|(l, _)| l.clone())
        };
        if let Some(into) = in_targets(branch_oid) {
            return Some((ahead, label.clone(), true, None, Some(into)));
        }

        // 分支自己认不出来时，换成它的已合并 PR 合并点去认，条件见函数注释
        let via = merged_heads.iter().take(MAX_MERGED_HEADS).find_map(|head| {
            let head = git2::Oid::from_str(head).ok()?;
            // 和分支头相同的话上面已经试过了
            if head == branch_oid {
                return None;
            }
            repo.find_commit(head).ok()?;
            if !repo.graph_descendant_of(head, branch_oid).ok()? {
                return None;
            }
            in_targets(head).map(|into| (head.to_string(), into))
        });
        let (via, into) = via.unzip();
        Some((ahead, label.clone(), via.is_some(), via, into))
    })()
    .unwrap_or((0, "HEAD".to_string(), false, None, None));

    Ok(DeleteInfo {
        upstream,
        remote,
        remote_branch,
        remote_protected,
        unmerged,
        compared_to,
        content_merged,
        merged_via,
        merged_into,
        worktree: find_worktree(path, name),
    })
}

#[cfg(test)]
mod tests {
    use super::only_says_remote_ref_is_gone;

    const GONE: &str = "error: unable to delete 'feat/x': remote ref does not exist";
    const FAILED: &str = "error: failed to push some refs to 'github.com:o/r.git'";

    #[test]
    fn the_plain_gone_message_counts_as_gone() {
        assert!(only_says_remote_ref_is_gone(
            &format!("{GONE}\n{FAILED}\n"),
            "feat/x"
        ));
    }

    #[test]
    fn a_gone_message_for_another_branch_does_not_count() {
        let other = "error: unable to delete 'feat/y': remote ref does not exist";
        assert!(!only_says_remote_ref_is_gone(
            &format!("{other}\n{FAILED}\n"),
            "feat/x"
        ));
    }

    /// 另一个 pushurl 走 ssh 连不上：那几行不以 `error:` 开头也得当失败。
    #[test]
    fn an_ssh_failure_on_another_push_url_is_not_gone() {
        let stderr = format!(
            "{GONE}\n{FAILED}\n\
             ssh: Could not resolve hostname mirror.example: No such host is known.\r\n\
             fatal: Could not read from remote repository.\n\n\
             Please make sure you have the correct access rights\n\
             and the repository exists.\n"
        );
        assert!(!only_says_remote_ref_is_gone(&stderr, "feat/x"));
    }

    /// 另一处删成功时 git 打印的 `To` / ` - [deleted]` 行不影响判断。
    #[test]
    fn a_successful_delete_on_another_push_url_is_still_gone() {
        let stderr = format!("To C:/mirror.git\n - [deleted]         feat/x\n{GONE}\n{FAILED}\n");
        assert!(only_says_remote_ref_is_gone(&stderr, "feat/x"));
    }

    #[test]
    fn an_empty_stderr_is_not_gone() {
        assert!(!only_says_remote_ref_is_gone("", "feat/x"));
    }
}
