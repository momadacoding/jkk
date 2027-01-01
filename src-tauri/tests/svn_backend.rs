#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 仓库识别与能力声明。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::commands::repo::{probe_svn_environment, read_capabilities};
use app_lib::engine::svn_exclude::{generate_exclude, write_exclude};
use app_lib::vcs::{backend_for, detect_repo_kind, RepoKind};
use std::fs;
use std::process::Command;
use svn_fixtures::svn_repo;
use tempfile::TempDir;

fn git_init(dir: &std::path::Path) {
    for args in [
        vec!["init"],
        vec!["config", "user.email", "t@t"],
        vec!["config", "user.name", "T"],
    ] {
        let out = Command::new("git")
            .current_dir(dir)
            .args(&args)
            .output()
            .expect("git not found");
        assert!(
            out.status.success(),
            "git {args:?} 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

fn write_config(dir: &std::path::Path, url: &str) {
    fs::create_dir_all(dir.join(".git")).unwrap();
    fs::write(
        dir.join(".git/mygitclient.json"),
        format!(
            r#"{{"version":1,"mode":"svn-git","svnUrl":"{url}",
                 "whitelist":["Code/"],"extensions":[".cs"],
                 "baselineBranch":"svn/base"}}"#
        ),
    )
    .unwrap();
}

/// 把一个 SVN 工作副本布置成完整的混合仓库：`.svn` + `.git` + 配置 + exclude。
fn hybrid(fx: &svn_fixtures::SvnFixture) {
    git_init(&fx.wc());
    write_config(&fx.wc(), "file:///whatever");
    let w = vec!["Code/".to_string()];
    let e = vec![".cs".to_string()];
    write_exclude(&fx.wc_str(), &generate_exclude(&w, &e)).unwrap();
}

#[test]
fn a_plain_git_repo_is_detected_as_git() {
    let dir = TempDir::new().unwrap();
    git_init(dir.path());
    assert_eq!(
        detect_repo_kind(dir.path().to_str().unwrap()),
        RepoKind::Git
    );
}

#[test]
fn a_directory_with_neither_marker_still_yields_a_backend() {
    // 本 Task 给 backend_for 新开了三条 Err 分支。既有行为是「任何目录都能拿到
    // 一个后端，出不出错交给下游 git2 去说」——「打开文件夹」那条路径依赖它。
    // 没有这条测试，新加的分支哪天多吃了一种目录也不会有人发现。
    let dir = TempDir::new().unwrap();
    assert_eq!(
        detect_repo_kind(dir.path().to_str().unwrap()),
        RepoKind::Git
    );
    assert!(backend_for(dir.path().to_str().unwrap()).is_ok());
}

#[test]
fn an_svn_working_copy_without_git_is_uninitialized() {
    let fx = svn_repo();
    assert_eq!(detect_repo_kind(&fx.wc_str()), RepoKind::SvnUninitialized);
}

#[test]
fn svn_plus_git_without_config_is_suspicious() {
    // spec §6.1：可能是别人留下的 .git，阻断并提示，不要猜。
    let fx = svn_repo();
    git_init(&fx.wc());
    assert_eq!(detect_repo_kind(&fx.wc_str()), RepoKind::SvnSuspicious);
}

#[test]
fn svn_plus_git_plus_config_is_hybrid() {
    let fx = svn_repo();
    hybrid(&fx);
    assert_eq!(detect_repo_kind(&fx.wc_str()), RepoKind::SvnHybrid);
}

#[test]
fn detection_checks_svn_before_git() {
    // 混合仓库两者都有，先查 .git 就会永远判成普通 git 仓库（spec §6.1）。
    let fx = svn_repo();
    hybrid(&fx);
    assert_ne!(detect_repo_kind(&fx.wc_str()), RepoKind::Git);
}

#[test]
fn the_two_blocking_states_carry_different_error_codes() {
    // 「有 .svn 无 .git」和「.svn + 无配置的 .git」都拒绝打开，但**引导完全相反**：
    // 前者是「来走初始化向导」，后者是「先查清这个 .git 哪来的，别直接用」。
    // 塌缩成同一个错误码就等于把两条相反的指引合并了（spec §6.1）。
    // `Box<dyn Vcs>` 没有 Debug，`expect_err` 用不了，走 `.err()`
    let fx = svn_repo();
    let uninit = backend_for(&fx.wc_str())
        .err()
        .expect("未初始化的工作副本必须阻断");
    assert_eq!(uninit.code, "svn_not_initialized");

    git_init(&fx.wc());
    let suspicious = backend_for(&fx.wc_str()).err().expect("可疑仓库必须阻断");
    assert_eq!(suspicious.code, "svn_unconfigured_git");

    assert_ne!(uninit.code, suspicious.code);
}

#[test]
fn a_hybrid_repo_with_a_broken_config_fails_at_open() {
    // 配置坏了不能当成「可疑」，也不能半个坏配置流到下游——SvnGitBackend::open
    // 就地校验。错误码沿用 Task 3 的 svn_config，前端的引导是「去修配置」。
    let fx = svn_repo();
    git_init(&fx.wc());
    fs::write(
        fx.wc().join(".git/mygitclient.json"),
        r#"{"version":1,"mode":"svn-git","svnUrl":"file:///x",
            "whitelist":["../etc"],"extensions":[".cs"],"baselineBranch":"svn/base"}"#,
    )
    .unwrap();
    // 判定层看得到配置文件，所以是 Hybrid；拦截发生在 open()
    assert_eq!(detect_repo_kind(&fx.wc_str()), RepoKind::SvnHybrid);
    let err = backend_for(&fx.wc_str())
        .err()
        .expect("坏配置必须在打开时就失败");
    assert_eq!(err.code, "svn_config");
}

#[test]
fn a_hybrid_repo_whose_head_has_no_commit_refuses_to_open_in_chinese() {
    // 普通 git 仓库允许空 HEAD（tests/unborn_head.rs），混合仓库不允许：第二档、跟进都以
    // HEAD 上的提交为前提。`hybrid` 只 git init、不提交，正是这个形态。
    let fx = svn_repo();
    hybrid(&fx);
    let backend = backend_for(&fx.wc_str()).unwrap();
    let err = backend.open().expect_err("混合仓库的空 HEAD 必须拒绝");
    assert_eq!(err.code, "svn_unborn_head");
    assert!(err.message.contains("还没有提交"), "实际：{}", err.message);
}

#[test]
fn a_git_backend_advertises_every_capability() {
    let dir = TempDir::new().unwrap();
    git_init(dir.path());
    let caps = backend_for(dir.path().to_str().unwrap())
        .unwrap()
        .capabilities();
    assert!(caps.worktrees && caps.tags && caps.remotes);
    assert!(caps.pull_requests && caps.cherry_pick && caps.patches);
}

#[test]
fn an_svn_backend_hides_the_git_only_entries() {
    // Phase 0 的交接明确警告过：这些命令**没有进接缝**，仍会直连 git。
    // 光靠 trait 拦不住它们，必须靠 capabilities + 前端不渲染入口。
    let fx = svn_repo();
    hybrid(&fx);
    let caps = backend_for(&fx.wc_str()).unwrap().capabilities();
    assert!(!caps.worktrees, "SVN 模式下 worktree 整块隐藏");
    assert!(!caps.tags);
    assert!(!caps.remotes);
    assert!(!caps.pull_requests);
    assert!(!caps.cherry_pick);
    assert!(!caps.patches);
}

