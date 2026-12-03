#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 跟进发布前复核读 wc.db（`svn_wcdb::node_statuses`，计划 2026-11-30-follow-record-speedup.md §4.3）。
//!
//! 每个场景在同一个工作副本上分别走两条路：wc.db 推出的节点，与原来 `enumerate_wcs` + `read_node_status`
//! 读出的节点。认得出的形态里，两条路交给 `compute_map` 与 `judge_nodes` 的结果必须逐项相同；认不出的
//! 形态必须退回（`Err`），并说出是哪一类。实测依据见 `2026-11-30-follow-record-speedup-pr2-decisions.md`。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::svn_config::BASELINE_BRANCH;
use app_lib::engine::svn_nodes::{compute_map, only_ignored_below, read_node_status, NodeStatus};
use app_lib::engine::svn_sync::judge_nodes;
use app_lib::engine::svn_wc::enumerate_wcs;
use app_lib::engine::svn_wcdb::{node_statuses, node_statuses_confirming};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use svn_fixtures::{hybrid_with_colleague, svn_cmd, svn_repo_interrupted_update, SvnFixture};

fn code() -> Vec<String> {
    vec!["Code/".to_string()]
}

fn svn(fx: &SvnFixture, args: &[&str]) {
    let mut a: Vec<&str> = args.to_vec();
    a.push("--non-interactive");
    svn_cmd(&fx.wc(), &a);
}

