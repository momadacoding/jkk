#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! `svn update` 失败的分类与提示（2026-11-27 事故报告第 ⑥ 条）。
//!
//! 前三条 stderr 是 2026-11-28 在临时 fixture 里用 SlikSvn 1.14.2 实测的原话（只把长路径换短）：
//! - E200033：另一个进程对 `.svn/wc.db` 持 `BEGIN EXCLUSIVE` 时跑 `svn update`，等了约 14 秒后报错
//! - E155004：在 `WC_LOCK` 里登记一把根目录锁（中断的 svn 操作留下的就是它）
//! - E155009 + E720005：PowerShell 以 share=Read 打开要更新的文件（Unity 式占用）

use app_lib::engine::svn_update_failure::{UpdateFailure, CLEANUP};

const DB_BUSY: &str = "svn: E200033: Another process is blocking the working copy database, \
or the underlying filesystem does not support file locking; if the working copy is on a network \
filesystem, make sure file locking has been enabled on the file server\n\
svn: E200033: sqlite[S5]: database is locked, executing statement 'PRAGMA case_sensitive_like=1;\
PRAGMA synchronous=OFF;PRAGMA recursive_triggers=ON;PRAGMA foreign_keys=OFF;\
PRAGMA locking_mode = NORMAL;PRAGMA journal_mode = TRUNCATE;'\n";

const WC_LOCKED: &str =
    "svn: E155004: Run 'svn cleanup' to remove locks (type 'svn help cleanup' for details)\n\
svn: E155004: Working copy 'C:\\fx\\wc' locked.\n\
svn: E155004: 'C:\\fx\\wc' is already locked.\n";

const FILE_IN_USE: &str = "svn: E155009: Failed to run the WC DB work queue associated with \
'C:\\fx\\wc', work item 2 (file-install A.cs 1 0 1 1)\n\
svn: E720005: Can't move 'C:\\fx\\wc\\.svn\\tmp\\svn-D99FBBDD' to 'C:\\fx\\wc\\A.cs': Access is denied.  \n";

#[test]
fn the_incident_lock_timeout_is_a_busy_database_not_the_network() {
    let k = UpdateFailure::classify(DB_BUSY);
    assert_eq!(k, UpdateFailure::DbBusy);
    let head = k.headline("svn update 失败了");
    assert!(head.contains(".svn/wc.db"), "{head}");
    assert!(!head.contains("VPN"), "{head}");
    // 锁超时时 update 可能已经写了一半，回不回退都要 Clean up
    assert!(k.steps(false).contains(CLEANUP), "{}", k.steps(false));
}

#[test]
fn svnserve_tells_a_missing_permission_from_a_failed_login_only_by_its_words() {
    // 两种都是 E170001（2027-01-01 用带 password-db 的 svnserve 实测）
    assert_eq!(
        UpdateFailure::classify("svn: E170001: Authorization failed\n"),
        UpdateFailure::Forbidden
    );
    assert_eq!(
        UpdateFailure::classify(
            "svn: E170013: Unable to connect to a repository at URL 'svn://x/P'\n\
             svn: E170001: Authentication error from server: Password incorrect\n"
        ),
        UpdateFailure::Auth
    );
    // 允许匿名读的服务器：会话已经打开，没有 E170013 那行
    assert_eq!(
        UpdateFailure::classify("svn: E170001: Can't get username or password\n"),
        UpdateFailure::Auth
    );
}

#[test]
fn a_leftover_write_lock_asks_for_cleanup() {
    let k = UpdateFailure::classify(WC_LOCKED);
    assert_eq!(k, UpdateFailure::WcLocked);
    assert!(k.steps(false).contains(CLEANUP));
}

#[test]
fn a_held_file_is_reported_as_in_use_not_as_an_unfinished_work_queue() {
    // E155009 在前、真正的原因 E720005 在后：不能按第一个码归成「上次操作没跑完」
    let k = UpdateFailure::classify(FILE_IN_USE);
    assert_eq!(k, UpdateFailure::FileInUse);
    // 原因在前、Clean up 在后：文件还被占着时 Clean up 跑工作队列会撞上同一个文件
    let steps = k.steps(false);
    assert!(steps.starts_with("请先关掉占着文件的程序"), "{steps}");
    assert!(steps.ends_with(CLEANUP), "{steps}");
    // E720005 也是只读、权限不够的码（review 第 6 条）
    assert!(k.cause().unwrap().contains("只读"));
}