#[test]
fn the_read_capabilities_command_returns_what_the_backend_says() {
    // 直接调命令函数本体。这**不能**替代真实窗口验证——Tauri 的
    // snake_case ↔ camelCase 参数名转换发生在 IPC 层，这里碰不到它
    // （`AGENTS.md` §7.3）。它能证明的是命令体本身没有绕过 backend_for
    // 自己拼一套判定，以及错误照常向上抛。
    let fx = svn_repo();
    hybrid(&fx);
    let caps = read_capabilities(fx.wc_str()).unwrap();
    assert_eq!(caps, backend_for(&fx.wc_str()).unwrap().capabilities());
    assert!(!caps.worktrees);

    let dir = TempDir::new().unwrap();
    git_init(dir.path());
    assert!(
        read_capabilities(dir.path().to_string_lossy().to_string())
            .unwrap()
            .worktrees
    );

    // 打不开的仓库要报错，不能悄悄返回一个「全都不支持」的能力集合
    // ——那会让界面变成一块空白，而不是一条错误横幅。
    let blocked = svn_repo();
    let err = read_capabilities(blocked.wc_str()).expect_err("未初始化的工作副本必须报错");
    assert_eq!(err.code, "svn_not_initialized");
}

#[test]
fn capabilities_serializes_to_the_exact_field_names_the_frontend_reads() {
    // `AGENTS.md` §7.3：Rust 与 JS 之间的字段名转换**没有编译期检查**。
    // `tsc` 只看 `src/engine/capabilities.ts` 里的接口声明，它不知道 Rust 那边
    // 真正吐出来的是什么；`#[serde(rename_all = "camelCase")]` 哪天被删掉，
    // JS 会拿到 `pull_requests` → 读 `caps.pullRequests` 得到 `undefined`
    // → falsy → **入口莫名其妙全消失了**，而两侧都编译通过、没有任何报错。
    //
    // 这条把那层转换的结果钉死在一组字面量上。下面这几个键必须与
    // `src/engine/capabilities.ts` 的 `interface Capabilities` 逐字一致。
    let json = serde_json::to_value(app_lib::vcs::Capabilities::all()).unwrap();
    let obj = json.as_object().expect("Capabilities 应当序列化成对象");
    let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "cherryPick",
            "patches",
            "pullRequests",
            "remotes",
            "tags",
            "vcs",
            "worktrees",
        ],
        "字段名与前端 interface Capabilities 对不上"
    );
    // `vcs` 是字符串，其余仍然全是 true。分开断言而不是「所有值都是 true」——
    // 后者在加了非布尔字段之后就不成立了。
    assert_eq!(obj["vcs"], serde_json::Value::String("git".into()));
    assert!(obj
        .iter()
        .filter(|(k, _)| k.as_str() != "vcs")
        .all(|(_, v)| v == &serde_json::Value::Bool(true)));
}

// ---------------------------------------------------------------------------
// Phase 1b：四个新命令的返回类型也要把字段名钉住
//
// 同样的理由（`AGENTS.md` §7.3）：`tsc` 只看 `src/engine/svnInit.ts` 里的接口
// 声明，它不知道 Rust 那边真正吐出来的是什么。
// ---------------------------------------------------------------------------

fn keys_of(v: &serde_json::Value) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .expect("应当序列化成对象")
        .keys()
        .cloned()
        .collect();
    k.sort();
    k
}

#[test]
fn preflight_serializes_to_camel_case_and_keeps_the_dirty_list_off_the_wire() {
    let json = serde_json::to_value(app_lib::engine::svn_preflight::Preflight {
        node_rev: 7,
        repos_root: "file:///x".into(),
        uuid: "u".into(),
        // 非空，否则「它没被序列化」这件事证明不了——空 Vec 序列化出来也是看不见的
        dirty: vec![app_lib::engine::svn_xml::StatusEntry {
            path: "Code/A.cs".into(),
            item: "modified".into(),
            props: "none".into(),
            wc_locked: false,
            revision: Some(7),
            copied: false,
            schedule: None,
        }],
        // 计划 Task 5：允许混合版本时带上的节点状态，同样不过 IPC
        nodes: Some(vec![app_lib::engine::svn_xml::NodeStatus {
            path: "Code/A.cs".into(),
            item: "normal".into(),
            node_rev: Some(7),
            commit_rev: Some(7),
            author: None,
            wc_locked: false,
            tree_conflicted: false,
            copied: false,
            changelist: None,
        }]),
    })
    .unwrap();
    assert_eq!(keys_of(&json), vec!["nodeRev", "reposRoot", "uuid"]);
    assert_eq!(json["nodeRev"], 7);
    // `dirty` 带 `#[serde(skip)]` 是有意的：真实工程上它可能有几千条（白名单底下
    // 每个未版本控制文件都算），而前端一条都不需要。这条断言防的是有人顺手把
    // skip 去掉——那会让每次 preflight 都往 IPC 上搬几千条路径。
    assert!(
        json.get("dirty").is_none(),
        "脏清单不该过 IPC。实际 JSON：{json}"
    );
}

#[test]
fn init_preflight_flattens_the_preflight_and_adds_the_gitignore_conflicts() {
    // 前端 `InitPreflight extends Preflight`：三个原有键必须在顶层，不能套一层 `preflight`
    let json = serde_json::to_value(app_lib::engine::svn_init::InitPreflight {
        preflight: app_lib::engine::svn_preflight::Preflight {
            node_rev: 7,
            repos_root: "file:///x".into(),
            uuid: "u".into(),
            dirty: vec![],
            nodes: None,
        },
        gitignore_conflicts: vec![],
    })
    .unwrap();
    assert_eq!(
        keys_of(&json),
        vec!["gitignoreConflicts", "nodeRev", "reposRoot", "uuid"]
    );
    assert_eq!(json["gitignoreConflicts"], serde_json::json!([]));
}

#[test]
fn the_three_health_states_serialize_as_a_discriminated_union() {
    // 前端要按结果分三种显示（spec §6.8.6），所以判别字段必须稳定。
    // serde 默认的外部标签会吐成 `{"Verified":{"rev":1}}`——键名带大写、
    // 还要多剥一层。这里用 `#[serde(tag = "status")]` 压平成前端好读的形状。
    use app_lib::engine::svn_health::Health;

    let v = serde_json::to_value(Health::Verified {
        rev: 12346,
        unverified: vec![],
    })
    .unwrap();
    assert_eq!(v["status"], "verified");
    assert_eq!(v["rev"], 12346);
    // 空数组也必须**出现**：前端无条件读 `h.unverified.length`，
    // 字段缺席会在运行时炸，而 TS 的类型检查看不到 IPC 这一层。
    assert_eq!(v["unverified"], serde_json::json!([]));

    let vu = serde_json::to_value(Health::Verified {
        rev: 7,
        unverified: vec!["Code/A.cs".into()],
    })
    .unwrap();
    assert_eq!(vu["status"], "verified");
    assert_eq!(vu["unverified"][0], "Code/A.cs");

    let l = serde_json::to_value(Health::Lying {
        files: vec!["Code/A.cs".into()],
    })
    .unwrap();
    assert_eq!(l["status"], "lying");
    assert_eq!(l["files"][0], "Code/A.cs");

    let n = serde_json::to_value(Health::NotChecked {
        reason: "断网了".into(),
    })
    .unwrap();
    assert_eq!(n["status"], "notChecked");
    assert_eq!(n["reason"], "断网了");
}