fn write(fx: &SvnFixture, rel: &str, text: &str) {
    let p = fx.wc().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// 初始化之后再提交一批：子目录、空目录、复制源，工作副本更新到最新。
fn with_extras() -> SvnFixture {
    let fx = hybrid_with_colleague();
    write(&fx, "Code/Sub/X.cs", "x\n");
    write(&fx, "Code/Sub/Y.cs", "y\n");
    write(&fx, "Code/Src.cs", "src\n");
    write(&fx, "Code/SrcDir/In.cs", "in\n");
    std::fs::create_dir_all(fx.wc().join("Code/Empty")).unwrap();
    write(&fx, "Lib/L.cs", "l\n");
    svn(
        &fx,
        &[
            "add",
            "Code/Sub",
            "Code/Src.cs",
            "Code/SrcDir",
            "Code/Empty",
            "Lib",
        ],
    );
    svn(&fx, &["commit", "-m", "extras"]);
    svn(&fx, &["update"]);
    fx
}

/// 原来那条路：`svn status`。
fn via_svn(fx: &SvnFixture, whitelist: &[String]) -> Vec<NodeStatus> {
    via_svn_at(&fx.wc_str(), whitelist)
}

fn via_svn_at(root: &str, whitelist: &[String]) -> Vec<NodeStatus> {
    let wcs = enumerate_wcs(root, whitelist).unwrap();
    read_node_status(root, whitelist, &wcs).unwrap()
}

/// 两个调用方看得见的字段。svn 把改过、丢失、被挡住的文件分别报成 modified / missing / obstructed，
/// 调用方都不区分，wc.db 那条路一律记 normal；未版本控制的条目调用方都跳过，wc.db 那条路不列。
fn projection(nodes: &[NodeStatus]) -> Vec<NodeStatus> {
    nodes
        .iter()
        .filter(|n| n.item != "unversioned" && n.item != "ignored")
        .map(|n| {
            let mut n = n.clone();
            if matches!(n.item.as_str(), "modified" | "missing" | "obstructed") {
                n.item = "normal".to_string();
            }
            n
        })
        .collect()
}

/// 基线树里的文件（`compute_map` 的键）。
fn baseline_files(fx: &SvnFixture) -> BTreeSet<String> {
    let out = std::process::Command::new("git")
        .current_dir(fx.wc())
        .args(["ls-tree", "-r", "--name-only", "-z", BASELINE_BRANCH])
        .output()
        .unwrap();
    assert!(out.status.success(), "读不出基线树");
    String::from_utf8(out.stdout)
        .unwrap()
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// 读 wc.db 的一种方式：仓库根、白名单 → 节点或退回原因。
type Reader<'a> = &'a dyn Fn(&str, &[String]) -> Result<Vec<NodeStatus>, String>;

/// 发布前复核实际的读法（计划 2026-12-02-follow-speedup-2.md §3.1）：只含 svn 不管的条目的受控目录
/// 交给真实的 svn 确认。
fn confirmed(root: &str, whitelist: &[String]) -> Result<Vec<NodeStatus>, String> {
    node_statuses_confirming(root, whitelist, &|dirs| only_ignored_below(root, dirs))
}

/// 两条路结果相同，且走的是 wc.db（`node_statuses` 返回 `Ok`）。
fn assert_equivalent(fx: &SvnFixture) {
    assert_equivalent_with(fx, &code());
}

/// 同 [`assert_equivalent`]，换一组白名单（仓库根仍是 wc1，判定读的仍是配置里的 `Code/`）。
fn assert_equivalent_with(fx: &SvnFixture, whitelist: &[String]) {
    assert_equivalent_by(fx, whitelist, &|r, w| node_statuses(r, w));
}

/// 同 [`assert_equivalent_with`]，wc.db 那条路用 `read` 读。
fn assert_equivalent_by(fx: &SvnFixture, whitelist: &[String], read: Reader) {
    let by_db = assert_same_nodes_by(&fx.wc_str(), whitelist, read);
    let by_svn = via_svn(fx, whitelist);

    // 基线树里的文件，外加两边都有的全部文件路径（映射对它们也要给出同一个标签）
    let mut files = baseline_files(fx);
    files.extend(
        by_db
            .iter()
            .filter(|n| n.node_rev.is_some() && n.path.ends_with(".cs"))
            .map(|n| n.path.clone()),
    );
    let map = |nodes: &[NodeStatus]| {
        compute_map("r", "u", &files, nodes, BTreeMap::new()).map_err(|e| e.code)
    };
    assert_eq!(map(&by_db), map(&by_svn), "compute_map 的结果不同");
    let judge = |nodes: &[NodeStatus]| judge_nodes(&fx.wc_str(), nodes).map_err(|e| e.code);
    assert_eq!(judge(&by_db), judge(&by_svn), "judge_nodes 的结果不同");
}

/// 在任意仓库根上比两条路推出的节点（投影逐条相等），返回 wc.db 那份。也比 `compute_map`：键取全部
/// 带 revision 的文件节点。
fn assert_same_nodes(root: &str, whitelist: &[String]) -> Vec<NodeStatus> {
    assert_same_nodes_by(root, whitelist, &|r, w| node_statuses(r, w))
}

fn assert_same_nodes_by(root: &str, whitelist: &[String], read: Reader) -> Vec<NodeStatus> {
    let by_svn = via_svn_at(root, whitelist);
    let by_db = read(root, whitelist)
        .unwrap_or_else(|why| panic!("白名单 {whitelist:?} 下这个形态应当认得出，实际退回：{why}"));
    assert_eq!(
        by_db,
        projection(&by_svn),
        "白名单 {whitelist:?}：两条路推出的节点不同"
    );
    let files: BTreeSet<String> = by_db
        .iter()
        .filter(|n| n.node_rev.is_some() && n.path.ends_with(".cs"))
        .map(|n| n.path.clone())
        .collect();
    let map = |nodes: &[NodeStatus]| {
        compute_map("r", "u", &files, nodes, BTreeMap::new()).map_err(|e| e.code)
    };
    assert_eq!(
        map(&by_db),
        map(&by_svn),
        "白名单 {whitelist:?}：compute_map 的结果不同"
    );
    by_db
}

/// 走不了 wc.db，退回的原因属于 `kind` 这一类。
fn assert_falls_back(fx: &SvnFixture, whitelist: &[String], kind: &str) {
    assert_falls_back_by(fx, whitelist, kind, &|r, w| node_statuses(r, w));
}

fn assert_falls_back_by(fx: &SvnFixture, whitelist: &[String], kind: &str, read: Reader) {
    match read(&fx.wc_str(), whitelist) {
        Ok(nodes) => panic!("应当退回（{kind}），实际读出了 {} 个节点", nodes.len()),
        Err(why) => assert!(
            why.starts_with(&format!("{kind}：")),
            "退回的原因应当是「{kind}」，实际：{why}"
        ),
    }
}

#[test]
fn a_clean_working_copy_ahead_of_its_baseline_reads_the_same() {
    assert_equivalent(&with_extras());
}

#[test]
fn local_edits_adds_deletes_and_copies_read_the_same() {
    let fx = with_extras();
    write(&fx, "Code/A.cs", "edited\n");
    std::fs::remove_file(fx.wc().join("Code/B.cs")).unwrap();
    svn(&fx, &["rm", "Code/Sub/X.cs"]);
    write(&fx, "Code/New.cs", "new\n");
    write(&fx, "Code/NewDir/N.cs", "n\n");
    svn(&fx, &["add", "Code/New.cs", "Code/NewDir"]);
    svn(&fx, &["cp", "Code/Src.cs", "Code/Cp.cs"]);
    svn(&fx, &["cp", "Code/SrcDir", "Code/CpDir"]);
    svn(&fx, &["changelist", "mine", "Code/Src.cs"]);
    // 前提：svn 那条路里真的有这几种 item，比对不是在两份「全 normal」之间做
    let items: BTreeSet<String> = via_svn(&fx, &code()).into_iter().map(|n| n.item).collect();
    for want in ["modified", "missing", "deleted", "added"] {
        assert!(items.contains(want), "前提：应当有 {want}：{items:?}");
    }
    assert_equivalent(&fx);
}

#[test]
fn a_deleted_directory_and_a_directory_gone_from_disk_read_the_same() {
    let fx = with_extras();
    svn(&fx, &["rm", "Code/SrcDir"]);
    std::fs::remove_dir_all(fx.wc().join("Code/Sub")).unwrap();
    assert_equivalent(&fx);
}

#[test]
fn mixed_revisions_read_the_same() {
    let fx = with_extras();
    fx.colleague_commits("Code/A.cs", "colleague\n");
    // 只更新一个文件：它的 revision 与别的不同，映射要单列它
    svn(&fx, &["update", "Code/A.cs"]);
    svn(&fx, &["update", "-r", "1", "Code/B.cs"]);
    assert_equivalent(&fx);
}

#[test]
fn a_directory_external_reads_the_same() {
    let fx = with_extras();
    let defs = fx.path().join("externals.txt");
    std::fs::write(&defs, "^/Lib Ext\n").unwrap();
    svn(
        &fx,
        &[
            "propset",
            "svn:externals",
            "-F",
            defs.to_str().unwrap(),
            "Code",
        ],
    );
    svn(
        &fx,
        &["commit", "-m", "external", "--depth", "empty", "Code"],
    );
    svn(&fx, &["update"]);
    assert!(
        fx.wc().join("Code/Ext/.svn/wc.db").is_file(),
        "前提：external 检出成了独立的工作副本"
    );
    assert!(
        via_svn(&fx, &code())
            .iter()
            .any(|n| n.path == "Code/Ext/L.cs"),
        "前提：svn 那条路读到了 external 里面的节点"
    );
    assert_equivalent(&fx);
}

/// 白名单的各种形状（独立 review 第 1 条）：多条、重叠、单个文件、单元就是 external 的根、external 里再套
/// external（递归两层）、工作副本根在仓库根之上。
#[test]
fn whitelist_shapes_and_nested_externals_read_the_same() {
    let fx = with_extras();
    write(&fx, "Lib2/M.cs", "m\n");
    svn(&fx, &["add", "Lib2"]);
    svn(&fx, &["commit", "-m", "add the second library"]);
    let defs = fx.path().join("externals.txt");
    std::fs::write(&defs, "^/Lib2 Inner\n").unwrap();
    svn(
        &fx,
        &[
            "propset",
            "svn:externals",
            "-F",
            defs.to_str().unwrap(),
            "Lib",
        ],
    );
    std::fs::write(&defs, "^/Lib Ext\n").unwrap();
    svn(
        &fx,
        &[
            "propset",
            "svn:externals",
            "-F",
            defs.to_str().unwrap(),
            "Code",
        ],
    );
    svn(
        &fx,
        &[
            "commit",
            "-m",
            "externals",
            "--depth",
            "empty",
            "Code",
            "Lib",
        ],
    );
    svn(&fx, &["update"]);
    assert!(
        fx.wc().join("Code/Ext/Inner/.svn/wc.db").is_file(),
        "前提：external 里的 external 检出成了独立的工作副本"
    );
    let wl = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_equivalent_with(&fx, &wl(&["Code/"]));
    assert_equivalent_with(&fx, &wl(&["Code/", "Lib/"]));
    assert_equivalent_with(&fx, &wl(&["Code/", "Code/Sub/"]));
    assert_equivalent_with(&fx, &wl(&["Code/Sub/", "Code/"]));
    assert_equivalent_with(&fx, &wl(&["Code/A.cs"]));
    assert_equivalent_with(&fx, &wl(&["Code/", "Code/Ext/"]));
    assert_equivalent_with(&fx, &wl(&["Code/Ext/"]));
    assert_equivalent_with(&fx, &wl(&["Code/Ext/Inner/"]));
    // 前提：递归两层的节点两边都读到了
    let nodes = node_statuses(&fx.wc_str(), &code()).unwrap();
    assert!(
        nodes.iter().any(|n| n.path == "Code/Ext/Inner/M.cs"),
        "前提：读到 external 里的 external：{nodes:?}"
    );
    // 仓库根在工作副本根底下（`.git` 放在工作副本的子目录里）
    let below = fx.wc().join("Code");
    assert_same_nodes(below.to_str().unwrap(), &wl(&["Sub/", "Ext/"]));
}

/// 实测表里「不推」或「照样推」的几种形态（独立 review 第 2 条）：提交了删除却没 update 的 not-present、
/// `--set-depth exclude`、目录被同名文件挡住、`svn rm --keep-local`。
#[test]
fn not_present_excluded_obstructed_and_kept_local_read_the_same() {
    let fx = with_extras();
    svn(&fx, &["rm", "Code/Src.cs"]);
    svn(
        &fx,
        &["commit", "-m", "delete without update", "Code/Src.cs"],
    );
    svn(&fx, &["update", "--set-depth", "exclude", "Code/Empty"]);
    std::fs::remove_dir_all(fx.wc().join("Code/SrcDir")).unwrap();
    write(&fx, "Code/SrcDir", "a file where a directory was\n");
    svn(&fx, &["rm", "--keep-local", "Code/Sub/Y.cs"]);
    let items: BTreeMap<String, String> = via_svn(&fx, &code())
        .into_iter()
        .map(|n| (n.path, n.item))
        .collect();
    assert_eq!(
        items.get("Code/SrcDir").map(String::as_str),
        Some("obstructed"),
        "前提：{items:?}"
    );
    assert_eq!(
        items.get("Code/Sub/Y.cs").map(String::as_str),
        Some("deleted"),
        "前提：{items:?}"
    );
    assert!(
        !items.contains_key("Code/Src.cs") && !items.contains_key("Code/Empty"),
        "前提：not-present 与 excluded 都不列：{items:?}"
    );
    assert!(
        fx.wc().join("Code/Sub/Y.cs").is_file(),
        "前提：keep-local 留着文件"
    );
    assert_equivalent(&fx);
}

#[test]
fn an_empty_versioned_directory_reads_the_same() {
    // 没有受控子项、磁盘上也什么都没有：两条路都不把它当成「有子项的目录」
    let fx = with_extras();
    assert!(fx.wc().join("Code/Empty").is_dir());
    assert_equivalent(&fx);
}

#[test]
fn a_versioned_directory_holding_only_unversioned_files_falls_back() {
    // svn 那条路列出未版本控制的文件，`dir_revs` 因此把这个目录算成目录；wc.db 那条路看不到它们
    let fx = with_extras();
    write(&fx, "Code/Empty/stray.txt", "s\n");
    assert_falls_back(&fx, &code(), HIDDEN);
    // 交给 svn 确认也一样：未版本控制的条目不放行（`svn rm --keep-local` 之类留下的东西）
    assert_falls_back_by(&fx, &code(), HIDDEN, &confirmed);
}

/// 「受控目录里只有 svn 不管的条目」这一类退回。
const HIDDEN: &str = "受控目录里只有 svn 不管的条目";

/// 在 `rel` 目录**里面**设目录属性，target 是 `.`：本机 svn 按 ACP 1252 转换命令行参数，中文参数会
/// 变成 `?`（决策日志 Task 1）。
fn prop_in(fx: &SvnFixture, rel: &str, prop: &str, value: &str) {
    let defs = fx.path().join("prop.txt");
    std::fs::write(&defs, value).unwrap();
    svn_cmd(
        &fx.wc().join(rel),
        &[
            "propset",
            prop,
            "-F",
            defs.to_str().unwrap(),
            ".",
            "--non-interactive",
        ],
    );
}

/// `Code/Empty` 设好 `svn:ignore` 并提交，里面放现场那样的两个被忽略文件，外加一个被忽略的子目录。
fn with_ignored_only() -> SvnFixture {
    let fx = with_extras();
    prop_in(&fx, "Code/Empty", "svn:ignore", "*.asset*\nIgDir\n");
    svn(
        &fx,
        &["commit", "-m", "ignore", "--depth", "empty", "Code/Empty"],
    );
    write(&fx, "Code/Empty/AkWwiseProjectData.asset", "a\n");
    write(&fx, "Code/Empty/AkWwiseProjectData.asset.meta", "m\n");
    write(&fx, "Code/Empty/IgDir/in.txt", "i\n");
    fx
}

/// 使用报告 2026-12-02 2.2：受控目录里只有被忽略的文件（现场是 `Assets/Wwise/Editor/ProjectData`）。
/// svn 那条路同样丢掉 ignored，两边都不把它当成有子项的目录，交给 svn 确认之后不必退回。
#[test]
fn a_versioned_directory_holding_only_ignored_files_reads_the_same() {
    let fx = with_ignored_only();
    // 前提：不确认就退回，测的正是现场那一类
    assert_falls_back(&fx, &code(), HIDDEN);
    let root = fx.wc_str();
    let asked: RefCell<Vec<Vec<String>>> = RefCell::new(Vec::new());
    let read = |r: &str, w: &[String]| {
        node_statuses_confirming(r, w, &|dirs| {
            asked.borrow_mut().push(dirs.to_vec());
            only_ignored_below(&root, dirs)
        })
    };
    assert_equivalent_by(&fx, &code(), &read);
    // `assert_equivalent_by` 只读一次 wc.db：确认也只问一次，问的就是那一个目录
    assert_eq!(
        *asked.borrow(),
        vec![vec!["Code/Empty".to_string()]],
        "只确认那一个目录，而且一次问完"
    );
}

#[test]
fn a_directory_with_its_own_property_edit_holding_only_ignored_files_reads_the_same() {
    // 目录自身在 svn status 里也会列出来（props="modified"），它不算「子项」
    let fx = with_ignored_only();
    svn(&fx, &["propset", "jkk:note", "x", "Code/Empty"]);
    assert_equivalent_by(&fx, &code(), &confirmed);
}

#[test]
fn files_ignored_by_inherited_global_ignores_read_the_same() {
    // 忽略规则来自上层目录的 `svn:global-ignores`：由 svn 判断，jkk 不重写忽略规则
    let fx = with_extras();
    prop_in(&fx, "Code", "svn:global-ignores", "*.asset\n");
    svn(
        &fx,
        &["commit", "-m", "global ignores", "--depth", "empty", "Code"],
    );
    write(&fx, "Code/Empty/x.asset", "a\n");
    assert_falls_back(&fx, &code(), HIDDEN);
    assert_equivalent_by(&fx, &code(), &confirmed);
}

#[test]
fn ignored_and_unversioned_files_together_fall_back() {
    let fx = with_ignored_only();
    write(&fx, "Code/Empty/stray.txt", "s\n");
    assert_falls_back_by(&fx, &code(), HIDDEN, &confirmed);
}

#[test]
fn a_confirmation_that_errors_falls_back() {
    let fx = with_ignored_only();
    let read =
        |r: &str, w: &[String]| node_statuses_confirming(r, w, &|_| Err("svn 起不来".to_string()));
    assert_falls_back_by(&fx, &code(), HIDDEN, &read);
    let why = read(&fx.wc_str(), &code()).unwrap_err();
    assert!(
        why.contains("svn 起不来"),
        "日志要写出确认出了什么错：{why}"
    );
}

/// 建几个受控目录（名字可以带中文），每个设 `svn:ignore` 并放一个被忽略的文件。
/// `svn add --force Code` 不带中文参数（见 [`prop_in`]）。
fn add_ignored_only_dirs(fx: &SvnFixture, names: &[String]) {
    for n in names {
        std::fs::create_dir_all(fx.wc().join(n)).unwrap();
    }
    svn(fx, &["add", "--force", "Code"]);
    svn(fx, &["commit", "-m", "dirs"]);
    for n in names {
        prop_in(fx, n, "svn:ignore", "*.asset\n");
        write(fx, &format!("{n}/x.asset"), "a\n");
    }
    svn(fx, &["commit", "-m", "ignores"]);
    svn(fx, &["update"]);
}

#[test]
fn directories_named_with_spaces_chinese_and_at_signs_read_the_same() {
    let fx = with_extras();
    let names = ["Code/音 频 @x".to_string(), "Code/a b@c".to_string()];
    add_ignored_only_dirs(&fx, &names);
    assert_falls_back(&fx, &code(), HIDDEN);
    assert_equivalent_by(&fx, &code(), &confirmed);
}

#[test]
fn too_many_non_ascii_directories_fall_back() {
    // 含非 ASCII 字符的目录只能一个一个确认（每个一个 svn 进程），太多时不如直接退回
    use app_lib::engine::svn_nodes::MAX_CONFIRM_ONE_BY_ONE;
    let fx = with_extras();
    let names: Vec<String> = (0..=MAX_CONFIRM_ONE_BY_ONE)
        .map(|i| format!("Code/目录{i}"))
        .collect();
    add_ignored_only_dirs(&fx, &names);
    assert_falls_back_by(&fx, &code(), HIDDEN, &confirmed);
    // 日志写的是真实原因，不是「svn 确认了不全是被忽略的」（独立 review 第 3 条）
    let why = confirmed(&fx.wc_str(), &code()).unwrap_err();
    assert!(
        why.contains("含非 ASCII 字符的目录") && !why.contains("svn 确认这些条目"),
        "{why}"
    );
    // 少一个就照样认得出：拿掉一个目录里的文件，它就没有要确认的条目了
    std::fs::remove_file(fx.wc().join(&names[0]).join("x.asset")).unwrap();
    assert_equivalent_by(&fx, &code(), &confirmed);
}

#[test]
fn a_replaced_file_falls_back() {
    let fx = with_extras();
    svn(&fx, &["rm", "Code/Src.cs"]);
    write(&fx, "Code/Src.cs", "again\n");
    svn(&fx, &["add", "Code/Src.cs"]);
    assert_falls_back(&fx, &code(), "替换或叠了几层的本地改动");
}

#[test]
fn a_move_falls_back() {
    let fx = with_extras();
    svn(&fx, &["mv", "Code/Src.cs", "Code/Moved.cs"]);
    assert_falls_back(&fx, &code(), "move");
}

#[test]
fn a_conflict_falls_back() {
    let fx = with_extras();
    fx.colleague_commits("Code/A.cs", "colleague\n");
    write(&fx, "Code/A.cs", "local\n");
    svn(&fx, &["update", "--accept", "postpone"]);
    assert_falls_back(&fx, &code(), "冲突");
}

#[test]
fn a_switched_subtree_falls_back() {
    let fx = with_extras();
    let url = svn_fixtures::file_url(&fx.repo());
    svn(
        &fx,
        &[
            "copy",
            "-m",
            "branch",
            &format!("{url}/Code"),
            &format!("{url}/Branch"),
        ],
    );
    svn(&fx, &["switch", &format!("{url}/Branch/Sub"), "Code/Sub"]);
    assert_falls_back(&fx, &code(), "switch");
}

#[test]
fn a_file_external_falls_back() {
    let fx = with_extras();
    let defs = fx.path().join("externals.txt");
    std::fs::write(&defs, "^/Lib/L.cs LF.cs\n").unwrap();
    svn(
        &fx,
        &[
            "propset",
            "svn:externals",
            "-F",
            defs.to_str().unwrap(),
            "Code",
        ],
    );
    svn(
        &fx,
        &["commit", "-m", "file external", "--depth", "empty", "Code"],
    );
    svn(&fx, &["update"]);
    assert!(
        fx.wc().join("Code/LF.cs").is_file(),
        "前提：file external 检出了"
    );
    assert_falls_back(&fx, &code(), "file external");
}

#[test]
fn a_sparse_directory_falls_back() {
    let fx = with_extras();
    svn(&fx, &["update", "--set-depth", "empty", "Code/Sub"]);
    assert_falls_back(&fx, &code(), "稀疏目录");
}

#[test]
fn an_interrupted_update_falls_back() {
    // 写锁或没做完的操作：判定要报准确的锁位置，交给 svn
    let fx = svn_repo_interrupted_update();
    let why = node_statuses(&fx.wc_str(), &code()).expect_err("应当退回");
    assert!(
        why.starts_with("工作副本被锁着：") || why.starts_with("WORK_QUEUE 非空："),
        "实际：{why}"
    );
}

#[test]
fn a_whitelist_entry_that_wc_db_spells_differently_falls_back() {
    // wc.db 按字节比路径：白名单的大小写与磁盘不同时查不到根，退回 svn，不猜
    let fx = with_extras();
    assert_falls_back(&fx, &["code/".to_string()], "单元的根认不出");
    assert_falls_back(&fx, &["Nope/".to_string()], "单元的根认不出");
}

/// 接到跟进里：两条路（wc.db、退回 svn）都能跟进完，跟进后的判定都是一致。
#[test]
fn auto_follow_completes_whether_the_recheck_reads_wc_db_or_falls_back() {
    use app_lib::engine::svn_follow::{follow_auto, AutoFollowOutcome};
    use app_lib::engine::svn_sync::{check_sync, SyncVerdict};
    use app_lib::engine::svn_tombstone::fault::{self, Point};
    for refuse in [false, true] {
        let fx = hybrid_with_colleague();
        fx.colleague_commits("Code/A.cs", &format!("colleague {refuse}\n"));
        svn(&fx, &["update"]);
        let _armed = refuse.then(|| fault::arm(Point::NodeStatusRefused));
        // 注入真的在这个线程上生效（跟进的复核也在这个线程上跑），否则 refuse = true 那一轮什么也没证明
        // （独立 review 第 3 条）
        assert_eq!(
            node_statuses(&fx.wc_str(), &code())
                .err()
                .is_some_and(|why| why.starts_with("测试注入：")),
            refuse,
            "refuse = {refuse}：注入与否和读 wc.db 的结果对不上"
        );
        let out = follow_auto(&fx.wc_str(), "op1")
            .unwrap_or_else(|e| panic!("refuse = {refuse}：{}: {}", e.code, e.message));
        assert!(
            matches!(out, AutoFollowOutcome::Done { .. }),
            "refuse = {refuse}：{out:?}"
        );
        assert_eq!(
            check_sync(&fx.wc_str()).unwrap().verdict,
            SyncVerdict::InSync,
            "refuse = {refuse}：跟进完应当一致"
        );
    }
}

/// 手动量耗时（只读）：`JKK_PERF_WC=<工作副本> JKK_PERF_WHITELIST=a/,b/ cargo test --test svn_recheck_wcdb
/// -- --ignored --nocapture timing`。两条路各跑三轮，打印每轮毫秒数与节点数。
#[test]
#[ignore = "手动量耗时，要一个大的工作副本"]
fn timing_wc_db_against_svn_status() {
    let wc = std::env::var("JKK_PERF_WC").expect("设 JKK_PERF_WC");
    let whitelist: Vec<String> = std::env::var("JKK_PERF_WHITELIST")
        .expect("设 JKK_PERF_WHITELIST")
        .split(',')
        .map(str::to_string)
        .collect();
    for round in 1..=3 {
        let t = std::time::Instant::now();
        let db = node_statuses(&wc, &whitelist);
        let db_ms = t.elapsed().as_millis();
        let t = std::time::Instant::now();
        let wcs = enumerate_wcs(&wc, &whitelist).unwrap();
        let by_svn = read_node_status(&wc, &whitelist, &wcs).unwrap();
        let svn_ms = t.elapsed().as_millis();
        println!(
            "round {round}: wc.db {db_ms} ms ({}), svn status {svn_ms} ms ({} 个节点)",
            db.as_ref()
                .map(|n| format!("{} 个节点", n.len()))
                .unwrap_or_else(|e| format!("退回：{e}")),
            by_svn.len()
        );
    }
}

#[test]
fn a_whitelist_entry_outside_any_working_copy_falls_back() {
    // 往上一路找不到 `.svn/wc.db`
    let plain = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(plain.path().join("Code")).unwrap();
    let root: &Path = plain.path();
    let why = node_statuses(root.to_str().unwrap(), &code()).expect_err("应当退回");
    assert!(why.starts_with("白名单不在工作副本里："), "实际：{why}");
}
