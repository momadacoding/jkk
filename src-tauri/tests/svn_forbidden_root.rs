#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! SVN 账号没有仓库根的读权限、只能读写工作副本所在的子目录：该走通的走通，读不了时说清是权限。
//!
//! 用真的 svnserve + authz。svnserve 拒绝时只报 E170001、不带地址；http 服务器报 E170013 + E175013
//! （后者造不出来，按现场的原话写在 `svn_tombstone` 的单元测试里）。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::git_cli::run_git;
use app_lib::engine::svn_follow::{follow_auto, AutoFollowOutcome};
use app_lib::engine::svn_sync_out_check::preview_sync_out;
use app_lib::engine::svn_tombstone::{confirm_absent, server_head_rev};
use app_lib::engine::svn_wc::enumerate_wcs;
use svn_fixtures::{hybrid_with_forbidden_root, svn_cmd, SvnFixture};

const DENY_ALL: &str = "[/]\n* =\n";

fn git(fx: &SvnFixture, args: &[&str]) -> String {
    run_git(&fx.wc_str(), args).unwrap().trim().to_string()
}
fn write(fx: &SvnFixture, rel: &str, s: &str) {
    std::fs::write(fx.wc().join(rel), s).unwrap();
}

#[test]
fn a_partial_follow_with_a_deleted_file_succeeds() {
    let Some((fx, _serve)) = hybrid_with_forbidden_root() else {
        return;
    };
    // 冲突：分支上是中间版本，SVN 上已经是另一版
    write(&fx, "Code/A.cs", "a2\n");
    git(&fx, &["commit", "-qam", "中间版本"]);
    write(&fx, "Code/A.cs", "a3\n");
    svn_cmd(
        &fx.wc(),
        &[
            "commit",
            "-m",
            "mine",
            "--non-interactive",
            "--",
            "Code/A.cs",
        ],
    );
    // 同事删了一个基线里有的文件，本地已经更新：要问服务器才知道是删了还是被排除了
    svn_cmd(&fx.wc2(), &["update", "--non-interactive"]);
    svn_cmd(
        &fx.wc2(),
        &["delete", "--non-interactive", "--", "Code/B.cs"],
    );
    svn_cmd(&fx.wc2(), &["commit", "-m", "rm", "--non-interactive"]);
    svn_cmd(&fx.wc(), &["update", "--non-interactive"]);

    match follow_auto(&fx.wc_str(), "auto1").unwrap() {
        AutoFollowOutcome::Done { report } => {
            let held: Vec<&str> = report.held_back.iter().map(|h| h.path.as_str()).collect();
            assert_eq!(held, ["Code/A.cs"]);
        }
        other => panic!("应当部分跟进：{other:?}"),
    }
    assert_eq!(
        git(&fx, &["ls-tree", "-r", "--name-only", "svn/base"]),
        "Code/A.cs"
    );
}

#[test]
fn the_delivery_check_passes_and_names_the_address_when_it_cannot_be_read() {
    let Some((fx, serve)) = hybrid_with_forbidden_root() else {
        return;
    };
    write(&fx, "Code/A.cs", "a2\n");
    git(&fx, &["commit", "-qam", "work"]);
    let p = preview_sync_out(&fx.wc_str()).unwrap();
    assert_eq!(p.remote_rev, p.baseline_rev);

    // 工作副本自己的地址也读不了
    serve.set_authz(DENY_ALL);
    let e = preview_sync_out(&fx.wc_str()).unwrap_err();
    assert!(
        e.message.contains("账号没有权限读取这个地址"),
        "{}",
        e.message
    );
    assert!(
        e.message.contains(&format!("{}/P", serve.root)),
        "带上地址：{}",
        e.message
    );
    assert!(!e.message.contains("连"), "不是连接的问题：{}", e.message);

    // 服务器真的没了：仍然停下，说的是连接
    let head = git(&fx, &["rev-parse", "HEAD"]);
    drop(serve);
    let e = preview_sync_out(&fx.wc_str()).unwrap_err();
    assert_eq!(e.code, "sync_out_server_unreachable");
    assert!(e.message.contains("能连上 SVN 服务器"), "{}", e.message);
    assert!(!e.message.contains("权限"), "{}", e.message);
    assert_eq!(git(&fx, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_failed_login_is_reported_as_a_login_problem() {
    let Some((fx, serve)) = hybrid_with_forbidden_root() else {
        return;
    };
    write(&fx, "Code/A.cs", "a2\n");
    git(&fx, &["commit", "-qam", "work"]);
    for anon in ["none", "read"] {
        serve.require_login(anon);
        let e = preview_sync_out(&fx.wc_str()).unwrap_err();
        assert!(
            e.message.contains("重新输入账号密码"),
            "{anon}: {}",
            e.message
        );
        assert!(!e.message.contains("账号没有权限"), "{anon}: {}", e.message);
        assert!(!e.message.contains("请确认能连上"), "{anon}: {}", e.message);
    }
}

#[test]
fn the_head_and_deletion_queries_name_the_address_they_could_not_read() {
    let Some((fx, serve)) = hybrid_with_forbidden_root() else {
        return;
    };
    let wc = fx.wc_str();
    let units = enumerate_wcs(&wc, &["Code/".to_string()]).unwrap();
    serve.set_authz(DENY_ALL);
    let e = server_head_rev(&wc, &units).unwrap_err();
    assert!(e.message.contains("没有权限读取"), "{}", e.message);
    assert!(e.message.contains(&units[0].url), "{}", e.message);

    let url = format!("{}/P/Code/A.cs@2", serve.root);
    let e = confirm_absent(&wc, &[("Code/A.cs".to_string(), url.clone())]).unwrap_err();
    assert!(e.message.contains("没有权限读取"), "{}", e.message);
    assert!(e.message.contains(&url), "{}", e.message);
}