#[test]
fn init_and_rebuild_reports_serialize_to_camel_case() {
    use app_lib::engine::svn_health::Health;
    use app_lib::engine::svn_init::{InitReport, RebuildReport};

    let init = serde_json::to_value(InitReport {
        node_rev: 1,
        baseline: "abc".into(),
        health: Health::Verified {
            rev: 1,
            unverified: vec![],
        },
        pinned: vec![app_lib::engine::svn_externals::PinnedExternal {
            defined_in: "Code".into(),
            local_path: "Code/pinA".into(),
            pinned_rev: 1,
        }],
        timings: vec![app_lib::engine::svn_init::PhaseTiming {
            phase: "预检".into(),
            millis: 12,
        }],
        gitignore: app_lib::engine::svn_init::GitignoreOutcome {
            respected: false,
            conflicts: vec![app_lib::engine::svn_gitignore::GitignoreConflict {
                path: "Code/.gitignore".into(),
                full_path: r"C:\w\Code\.gitignore".into(),
                versioned: false,
                active_after_rename: true,
                rules: vec![
                    app_lib::engine::svn_gitignore::GitignoreRule {
                        line: 1,
                        pattern: "*.exe".into(),
                        effect: app_lib::engine::svn_gitignore::RuleEffect::Excludes,
                        count: 2,
                        samples: vec!["Code/a.exe".into()],
                    },
                    app_lib::engine::svn_gitignore::GitignoreRule {
                        line: 2,
                        pattern: "!*.txt".into(),
                        effect: app_lib::engine::svn_gitignore::RuleEffect::Includes,
                        count: 1,
                        samples: vec!["Code/n.txt".into()],
                    },
                ],
            }],
            disabled: vec![app_lib::engine::svn_init::RenamedGitignore {
                from: r"C:\w\Code\.gitignore".into(),
                to: r"C:\w\Code\.gitignore.jkk-disabled".into(),
            }],
        },
    })
    .unwrap();
    assert_eq!(
        keys_of(&init),
        vec![
            "baseline",
            "gitignore",
            "health",
            "nodeRev",
            "pinned",
            "timings"
        ]
    );
    assert_eq!(keys_of(&init["timings"][0]), vec!["millis", "phase"]);
    // 前端 `svnInit.ts` 的 GitignoreOutcome / GitignoreConflict / GitignoreRule 按这些键读
    let g = &init["gitignore"];
    assert_eq!(keys_of(g), vec!["conflicts", "disabled", "respected"]);
    assert_eq!(
        keys_of(&g["conflicts"][0]),
        vec![
            "activeAfterRename",
            "fullPath",
            "path",
            "rules",
            "versioned"
        ]
    );
    assert_eq!(g["conflicts"][0]["activeAfterRename"], true);
    assert_eq!(
        keys_of(&g["conflicts"][0]["rules"][0]),
        vec!["count", "effect", "line", "pattern", "samples"]
    );
    assert_eq!(g["conflicts"][0]["rules"][0]["effect"], "excludes");
    assert_eq!(g["conflicts"][0]["rules"][1]["effect"], "includes");
    assert_eq!(keys_of(&g["disabled"][0]), vec!["from", "to"]);
    assert_eq!(
        keys_of(&init["pinned"][0]),
        vec!["definedIn", "localPath", "pinnedRev"]
    );

    let rebuild = serde_json::to_value(RebuildReport {
        node_rev: 2,
        old_baseline: "a".into(),
        new_baseline: "b".into(),
        health: Health::NotChecked { reason: "x".into() },
        base: app_lib::engine::svn_sync::BaseMapSummary {
            floor: 2,
            newer: 1,
            gone: 0,
        },
    })
    .unwrap();
    assert_eq!(
        keys_of(&rebuild),
        vec!["base", "health", "newBaseline", "nodeRev", "oldBaseline"]
    );
    // 计划 Task 5：前端 `RebuildReport.base` 与横幅的 `SyncStatus.base` 同一个形状
    assert_eq!(keys_of(&rebuild["base"]), vec!["floor", "gone", "newer"]);
}

#[test]
fn sync_state_serializes_to_camel_case() {
    // 与上面那条同一个理由：`snake_case → camelCase` 没有编译期检查，
    // 写错只会在运行时静默变成 `undefined`。前端 `svnJournal.ts` 的
    // `LockHolder.startedAt` / `UnfinishedSync.startedAt` 全靠这层转换。
    use app_lib::commands::svn::{SyncState, UnfinishedSync};
    use app_lib::engine::svn_journal::{Flow, Phase};
    use app_lib::engine::svn_lock::LockHolder;

    let st = serde_json::to_value(SyncState {
        locked: true,
        holder: Some(LockHolder {
            pid: 4242,
            started_at: 1_757_000_000,
            opid: "abc".into(),
        }),
        unfinished: Some(UnfinishedSync {
            flow: Flow::SyncIn,
            phase: Phase::Stashed,
            opid: "abc".into(),
            started_at: 1_757_000_000,
            rolling_back: true,
            expected_start_rev: None,
            commit_message: None,
            committed_rev: None,
            orig_branch: None,
            last_error: None,
            wip: None,
        }),
    })
    .unwrap();

    assert_eq!(keys_of(&st), vec!["holder", "locked", "unfinished"]);
    assert_eq!(keys_of(&st["holder"]), vec!["opid", "pid", "startedAt"]);
    assert_eq!(
        keys_of(&st["unfinished"]),
        vec!["flow", "opid", "phase", "rollingBack", "startedAt"]
    );
    // 值本身也钉住：前端按这两个字符串分流（spec §7.6 的 phase 表）。
    assert_eq!(st["unfinished"]["flow"], "sync_in");
    assert_eq!(st["unfinished"]["phase"], "stashed");
    // `applying-stash` 的横幅按它分方向（PR #49 review #3）
    assert_eq!(st["unfinished"]["rollingBack"], true);

    // 交付停在 `committing` 时横幅要显示这两项（Phase 3a 计划 B4）；为空时不发
    let out = serde_json::to_value(UnfinishedSync {
        flow: Flow::SyncOut,
        phase: Phase::Committing,
        opid: "o".into(),
        started_at: 1,
        rolling_back: false,
        expected_start_rev: Some(12),
        commit_message: Some("修复排版".into()),
        committed_rev: None,
        orig_branch: None,
        last_error: None,
        wip: None,
    })
    .unwrap();
    assert_eq!(
        keys_of(&out),
        vec![
            "commitMessage",
            "expectedStartRev",
            "flow",
            "opid",
            "phase",
            "rollingBack",
            "startedAt"
        ]
    );
    assert_eq!(out["flow"], "sync_out");
    assert_eq!(out["phase"], "committing");

    // 提交之后停下的，横幅标题要写「交付已提交（rN）」（2026-10-14 E2E 用户反馈）
    let out = serde_json::to_value(UnfinishedSync {
        flow: Flow::SyncOut,
        phase: Phase::PublishingBaseline,
        opid: "o".into(),
        started_at: 1,
        rolling_back: false,
        expected_start_rev: Some(10),
        commit_message: None,
        committed_rev: Some(11),
        // 横幅要点名是哪个分支：中途 HEAD 停在 svn/base 上，工具栏显示的不是它（2026-10-14 E2E）
        orig_branch: Some("e2e8".into()),
        last_error: None,
        wip: None,
    })
    .unwrap();
    assert_eq!(out["committedRev"], 11);
    assert_eq!(out["origBranch"], "e2e8");
}