#[test]
fn an_unfinished_work_queue_on_its_own_asks_for_cleanup() {
    // review 第 4 条：E155009 底下不是拒绝访问时，同样要 Clean up 才能接着用
    let s = "svn: E155009: Failed to run the WC DB work queue associated with 'C:\\fx\\wc', \
             work item 2 (file-install A.cs 1 0 1 1)\n\
             svn: E200002: Something else went wrong\n";
    let k = UpdateFailure::classify(s);
    assert_eq!(k, UpdateFailure::WcLocked);
    assert!(k.steps(false).contains(CLEANUP));
}

#[test]
fn auth_advice_never_tells_the_user_to_run_svn_update() {
    // review 第 2 条：回退之后分支在旧基线上，叫人去 TortoiseSVN Update 会让基线失同步
    let k = UpdateFailure::Auth;
    for interrupted in [false, true] {
        let steps = k.steps(interrupted);
        assert!(!steps.contains("Update"), "{steps}");
        assert!(steps.contains("Repo-browser"), "{steps}");
    }
    // review 第 3 条：跑了一半时锁先清掉，否则重新登录用的那次 svn 操作会报「工作副本被锁」
    assert!(k.steps(true).starts_with(&format!("请先{CLEANUP}，再")));
}

#[test]
fn auth_beats_the_connect_line_it_comes_with() {
    // 未实测（fixture 造不出认证失败），按 svn 错误码表：认证失败也会先报一行 E170013
    let s = "svn: E170013: Unable to connect to a repository at URL 'https://x/svn'\n\
             svn: E215004: No more credentials or we tried too many times.\n";
    assert_eq!(UpdateFailure::classify(s), UpdateFailure::Auth);
}

#[test]
fn a_forbidden_address_is_not_blamed_on_the_connection() {
    // 现场的原话：http 服务器拒绝读取时先报一行 E170013
    let s = "svn: E170013: Unable to connect to a repository at URL 'https://x/svn'\n\
             svn: E175013: Access to '/svn' forbidden\n";
    let k = UpdateFailure::classify(s);
    assert_eq!(k, UpdateFailure::Forbidden);
    assert!(k.headline("svn update 失败了").contains("没有权限"));
    assert!(!k.headline("svn update 失败了").contains("VPN"));
    assert!(k.steps(false).contains("管理员"), "{}", k.steps(false));
}

#[test]
fn network_failures_say_vpn_and_need_no_cleanup_unless_interrupted() {
    let s = "svn: E170013: Unable to connect to a repository at URL 'https://x/svn'\n\
             svn: E731001: No such host is known.\n";
    let k = UpdateFailure::classify(s);
    assert_eq!(k, UpdateFailure::Unreachable);
    assert!(k.headline("svn update 失败了").contains("VPN"));
    assert!(!k.steps(false).contains("Clean up"), "{}", k.steps(false));
    // 跑到一半断网，工作副本上会留锁
    assert!(k.steps(true).contains(CLEANUP), "{}", k.steps(true));
}

#[test]
fn an_unknown_failure_does_not_guess_a_cause() {
    for s in ["svn: E999999: something new\n", "", "no code at all"] {
        let k = UpdateFailure::classify(s);
        assert_eq!(k, UpdateFailure::Other, "{s:?}");
        assert_eq!(k.cause(), None);
        assert_eq!(k.headline("svn update 失败了"), "svn update 失败了");
        assert!(!k.steps(true).contains("VPN"));
    }
}

#[test]
fn codes_inside_paths_or_messages_are_not_mistaken_for_error_codes() {
    // 码要以 `E` 开头、6 位数字、紧跟冒号：路径里的 `E200033x` 或文字里的 E200033 不算
    let s = "svn: E160013: '/trunk/E200033x' path not found\n";
    assert_eq!(UpdateFailure::classify(s), UpdateFailure::Other);
}