#[test]
fn sync_out_shapes_serialize_to_the_exact_names_the_frontend_reads() {
    use app_lib::engine::svn_deliver::LocalOnlyCommit;
    use app_lib::engine::svn_sync_out::{SyncOutExpect, SyncOutOutcome};
    use app_lib::engine::svn_sync_out_check::{DeliverChange, SyncOutPreview};

    let p = SyncOutPreview {
        orig_branch: "work".into(),
        orig_head: "h".into(),
        baseline_oid: "b".into(),
        baseline_rev: 1,
        remote_rev: 1,
        deliver_oid: "d".into(),
        deliver_tree: "t".into(),
        changes: vec![DeliverChange {
            status: "A".into(),
            path: "Code/N.cs".into(),
        }],
        local_only: vec![LocalOnlyCommit {
            oid: "l".into(),
            subject: "mute".into(),
        }],
        outside_changes: vec![],
    };
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(
        keys_of(&v),
        vec![
            "baselineOid",
            "baselineRev",
            "changes",
            "deliverOid",
            "deliverTree",
            "localOnly",
            "origBranch",
            "origHead",
            "outsideChanges",
            "remoteRev",
        ]
    );
    assert_eq!(v["localOnly"][0]["subject"], "mute");

    let o = serde_json::to_value(SyncOutOutcome::Delivered {
        rev: 2,
        branch: "work".into(),
        local_only_left: 1,
    })
    .unwrap();
    assert_eq!(
        o,
        serde_json::json!({ "kind": "delivered", "rev": 2, "branch": "work", "localOnlyLeft": 1 })
    );
    let o = serde_json::to_value(SyncOutOutcome::RebaseConflict {
        rev: 3,
        files: vec!["a".into()],
    })
    .unwrap();
    assert_eq!(
        o,
        serde_json::json!({ "kind": "rebaseConflict", "rev": 3, "files": ["a"] })
    );
    let o = serde_json::to_value(SyncOutOutcome::Abandoned { committed: true }).unwrap();
    assert_eq!(
        o,
        serde_json::json!({ "kind": "abandoned", "committed": true })
    );

    let e: SyncOutExpect = serde_json::from_value(serde_json::json!({
        "origBranch": "work", "origHead": "h", "baselineOid": "b", "deliverTree": "t",
        "changes": [{ "status": "M", "path": "Code/A.cs" }],
        "confirmedOutside": [], "message": "m"
    }))
    .unwrap();
    assert_eq!(e.changes[0].path, "Code/A.cs");
}

#[test]
fn the_probe_svn_environment_command_reports_one_of_three_states() {
    // ⚠️ 这个命令在 Phase 1a **没有前端调用方**（它是给 1b 的初始化向导准备的），
    // 所以它的 invoke 路径没法在真实窗口里验证。这条至少把命令体和它的
    // 三态契约钉住：前端要靠这三个字符串分流「去装 / 重启应用 / 正常」，
    // 塌缩成两态就等于把「装完了但应用没重启」错报成「没装」（spec §17.1）。
    let state = probe_svn_environment().unwrap();
    assert!(
        ["available", "stale_path", "not_installed"].contains(&state.as_str()),
        "返回值必须是三态之一，实际 {state:?}"
    );
    // 开发机装了 SlikSvn（spec §17），这里应当是 available；不是的话说明
    // 探测逻辑坏了，而不是环境变了——tests/svn_cli.rs 同一前提下是绿的。
    assert_eq!(state, "available");
}

#[test]
fn an_svn_backend_still_delegates_git_reads() {
    // §16 Phase 1 验收：「能打开 SVN 仓库，本地 git 的暂存/分支/stash 可用」。
    let fx = svn_repo();
    hybrid(&fx);
    fs::write(fx.wc().join("Code/A.cs"), "changed\n").unwrap();

    let backend = backend_for(&fx.wc_str()).unwrap();
    let st = backend.status().unwrap();
    assert!(
        st.unstaged.iter().any(|f| f.path.contains("A.cs")),
        "白名单内的改动必须读得出来，实际：{:?}",
        st.unstaged
    );
    // 同一次读取还要证明 exclude 真的在生效——否则 SVN 的工作副本数据库会
    // 摆在「未跟踪文件」列表里等着用户一键 stage 进去。
    assert!(
        !st.unstaged.iter().any(|f| f.path.contains(".svn")),
        "SVN 元数据不该出现在状态列表里，实际：{:?}",
        st.unstaged
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// Phase 1c 的五个命令
// ═══════════════════════════════════════════════════════════════════════════

/// 在 fixture 上跑完初始化，得到一个可用的混合仓库。
fn init_hybrid_on(fx: &svn_fixtures::SvnFixture) {
    app_lib::engine::svn_init::init_hybrid(&app_lib::engine::svn_init::InitRequest {
        repo_root: fx.wc_str(),
        whitelist: vec!["Code/".to_string()],
        extensions: vec![".cs".to_string()],
    })
    .unwrap();
}

#[test]
fn capabilities_declare_which_vcs_backs_the_repo() {
    // 前端要据此决定「要不要发那几个 SVN 专属的 invoke」。靠「所有 git 专属能力
    // 都是 false」反推是脆的——将来某个 git 仓库恰好关掉全部可选能力时就会被
    // 当成 SVN，于是对一个普通 git 仓库每次刷新都发几个必然失败的 invoke。
    let dir = TempDir::new().unwrap();
    git_init(dir.path());
    assert_eq!(
        read_capabilities(dir.path().to_string_lossy().to_string())
            .unwrap()
            .vcs,
        "git"
    );

    let fx = svn_repo();
    init_hybrid_on(&fx);
    assert_eq!(read_capabilities(fx.wc_str()).unwrap().vcs, "svn");
}

#[test]
fn svn_read_log_never_touches_the_network() {
    // 打开仓库要先用缓存把图画出来（spec §10.2）。这条命令必须是纯本地读，
    // 缓存还不存在时返回空列表而不是报错——那只是「还没拉过」。
    let fx = svn_repo();
    init_hybrid_on(&fx);
    let got = app_lib::commands::svn::svn_read_log(fx.wc_str()).unwrap();
    assert!(got.revs.is_empty(), "还没拉过，应当是空列表，实际 {got:?}");
    assert!(!got.complete, "「还没拉过」不是「已经拉完」，实际 {got:?}");
}

#[test]
fn svn_fetch_log_populates_the_cache_and_is_idempotent() {
    let fx = svn_repo();
    init_hybrid_on(&fx);
    let first = app_lib::commands::svn::svn_fetch_log(fx.wc_str(), false, 200).unwrap();
    assert!(!first.revs.is_empty(), "拉完应当有历史");

    // 再拉一次不该产生任何差异：SVN 历史不可变，增量区间也已经覆盖到 HEAD。
    let second = app_lib::commands::svn::svn_fetch_log(fx.wc_str(), false, 200).unwrap();
    assert_eq!(first, second);

    // 缓存已落盘，纯本地读现在拿得到同一份
    assert_eq!(
        app_lib::commands::svn::svn_read_log(fx.wc_str()).unwrap(),
        first
    );
}

#[test]
fn svn_fetch_log_includes_the_baseline_anchor_even_when_it_missed_the_whitelist() {
    // C 组实测：baselineRev 通常就是一个没碰过白名单的 revision，所以孤儿 baseline
    // 是**常态**。锚点不在序列里，工作分支在图上就挂不到 SVN 主干。
    let fx = svn_fixtures::svn_repo_baseline_rev_outside_whitelist();
    init_hybrid_on(&fx);
    let baseline = app_lib::commands::svn::svn_sync_status(fx.wc_str())
        .unwrap()
        .baseline_rev;

    // 白名单 URL 的历史里确实没有它
    let got = app_lib::commands::svn::svn_fetch_log(fx.wc_str(), false, 200).unwrap();
    assert!(
        got.revs.iter().any(|e| e.rev == baseline),
        "baseline r{baseline} 必须在序列里（靠锚点补拉），实际 {:?}",
        got.revs.iter().map(|e| e.rev).collect::<Vec<_>>()
    );
}

#[test]
fn svn_fetch_log_includes_the_floor_of_a_mixed_baseline_as_an_anchor() {
    // 混合基线的 floor 与单值基线的 revision 一样，往往是个没碰过白名单的 revision。
    // 补不到的话 spliceHistory 没有 svn 节点可挂，根上的混合基线和工作分支悬在主线之外
    use app_lib::engine::git_cli::run_git;
    use app_lib::engine::svn_baseline::{create_baseline_commit_with, move_baseline_ref};
    let fx = svn_fixtures::svn_repo_baseline_rev_outside_whitelist();
    init_hybrid_on(&fx);
    let root = fx.wc_str();
    let rev_parse = |r: &str| {
        run_git(&root, &["rev-parse", r])
            .unwrap()
            .trim()
            .to_string()
    };
    let old = rev_parse("refs/heads/svn/base");
    let tree = rev_parse(&format!("{old}^{{tree}}"));
    let mut map = app_lib::engine::svn_basemap::read_base_map(&root, &old).unwrap();
    // r3 只动了白名单之外的目录
    map.floor = 3;
    map.revs.insert("Code/A.cs".to_string(), 4);
    let new = create_baseline_commit_with(&root, &tree, Some(&old), &map, &[], None).unwrap();
    move_baseline_ref(&root, &new, Some(&old)).unwrap();

    let got = app_lib::commands::svn::svn_fetch_log(fx.wc_str(), false, 200).unwrap();
    assert!(
        got.revs.iter().any(|e| e.rev == 3),
        "floor r3 必须在序列里，实际 {:?}",
        got.revs.iter().map(|e| e.rev).collect::<Vec<_>>()
    );
}

#[test]
fn svn_sync_status_and_root_revs_are_reachable_through_the_command_layer() {
    let fx = svn_repo();
    init_hybrid_on(&fx);
    let st = app_lib::commands::svn::svn_sync_status(fx.wc_str()).unwrap();
    assert_eq!(st.node_revs.len(), 1);
    let revs = app_lib::commands::svn::svn_root_revs(fx.wc_str()).unwrap();
    assert!(!revs.is_empty());
}

#[test]
fn svn_server_audit_uses_the_current_baseline_revision() {
    let fx = svn_repo();
    init_hybrid_on(&fx);
    let got = app_lib::commands::svn::svn_server_audit(fx.wc_str()).unwrap();
    // 干净仓库：服务器内容与磁盘一致
    let json = serde_json::to_value(&got).unwrap();
    assert_eq!(json["status"], "matched", "实际 {json}");
}

#[test]
fn svn_server_audit_on_a_repo_without_a_baseline_is_not_checked_rather_than_an_error() {
    // 调用方是「打开仓库」那条热路径。没有基线是一个正常状态，不该在那儿
    // 制造一条错误横幅。
    let fx = svn_repo();
    // 故意不建库
    let got = app_lib::commands::svn::svn_server_audit(fx.wc_str());
    match got {
        Ok(v) => {
            let json = serde_json::to_value(&v).unwrap();
            assert_eq!(json["status"], "notChecked", "实际 {json}");
        }
        Err(e) => panic!("不该报错，实际 {e:?}"),
    }
}

#[test]
fn the_new_commands_serialize_with_the_field_names_the_frontend_reads() {
    // 与 capabilities 那条同理：snake_case → camelCase 没有编译期检查。
    // 这里把前端真正会读的键钉死。
    let fx = svn_repo();
    init_hybrid_on(&fx);

    let st = serde_json::to_value(app_lib::commands::svn::svn_sync_status(fx.wc_str()).unwrap())
        .unwrap();
    assert!(st.get("baselineRev").is_some(), "实际 {st}");
    assert!(st.get("nodeRevs").is_some(), "实际 {st}");
    assert_eq!(st["verdict"]["kind"], "inSync", "实际 {st}");
    // Review 2 第 8 条：前端靠它给「分支跟进」入口
    assert_eq!(st["headBehindBase"], false, "实际 {st}");
    // 计划 Task 3：基线映射的摘要。前端拿它判断「基线本身是不是混合的」
    assert_eq!(st["base"]["floor"], st["baselineRev"], "实际 {st}");
    assert_eq!(st["base"]["newer"], 0, "实际 {st}");
    assert_eq!(st["base"]["gone"], 0, "实际 {st}");

    let revs =
        serde_json::to_value(app_lib::commands::svn::svn_root_revs(fx.wc_str()).unwrap()).unwrap();
    assert!(revs[0].get("wcRoot").is_some(), "实际 {revs}");

    let log = serde_json::to_value(
        app_lib::commands::svn::svn_fetch_log(fx.wc_str(), false, 200).unwrap(),
    )
    .unwrap();
    assert!(log.get("complete").is_some(), "实际 {log}");
    assert!(log["revs"][0].get("rev").is_some(), "实际 {log}");
    assert!(log["revs"][0].get("message").is_some(), "实际 {log}");
}

#[test]
fn wc_db_stamp_serializes_with_the_nanoseconds_as_a_string() {
    // 计划 Task 9。纳秒时间戳超过 JS 的 2^53，作为 JSON 数字到前端会被舍入，而前端只拿它
    // 比相等。序列化成字符串是这里要钉住的契约，不止是字段名
    let v = serde_json::to_value(app_lib::engine::svn_follow_mark::WcDbStamp {
        wc_root: "C:/wc".to_string(),
        mtime_ns: 1_793_000_000_123_456_789,
        size: 42,
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({
            "wcRoot": "C:/wc",
            "mtimeNs": "1793000000123456789",
            "size": 42,
        })
    );
}

#[test]
fn svn_user_info_serializes_in_camel_case() {
    // 计划 Task 11。两个字段都是一个词，转换后不变；这里钉的是「没值时是 null」：
    // 前端靠它判断要不要问用户，缺键和 null 在 TS 里不是同一个类型
    let v = serde_json::to_value(app_lib::engine::svn_follow_mark::SvnUserInfo {
        configured: Some("zhang".to_string()),
        detected: None,
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({ "configured": "zhang", "detected": null })
    );
}

#[test]
fn every_sync_verdict_variant_serializes_its_fields_in_camel_case() {
    // **上面那条测不到这个。** 干净仓库恒为 `InSync`，而 `InSync` 没有字段；
    // 带字段的三个变体一条都没被序列化过。
    //
    // 2026-09-16 独立 review 发现：枚举上的 `rename_all` 只重命名**变体名**，
    // 不重命名变体**内部的字段**。于是 `Diverged` 实际发出 `node_rev` /
    // `baseline_rev`，而前端 `svnSync.ts` 读的是 `nodeRev` / `baselineRev`：
    //
    // - `forward = v.nodeRev > v.baselineRev` → `undefined > undefined` = false
    //   ⇒ **工作副本前进被说成「被回退到基线之前」**，方向正好反了；
    // - 文案里插值出 `r undefined`。
    //
    // 这三个变体只能手工构造——要在集成测试里真造出 pinned 场景得另起一个
    // fixture，而这里要钉的是序列化形状，不是判定逻辑（那个 `svn_sync.rs` 里有）。
    use app_lib::engine::svn_sync::SyncVerdict;

    let locked = serde_json::to_value(SyncVerdict::WcLocked {
        dirs: vec!["Code".to_string()],
    })
    .unwrap();
    assert_eq!(locked["kind"], "wcLocked", "实际 {locked}");
    assert_eq!(locked["dirs"][0], "Code", "实际 {locked}");

    let diverged = serde_json::to_value(SyncVerdict::Diverged {
        node_rev: 9,
        baseline_rev: 4,
    })
    .unwrap();
    assert_eq!(diverged["kind"], "diverged", "实际 {diverged}");
    assert_eq!(diverged["nodeRev"], 9, "实际 {diverged}");
    assert_eq!(diverged["baselineRev"], 4, "实际 {diverged}");
    assert!(
        diverged.get("node_rev").is_none(),
        "不能同时留着 snake_case 的写法：{diverged}"
    );

    let pinned = serde_json::to_value(SyncVerdict::PinnedReset {
        node_rev: 4,
        baseline_rev: 9,
        external: "Vendor/Lib".to_string(),
    })
    .unwrap();
    assert_eq!(pinned["kind"], "pinnedReset", "实际 {pinned}");
    assert_eq!(pinned["nodeRev"], 4, "实际 {pinned}");
    assert_eq!(pinned["baselineRev"], 9, "实际 {pinned}");
    assert_eq!(pinned["external"], "Vendor/Lib", "实际 {pinned}");
}

#[test]
fn externally_advanced_serializes_camel_case() {
    // 计划 Task 3：变体带字段，`ExternalChange` 是嵌套结构体——两层都要是 camelCase，
    // 作者缺失时发 `null` 而不是整个键消失（前端按 `author === null` 判断）
    use app_lib::engine::svn_sync::{ExternalChange, SyncVerdict};

    let v = serde_json::to_value(SyncVerdict::ExternallyAdvanced {
        changed: vec![ExternalChange {
            path: "Code/A.cs".into(),
            rev: 1245,
            author: Some("zhang".into()),
        }],
        added: vec![ExternalChange {
            path: "Code/N.cs".into(),
            rev: 1246,
            author: None,
        }],
        removed: vec!["Code/Old.cs".into()],
    })
    .unwrap();
    assert_eq!(v["kind"], "externallyAdvanced", "实际 {v}");
    assert_eq!(v["changed"][0]["path"], "Code/A.cs", "实际 {v}");
    assert_eq!(v["changed"][0]["rev"], 1245, "实际 {v}");
    assert_eq!(v["changed"][0]["author"], "zhang", "实际 {v}");
    assert_eq!(
        v["added"][0].get("author"),
        Some(&serde_json::Value::Null),
        "实际 {v}"
    );
    assert_eq!(v["removed"][0], "Code/Old.cs", "实际 {v}");
}

#[test]
fn follow_outcome_serializes_to_the_exact_names_the_frontend_reads() {
    // 计划 Task 10。三层嵌套（Outcome → Report → Leak / ComposeReport），每一层都要是 camelCase；
    // 只测 Refused 的话，变体字段与结构体字段的 serde 属性写错都测不到
    use app_lib::engine::git_read::LineStat;
    use app_lib::engine::svn_follow::{
        ConflictDetail, DiskVerdict, DriftRange, Evidence, FollowOutcome, FollowReport, HeldBack,
        OverlapFile, RedrawReason,
    };
    use app_lib::engine::svn_follow_index::{ComposeReport, StageDecision};
    use app_lib::engine::svn_leak::{HunkLeak, Leak, LeakVerdict, StageTally};
    use app_lib::engine::svn_restore_local_only::{RestoreOutcome, RestoreSkip};
    use app_lib::engine::svn_sync::ExternalChange;
    use std::collections::BTreeMap;

    let v = serde_json::to_value(FollowOutcome::NeedsManual {
        at: "c".into(),
        files: vec!["Code/A.cs".into()],
        baseline_published: true,
        leaks: vec![Leak {
            branch: "work".into(),
            commit: "l".into(),
            subject: "s".into(),
            path: "Code/A.cs".into(),
            hunks: vec![HunkLeak {
                old_start: 3,
                lines: 1,
                verdict: LeakVerdict::Unknown,
                preview: None,
            }],
        }],
        acknowledged_leaks: vec![Leak {
            branch: "work".into(),
            commit: "l".into(),
            subject: "s".into(),
            path: "Code/B.cs".into(),
            hunks: vec![HunkLeak {
                old_start: 2,
                lines: 1,
                verdict: LeakVerdict::Present,
                preview: None,
            }],
        }],
        stale_disk: true,
        snapshot: vec![("s1".into(), vec!["Code/B.cs".into()])],
        details: vec![ConflictDetail {
            path: "Code/A.cs".into(),
            svn_rev: Some(7),
            svn_author: Some("li".into()),
            svn_removed: false,
            preview: Some("<<<<<<< 新基线（SVN）".into()),
            disk: Some(DiskVerdict::Refused {
                reason: "磁盘上还有冲突标记".into(),
            }),
            commit: Some("c".into()),
        }],
        base: "b".into(),
        disk_ready: false,
        commit_subjects: [("c".to_string(), "改了 A".to_string())]
            .into_iter()
            .collect(),
        redraw: Some(RedrawReason::SvnAdvanced),
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({
            "kind": "needsManual",
            "at": "c",
            "files": ["Code/A.cs"],
            "baselinePublished": true,
            "leaks": [{
                "branch": "work",
                "commit": "l",
                "subject": "s",
                "path": "Code/A.cs",
                "hunks": [{ "oldStart": 3, "lines": 1, "verdict": "unknown" }],
            }],
            "acknowledgedLeaks": [{
                "branch": "work",
                "commit": "l",
                "subject": "s",
                "path": "Code/B.cs",
                "hunks": [{ "oldStart": 2, "lines": 1, "verdict": "present" }],
            }],
            "staleDisk": true,
            "snapshot": [["s1", ["Code/B.cs"]]],
            "details": [{
                "path": "Code/A.cs",
                "svnRev": 7,
                "svnAuthor": "li",
                "svnRemoved": false,
                "preview": "<<<<<<< 新基线（SVN）",
                "disk": { "kind": "refused", "reason": "磁盘上还有冲突标记" },
                "commit": "c",
            }],
            "base": "b",
            "diskReady": false,
            "commitSubjects": { "c": "改了 A" },
            "redraw": "svnAdvanced",
        })
    );
    // 能用时前端 `ConflictDetail.disk` 读到 `{ kind: 'usable' }`
    assert_eq!(
        serde_json::to_value(DiskVerdict::Usable).unwrap(),
        serde_json::json!({ "kind": "usable" })
    );
    // 磁盘就是 SVN 新版本时读到 `{ kind: 'sameAsSvn' }`（2026-12-12 决策日志）
    assert_eq!(
        serde_json::to_value(DiskVerdict::SameAsSvn).unwrap(),
        serde_json::json!({ "kind": "sameAsSvn" })
    );

    let v = serde_json::to_value(FollowOutcome::Refused {
        code: "svn_follow_wc_locked".into(),
        message: "m".into(),
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({ "kind": "refused", "code": "svn_follow_wc_locked", "message": "m" })
    );

    // 自动跟进（事故分析 6.12）的两种结局，前端 `AutoFollowOutcome` 照这个形状读
    use app_lib::engine::svn_follow::{AutoConflict, AutoConflictFile, AutoFollowOutcome};
    let v = serde_json::to_value(AutoFollowOutcome::Skipped {
        code: "svn_auto_follow_stage".into(),
        message: "m".into(),
        conflict: None,
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({ "kind": "skipped", "code": "svn_auto_follow_stage", "message": "m" })
    );
    // 条件 7：横幅按 `conflict` 单独列出冲突文件（2026-11-19 使用报告问题 1）
    let v = serde_json::to_value(AutoFollowOutcome::Skipped {
        code: "svn_auto_follow_conflict".into(),
        message: "m".into(),
        conflict: Some(AutoConflict {
            files: vec![AutoConflictFile {
                path: "Code/A.cs".into(),
                rev: Some(7),
                author: None,
                svn_removed: false,
                mine_rev: Some(6),
            }],
            lagging: true,
        }),
    })
    .unwrap();
    assert_eq!(
        v["conflict"],
        serde_json::json!({
            "files": [{ "path": "Code/A.cs", "rev": 7, "author": null, "svnRemoved": false, "mineRev": 6 }],
            "lagging": true,
        })
    );
    let v = serde_json::to_value(AutoFollowOutcome::Done {
        report: Box::default(),
    })
    .unwrap();
    assert_eq!(v["kind"], "done");
    assert_eq!(v["report"]["verified"], false);
    assert!(v["report"]["stage"]["discarded"].is_array());

    let mut decisions = BTreeMap::new();
    decisions.insert("Code/A.cs".to_string(), StageDecision::TakeNew);
    decisions.insert("Code/B.cs".to_string(), StageDecision::KeepStaged);
    decisions.insert(
        "Code/C.cs".to_string(),
        StageDecision::Merged("blob".into()),
    );
    decisions.insert("Code/D.cs".to_string(), StageDecision::LostToNew);
    let v = serde_json::to_value(FollowOutcome::Done {
        report: Box::new(FollowReport {
            new_floor: 3,
            verified: true,
            changes: vec![ExternalChange {
                path: "Code/A.cs".into(),
                rev: 4,
                author: None,
            }],
            removed: vec!["Code/Old.cs".into()],
            dropped: vec!["c1".into()],
            rewritten: vec![("c2".into(), vec!["Code/A.cs".into()])],
            snapshot: vec![("c3".into(), vec!["Code/B.cs".into()])],
            not_rewritten: vec![("c4".into(), vec!["Code/F.cs".into()])],
            drift: vec!["Code/E.cs".into()],
            drift_lines: [(
                "Code/E.cs".to_string(),
                LineStat {
                    added: 0,
                    removed: 7,
                    binary: false,
                },
            )]
            .into_iter()
            .collect(),
            drift_range: Some(DriftRange {
                from: "b".repeat(40),
                to: "t".repeat(40),
            }),
            restorable: vec!["Code/E.cs".into()],
            restore: Some(RestoreOutcome {
                restored: vec!["Code/E.cs".into()],
                skipped: vec![RestoreSkip {
                    path: "Code/H.cs".into(),
                    reason: "不是你".into(),
                    retry: true,
                }],
                commits: [("Code/E.cs".to_string(), vec!["0a1b2c3 add".to_string()])]
                    .into_iter()
                    .collect(),
            }),
            overlap: vec![OverlapFile {
                path: "Code/F.cs".into(),
                commits: vec!["e381033 add".into()],
                matches_disk: true,
            }],
            held_back: vec![HeldBack {
                path: "Code/I.cs".into(),
                reason: "冲突".into(),
            }],
            stage: ComposeReport {
                decisions,
                uncertain: vec!["Code/B.cs".into()],
                lost: vec!["Code/D.cs".into()],
                discarded: vec!["Code/A.cs".into()],
                superseded: vec!["Code/G.cs".into()],
                partial: [(
                    "Code/D.cs".to_string(),
                    StageTally {
                        present: 1,
                        total: 2,
                    },
                )]
                .into_iter()
                .collect(),
            },
            moved_branches: vec!["feature".into()],
            behind_branches: vec![("old".into(), "冲突".into())],
            pinned_ref: Some("refs/mygitclient/follow/x".into()),
            disk_resolved: vec![("c4".into(), vec!["Code/K.cs".into()])],
            two_end: vec!["Code/L.cs".into()],
            commit_subjects: [("c1".to_string(), "中间版本".to_string())]
                .into_iter()
                .collect(),
            evidence: Evidence::Hooks,
            evidence_cutoff_ms: Some(42),
            leaks: vec![Leak {
                branch: "work".into(),
                commit: "l".into(),
                subject: "s".into(),
                path: "Code/A.cs".into(),
                hunks: vec![
                    HunkLeak {
                        old_start: 5,
                        lines: 1,
                        verdict: LeakVerdict::Present,
                        preview: Some("+log".into()),
                    },
                    HunkLeak {
                        old_start: 0,
                        lines: 0,
                        verdict: LeakVerdict::Unknown,
                        preview: None,
                    },
                ],
            }],
            acknowledged_leaks: vec![Leak {
                branch: "work".into(),
                commit: "l".into(),
                subject: "s".into(),
                path: "Code/J.cs".into(),
                hunks: vec![HunkLeak {
                    old_start: 2,
                    lines: 1,
                    verdict: LeakVerdict::Present,
                    preview: None,
                }],
            }],
        }),
    })
    .unwrap();
    assert_eq!(v["kind"], "done");
    let r = &v["report"];
    assert_eq!(r["newFloor"], 3, "实际 {v}");
    assert_eq!(r["verified"], true, "实际 {v}");
    assert_eq!(r["changes"][0]["author"], serde_json::Value::Null);
    assert_eq!(r["removed"][0], "Code/Old.cs");
    assert_eq!(r["dropped"][0], "c1");
    assert_eq!(
        r["commitSubjects"],
        serde_json::json!({ "c1": "中间版本" }),
        "实际 {v}"
    );
    assert_eq!(r["rewritten"][0], serde_json::json!(["c2", ["Code/A.cs"]]));
    assert_eq!(r["snapshot"][0], serde_json::json!(["c3", ["Code/B.cs"]]));
    assert_eq!(
        r["notRewritten"][0],
        serde_json::json!(["c4", ["Code/F.cs"]])
    );
    assert_eq!(r["drift"][0], "Code/E.cs");
    // 前端按路径取：{ added, removed, binary }
    assert_eq!(
        r["driftLines"],
        serde_json::json!({ "Code/E.cs": { "added": 0, "removed": 7, "binary": false } }),
        "实际 {v}"
    );
    // 前端拿它开外部对比：{ from, to }
    assert_eq!(
        r["driftRange"],
        serde_json::json!({ "from": "b".repeat(40), "to": "t".repeat(40) }),
        "实际 {v}"
    );
    assert_eq!(r["restorable"][0], "Code/E.cs", "实际 {v}");
    // 前端读这几个字段；retry 只在后端用，不出现在 JSON 里
    assert_eq!(
        r["restore"],
        serde_json::json!({
            "restored": ["Code/E.cs"],
            "skipped": [{ "path": "Code/H.cs", "reason": "不是你" }],
            "commits": { "Code/E.cs": ["0a1b2c3 add"] },
        }),
        "实际 {v}"
    );
    assert_eq!(
        r["overlap"][0],
        serde_json::json!({ "path": "Code/F.cs", "commits": ["e381033 add"], "matchesDisk": true })
    );
    assert_eq!(
        r["heldBack"][0],
        serde_json::json!({ "path": "Code/I.cs", "reason": "冲突" })
    );
    assert_eq!(r["movedBranches"][0], "feature");
    assert_eq!(r["behindBranches"][0], serde_json::json!(["old", "冲突"]));
    assert_eq!(r["pinnedRef"], "refs/mygitclient/follow/x", "实际 {v}");
    assert_eq!(
        r["diskResolved"],
        serde_json::json!([["c4", ["Code/K.cs"]]]),
        "实际 {v}"
    );
    assert_eq!(r["twoEnd"], serde_json::json!(["Code/L.cs"]), "实际 {v}");
    assert_eq!(r["evidence"], "hooks", "实际 {v}");
    assert_eq!(r["evidenceCutoffMs"], 42, "实际 {v}");
    assert_eq!(r["acknowledgedLeaks"][0]["path"], "Code/J.cs", "实际 {v}");
    assert_eq!(
        r["acknowledgedLeaks"][0]["hunks"][0]["oldStart"], 2,
        "实际 {v}"
    );
    // journal 里的旧报告没有这两个字段：读回来按作者 + 快照判定
    let mut old = r.clone();
    old.as_object_mut().unwrap().remove("evidence");
    old.as_object_mut().unwrap().remove("evidenceCutoffMs");
    // 6.10 之前的 journal 也没有 snapshot / drift
    old.as_object_mut().unwrap().remove("snapshot");
    // 计划 2026-11-27 之前的 journal 没有 notRewritten
    old.as_object_mut().unwrap().remove("notRewritten");
    old.as_object_mut().unwrap().remove("drift");
    // 9.1 之前的 journal 没有 restorable，自动放回之前的没有 restore
    old.as_object_mut().unwrap().remove("restorable");
    old.as_object_mut().unwrap().remove("restore");
    // 方案 B 之前的 journal 没有 overlap
    old.as_object_mut().unwrap().remove("overlap");
    // 部分自动跟进之前的 journal 没有 heldBack
    old.as_object_mut().unwrap().remove("heldBack");
    // 计划 2026-11-16 的 B 之前的 journal 没有 driftLines
    old.as_object_mut().unwrap().remove("driftLines");
    // 「对比」按钮之前的 journal 没有 driftRange
    old.as_object_mut().unwrap().remove("driftRange");
    // 提交时已确认的泄漏（设计 2026-11-16-tsvn-acknowledged-leaks）之前的 journal 没有 acknowledgedLeaks
    old.as_object_mut().unwrap().remove("acknowledgedLeaks");
    let back: FollowReport = serde_json::from_value(old).unwrap();
    assert!(back.acknowledged_leaks.is_empty());
    assert!(back.held_back.is_empty());
    assert!(back.drift_lines.is_empty());
    assert_eq!(back.drift_range, None);
    assert_eq!(
        (back.evidence, back.evidence_cutoff_ms),
        (Evidence::Heuristic, None)
    );
    assert!(back.snapshot.is_empty() && back.drift.is_empty() && back.overlap.is_empty());
    assert!(back.restorable.is_empty() && back.restore.is_none());

    let s = &r["stage"];
    assert_eq!(s["decisions"]["Code/A.cs"], "takeNew", "实际 {v}");
    assert_eq!(s["decisions"]["Code/B.cs"], "keepStaged", "实际 {v}");
    assert_eq!(
        s["decisions"]["Code/C.cs"],
        serde_json::json!({ "merged": "blob" }),
        "实际 {v}"
    );
    assert_eq!(s["decisions"]["Code/D.cs"], "lostToNew", "实际 {v}");
    assert_eq!(s["uncertain"][0], "Code/B.cs");
    assert_eq!(s["lost"][0], "Code/D.cs");
    assert_eq!(s["discarded"][0], "Code/A.cs");
    assert_eq!(s["superseded"][0], "Code/G.cs");
    assert_eq!(
        s["partial"]["Code/D.cs"],
        serde_json::json!({ "present": 1, "total": 2 })
    );
    // 方案 C 之前的 journal 没有这两个字段
    let mut old_stage = s.clone();
    old_stage.as_object_mut().unwrap().remove("superseded");
    old_stage.as_object_mut().unwrap().remove("partial");
    let back: ComposeReport = serde_json::from_value(old_stage).unwrap();
    assert!(back.superseded.is_empty() && back.partial.is_empty());

    let l = &r["leaks"][0];
    assert_eq!(
        l,
        &serde_json::json!({
            "branch": "work",
            "commit": "l",
            "subject": "s",
            "path": "Code/A.cs",
            "hunks": [
                { "oldStart": 5, "lines": 1, "verdict": "present", "preview": "+log" },
                // 没有预览时不写这个字段；9.4 之前的 journal 也没有它，读回来是 None
                { "oldStart": 0, "lines": 0, "verdict": "unknown" },
            ],
        })
    );
    let back: Leak = serde_json::from_value(l.clone()).unwrap();
    assert_eq!(back.hunks[0].preview.as_deref(), Some("+log"));
    assert_eq!(back.hunks[1].preview, None);
}

/// journal 里存着报告（`svn_journal`）：加 `commitSubjects` 之前写下的报告要能读回，说明为空
/// （计划 2026-12-02-follow-speedup-2.md §3.3）。
#[test]
fn a_follow_report_from_before_commit_subjects_reads_back() {
    use app_lib::engine::svn_follow::FollowReport;
    let mut v = serde_json::to_value(FollowReport {
        dropped: vec!["c1".into()],
        ..Default::default()
    })
    .unwrap();
    assert!(
        v.as_object_mut()
            .unwrap()
            .remove("commitSubjects")
            .is_some(),
        "前提：新报告里有这个字段 {v}"
    );
    let back: FollowReport = serde_json::from_value(v).unwrap();
    assert_eq!(back.dropped, vec!["c1".to_string()]);
    assert!(back.commit_subjects.is_empty());
}

#[test]
fn sync_in_types_cross_ipc_in_camel_case() {
    // AGENTS.md §7.3：snake_case ↔ camelCase 没有编译期检查。字段名写错只会在
    // 运行时拿到 undefined——svn_sync.rs 的 SyncVerdict 上真出过一次。
    use app_lib::engine::svn_sync_check::SyncInPreview;
    use app_lib::engine::svn_sync_in::{SyncInExpect, SyncInOutcome};

    let p = serde_json::to_value(SyncInPreview {
        orig_branch: "work".into(),
        orig_head: "h".into(),
        baseline_oid: "b".into(),
        baseline_rev: 1,
        target_rev: 2,
        catch_up_rev: Some(2),
    })
    .unwrap();
    for k in [
        "origBranch",
        "origHead",
        "baselineOid",
        "baselineRev",
        "targetRev",
        "catchUpRev",
    ] {
        assert!(p.get(k).is_some(), "SyncInPreview 缺 `{k}`：{p}");
    }
    // `None` 必须发成 `null` 而不是整个键消失：前端按 `catchUpRev === null` 判断（Task 9）
    let none = serde_json::to_value(SyncInPreview {
        orig_branch: "work".into(),
        orig_head: "h".into(),
        baseline_oid: "b".into(),
        baseline_rev: 1,
        target_rev: 1,
        catch_up_rev: None,
    })
    .unwrap();
    assert_eq!(
        none.get("catchUpRev"),
        Some(&serde_json::Value::Null),
        "{none}"
    );

    let cases = [
        (
            SyncInOutcome::Done { new_rev: 2 },
            r#"{"kind":"done","newRev":2}"#,
        ),
        (SyncInOutcome::Aborted, r#"{"kind":"aborted"}"#),
        (
            SyncInOutcome::StageLost {
                new_rev: Some(2),
                stash_oid: Some("s".into()),
                files: vec!["A".into()],
            },
            r#"{"kind":"stageLost","newRev":2,"stashOid":"s","files":["A"]}"#,
        ),
        (
            SyncInOutcome::StageLost {
                new_rev: None,
                stash_oid: None,
                files: vec![],
            },
            r#"{"kind":"stageLost","newRev":null,"stashOid":null,"files":[]}"#,
        ),
        (
            SyncInOutcome::RebaseConflict {
                files: vec!["A".into()],
            },
            r#"{"kind":"rebaseConflict","files":["A"]}"#,
        ),
        (
            SyncInOutcome::StashConflict {
                files: vec!["A".into()],
                stash_oid: "o".into(),
            },
            r#"{"kind":"stashConflict","files":["A"],"stashOid":"o"}"#,
        ),
        (
            SyncInOutcome::StashBlocked {
                collisions: vec!["N".into()],
                stash_oid: "o".into(),
            },
            r#"{"kind":"stashBlocked","collisions":["N"],"stashOid":"o"}"#,
        ),
        (
            SyncInOutcome::Released {
                stash_oid: "o".into(),
                rolled_back: true,
            },
            r#"{"kind":"released","stashOid":"o","rolledBack":true}"#,
        ),
        (
            SyncInOutcome::Settled {
                stash_oid: "o".into(),
                rolled_back: false,
            },
            r#"{"kind":"settled","stashOid":"o","rolledBack":false}"#,
        ),
    ];
    for (v, want) in cases {
        assert_eq!(serde_json::to_string(&v).unwrap(), want);
    }

    let e: SyncInExpect = serde_json::from_str(
        r#"{"origBranch":"work","origHead":"h","baselineOid":"b","confirmedOutside":["Art/x.psd"]}"#,
    )
    .unwrap();
    // 设计 2026-12-05 §5.3 去掉了 `confirmedOutside`；旧前端多传它也照常反序列化
    assert_eq!(e.orig_branch, "work");
}
