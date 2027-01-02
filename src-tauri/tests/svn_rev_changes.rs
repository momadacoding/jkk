#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言，见 clippy.toml
//! 从服务器读一个 revision 改了什么。全部在临时 fixture 上跑。

#[path = "common/svn_fixtures.rs"]
mod svn_fixtures;

use app_lib::engine::diff::DiffViewOptions;
use app_lib::engine::svn_config::{write_config, SVN_GIT_MODE};
use app_lib::engine::svn_rev_cache::cache_dir;
use app_lib::engine::svn_rev_changes::{
    svn_rev_change_diff, svn_rev_changes, SvnFileChange, SvnRevChanges, MAX_FILE_BYTES,
};
use std::path::{Path, PathBuf};
use svn_fixtures::{file_url, svn_cmd};
use tempfile::TempDir;

/// 一个 svn 仓库，`mate` 是整个仓库的工作副本（同事），`wc` 是只签出 `/trunk` 的混合仓库。
struct Fx {
    dir: TempDir,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ok = std::process::Command::new("svnadmin")
            .args(["create", "repo"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(ok.success());
        let url = file_url(&dir.path().join("repo"));
        svn_cmd(dir.path(), &["checkout", "-q", &url, "mate"]);
        let fx = Fx { dir };
        fx.put("trunk/Code/A.cs", "a1\n");
        fx.put("trunk/Code/Sub/B.cs", "b1\n");
        fx.put("trunk/Code/Sub/C.cs", "c1\n");
        fx.put("trunk/Code/Sub/美术 @2x.png", "png1\n");
        fx.put("other/x.txt", "x\n");
        fx.ci("r1");
        svn_cmd(
            fx.dir.path(),
            &["checkout", "-q", &format!("{url}/trunk"), "wc"],
        );
        let git = git2::Repository::init(fx.wc()).unwrap();
        // 不用本机的全局属性：开发机上常写着 `*.png binary`，那样就没有逐行的改动可比
        let none = fx.dir.path().join("no-attributes");
        let mut config = git.config().unwrap();
        config
            .set_str("core.attributesFile", none.to_str().unwrap())
            .unwrap();
        fx.track(&["Code/"]);
        fx
    }

    /// 白名单：这个工作副本里哪些目录算数。
    fn track(&self, whitelist: &[&str]) {
        let json = serde_json::json!({
            "mode": SVN_GIT_MODE,
            "svnUrl": file_url(&self.dir.path().join("repo")),
            "whitelist": whitelist,
            "extensions": [".cs"],
        });
        let cfg = serde_json::from_value(json).unwrap();
        write_config(&self.repo(), &cfg).unwrap();
    }

    fn mate(&self) -> PathBuf {
        self.dir.path().join("mate")
    }
    fn wc(&self) -> PathBuf {
        self.dir.path().join("wc")
    }
    fn repo(&self) -> String {
        self.wc().to_string_lossy().replace('\\', "/")
    }
    fn put(&self, path: &str, text: impl AsRef<[u8]>) {
        let p = self.mate().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn svn(&self, args: &[&str]) {
        svn_cmd(&self.mate(), args);
    }
    fn ci(&self, msg: &str) {
        self.svn(&["add", "-q", "--force", "."]);
        self.svn(&["commit", "-q", "-m", msg]);
        self.svn(&["update", "-q"]);
    }
    fn read(&self, rev: u64) -> SvnRevChanges {
        svn_rev_changes(&self.repo(), rev).unwrap()
    }
    fn open(&self, c: &SvnRevChanges, path: &str) -> SvnFileChange {
        svn_rev_change_diff(&self.repo(), c, path, &DiffViewOptions::default()).unwrap()
    }
    /// 一个文件的改动行，`+x` / `-x`。
    fn lines(&self, c: &SvnRevChanges, path: &str) -> Vec<String> {
        let SvnFileChange::Diff(d) = self.open(c, path) else {
            panic!("{path} 没有 diff");
        };
        assert_eq!(d.files.len(), 1);
        let file = &d.files[0];
        assert_eq!(file.path, path);
        let lines = file.hunks.iter().flat_map(|h| &h.lines);
        lines
            .filter(|l| l.origin != ' ')
            .map(|l| format!("{}{}", l.origin, l.content.trim_end()))
            .collect()
    }
}

/// `状态 路径 <- 旧路径`
fn files(c: &SvnRevChanges) -> Vec<String> {
    assert_eq!(c.data.files.len(), c.sides.len());
    let line = |f: &app_lib::engine::diff::FileDiff| match &f.old_path {
        Some(o) => format!("{} {} <- {o}", f.status, f.path),
        None => format!("{} {}", f.status, f.path),
    };
    c.data.files.iter().map(line).collect()
}

fn objects(repo: &Path) -> usize {
    fn count(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| if p.is_dir() { count(&p) } else { 1 })
            .sum()
    }
    count(&repo.join(".git/objects"))
}

#[test]
fn edits_additions_and_deletions_are_listed_and_read() {
    let fx = Fx::new();
    fx.put("trunk/Code/A.cs", "a2\n");
    fx.put("trunk/Code/New/N @.cs", "n1\n");
    fx.svn(&["rm", "-q", "trunk/Code/Sub/B.cs"]);
    fx.put("trunk/Code/Sub/美术 @2x.png", "png2\n");
    fx.ci("r2");
    // 后来又改、又删：看的还得是 r2 当时
    fx.put("trunk/Code/A.cs", "a3\n");
    fx.svn(&["rm", "-q", "trunk/Code/New"]);
    fx.ci("r3");

    let before = objects(&fx.wc());
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "modified Code/A.cs",
            "added Code/New/N @.cs",
            "deleted Code/Sub/B.cs",
            "modified Code/Sub/美术 @2x.png",
        ]
    );
    assert!(c.data.summary_only);
    // 新建的目录自己不算文件
    assert_eq!((c.outside, c.dirs, c.hidden), (0, 1, false));
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1", "+a2"]);
    assert_eq!(fx.lines(&c, "Code/New/N @.cs"), ["+n1"]);
    assert_eq!(fx.lines(&c, "Code/Sub/B.cs"), ["-b1"]);
    assert_eq!(fx.lines(&c, "Code/Sub/美术 @2x.png"), ["-png1", "+png2"]);
    assert_eq!(objects(&fx.wc()), before, "不该往用户的 .git 里写对象");
}

#[test]
fn the_first_revision_is_all_additions() {
    let fx = Fx::new();
    let c = fx.read(1);
    assert!(files(&c).iter().all(|f| f.starts_with("added ")));
    assert_eq!(c.data.files.len(), 4);
    // other 和里面的文件、trunk 自己
    assert_eq!(c.outside, 2);
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["+a1"]);
}

#[test]
fn a_deleted_directory_lists_what_was_in_it() {
    let fx = Fx::new();
    fx.svn(&["rm", "-q", "trunk/Code/Sub"]);
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "deleted Code/Sub/B.cs",
            "deleted Code/Sub/C.cs",
            "deleted Code/Sub/美术 @2x.png",
        ]
    );
    assert_eq!(fx.lines(&c, "Code/Sub/C.cs"), ["-c1"]);
}

#[test]
fn a_renamed_directory_is_renames_plus_what_changed_inside() {
    let fx = Fx::new();
    fx.svn(&["mv", "-q", "trunk/Code/Sub", "trunk/Code/Moved"]);
    fx.put("trunk/Code/Moved/B.cs", "b2\n");
    fx.svn(&["rm", "-q", "trunk/Code/Moved/C.cs"]);
    fx.put("trunk/Code/Moved/D.cs", "d1\n");
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "renamed Code/Moved/B.cs <- Code/Sub/B.cs",
            "added Code/Moved/D.cs",
            "renamed Code/Moved/美术 @2x.png <- Code/Sub/美术 @2x.png",
            "deleted Code/Sub/C.cs",
        ]
    );
    assert_eq!(fx.lines(&c, "Code/Moved/B.cs"), ["-b1", "+b2"]);
    assert_eq!(fx.lines(&c, "Code/Moved/D.cs"), ["+d1"]);
    assert_eq!(fx.lines(&c, "Code/Sub/C.cs"), ["-c1"]);
    assert!(matches!(
        fx.open(&c, "Code/Moved/美术 @2x.png"),
        SvnFileChange::SameText
    ));
}

#[test]
fn a_renamed_file_keeps_its_history_and_a_copy_is_a_copy() {
    let fx = Fx::new();
    fx.svn(&["mv", "-q", "trunk/Code/A.cs", "trunk/Code/Z.cs"]);
    fx.put("trunk/Code/Z.cs", "a1\nz\n");
    fx.svn(&["cp", "-q", "other/x.txt", "trunk/Code/x.txt"]);
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "renamed Code/Z.cs <- Code/A.cs",
            // 来源不在这个工作副本里，写 SVN 里的位置
            "copied Code/x.txt <- /other/x.txt",
        ]
    );
    let SvnFileChange::Diff(d) = fx.open(&c, "Code/Z.cs") else {
        panic!("改了内容");
    };
    assert_eq!(d.files[0].status, "renamed");
    assert_eq!(d.files[0].old_path.as_deref(), Some("Code/A.cs"));
    assert_eq!(fx.lines(&c, "Code/Z.cs"), ["+z"]);
}

#[test]
fn a_file_replaced_in_place_is_compared_with_the_old_one() {
    let fx = Fx::new();
    fx.svn(&["rm", "-q", "trunk/Code/A.cs"]);
    fx.put("trunk/Code/A.cs", "other\n");
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(files(&c), ["modified Code/A.cs"]);
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1", "+other"]);
}

#[test]
fn a_directory_replaced_by_a_copy_shows_both_sides() {
    let fx = Fx::new();
    fx.put("other/Sub/B.cs", "b9\n");
    fx.ci("r2");
    fx.svn(&["rm", "-q", "trunk/Code/Sub"]);
    fx.svn(&["cp", "-q", "other/Sub", "trunk/Code/Sub"]);
    fx.ci("r3");
    let c = fx.read(3);
    assert_eq!(
        files(&c),
        [
            "modified Code/Sub/B.cs",
            "deleted Code/Sub/C.cs",
            "deleted Code/Sub/美术 @2x.png",
        ]
    );
    assert_eq!(fx.lines(&c, "Code/Sub/B.cs"), ["-b1", "+b9"]);
}

#[test]
fn property_changes_and_changes_elsewhere_are_counted_not_listed_as_edits() {
    let fx = Fx::new();
    // 值随便写，svn 都存成 `*`。直接写 `*` 的话，Windows 上的 svn 会把它展开成当前目录的文件名
    fx.svn(&["propset", "-q", "svn:executable", "yes", "trunk/Code/A.cs"]);
    fx.svn(&["propset", "-q", "svn:ignore", "tmp", "trunk/Code/Sub"]);
    fx.put("other/x.txt", "x2\n");
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(files(&c), ["modified Code/A.cs"]);
    assert_eq!((c.outside, c.dirs), (1, 1));
    assert!(matches!(fx.open(&c, "Code/A.cs"), SvnFileChange::SameText));

    fx.put("other/x.txt", "x3\n");
    fx.ci("r3");
    let c = fx.read(3);
    assert!(c.data.files.is_empty());
    assert_eq!((c.outside, c.dirs, c.hidden), (1, 0, false));
}

/// 建分支：日志里只有分支目录一行，我们签出的是它底下的一截。
#[test]
fn copying_a_parent_directory_lists_only_our_part_of_it() {
    let fx = Fx::new();
    fx.svn(&["cp", "-q", "trunk", "branch"]);
    fx.put("branch/Code/A.cs", "a2\n");
    fx.ci("r2");
    let url = file_url(&fx.dir.path().join("repo"));
    svn_cmd(&fx.wc(), &["switch", "-q", &format!("{url}/branch")]);
    // 单元按配置缓存：换一种写法，免得拿到切换前的
    fx.track(&["Code"]);
    let c = fx.read(2);
    assert_eq!(c.data.files.len(), 4, "{:?}", files(&c));
    assert_eq!(files(&c)[0], "copied Code/A.cs <- /trunk/Code/A.cs");
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1", "+a2"]);
    assert_eq!(c.outside, 0);
}

#[test]
fn binary_and_huge_files_are_not_shown_as_text() {
    let fx = Fx::new();
    fx.put("trunk/Code/t.bin", [0u8, 1, 2, 0]);
    fx.put(
        "trunk/Code/huge.psd",
        vec![b'x'; MAX_FILE_BYTES as usize + 1],
    );
    fx.ci("r2");
    let c = fx.read(2);
    let SvnFileChange::Diff(d) = fx.open(&c, "Code/t.bin") else {
        panic!("小文件照常读");
    };
    assert!(d.files[0].binary);
    assert!(matches!(
        fx.open(&c, "Code/huge.psd"),
        SvnFileChange::TooLarge(n) if n == MAX_FILE_BYTES + 1
    ));
}

#[test]
fn a_missing_server_is_an_error_but_what_was_read_still_opens() {
    let fx = Fx::new();
    fx.put("trunk/Code/A.cs", "a2\n");
    fx.ci("r2");
    let c = fx.read(2);
    fx.lines(&c, "Code/A.cs");
    let repo = fx.dir.path().join("repo");
    std::fs::rename(&repo, fx.dir.path().join("away")).unwrap();
    assert!(svn_rev_changes(&fx.repo(), 1).is_err());
    assert_eq!(files(&fx.read(2)), ["modified Code/A.cs"]);
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1", "+a2"]);
}

#[test]
fn a_renamed_directory_is_remembered_too() {
    let fx = Fx::new();
    fx.svn(&["mv", "-q", "trunk/Code/Sub", "trunk/Code/Moved"]);
    fx.ci("r2");
    let before = files(&fx.read(2));
    let repo = fx.dir.path().join("repo");
    std::fs::rename(&repo, fx.dir.path().join("away")).unwrap();
    assert_eq!(files(&fx.read(2)), before);
}

#[test]
fn a_path_that_is_not_in_the_revision_is_refused() {
    let fx = Fx::new();
    let c = fx.read(1);
    let e = svn_rev_change_diff(&fx.repo(), &c, "Code/nope", &DiffViewOptions::default());
    assert_eq!(e.unwrap_err().code, "svn_path_missing");
}

#[test]
fn a_file_moved_out_of_what_we_manage_is_deleted_here() {
    let fx = Fx::new();
    fx.svn(&["mv", "-q", "trunk/Code/A.cs", "other/A.cs"]);
    fx.svn(&["mv", "-q", "trunk/Code/Sub", "other/Sub"]);
    fx.put("other/Sub/B.cs", "b2\n");
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "deleted Code/A.cs",
            "deleted Code/Sub/B.cs",
            "deleted Code/Sub/C.cs",
            "deleted Code/Sub/美术 @2x.png",
        ]
    );
    assert_eq!(fx.lines(&c, "Code/Sub/B.cs"), ["-b1"]);
}

#[test]
fn a_file_and_a_directory_can_take_each_others_place() {
    let fx = Fx::new();
    fx.svn(&["rm", "-q", "trunk/Code/A.cs", "trunk/Code/Sub"]);
    fx.put("trunk/Code/A.cs/inner.cs", "i\n");
    fx.put("trunk/Code/Sub", "now a file\n");
    fx.ci("r2");
    let c = fx.read(2);
    assert_eq!(
        files(&c),
        [
            "deleted Code/A.cs",
            "added Code/A.cs/inner.cs",
            "added Code/Sub",
            "deleted Code/Sub/B.cs",
            "deleted Code/Sub/C.cs",
            "deleted Code/Sub/美术 @2x.png",
        ]
    );
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1"]);
    assert_eq!(fx.lines(&c, "Code/Sub"), ["+now a file"]);
    assert_eq!(fx.lines(&c, "Code/Sub/C.cs"), ["-c1"]);
}

#[test]
fn a_directory_brought_back_as_it_was_opens_to_no_changes() {
    let fx = Fx::new();
    fx.svn(&["rm", "-q", "trunk/Code/Sub"]);
    fx.svn(&["cp", "-q", "trunk/Code/Sub@1", "trunk/Code/Sub"]);
    fx.ci("r2");
    let c = fx.read(2);
    let SvnFileChange::Diff(d) = fx.open(&c, "Code/Sub/B.cs") else {
        panic!("要读过才知道一样");
    };
    assert!(d.files.iter().all(|f| f.hunks.is_empty()));
}

/// 自己起的 svnserve，丢掉时停掉。
struct Serve(std::process::Child);

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 仓库根和 `/other` 没有读权限，只能读 `/trunk`。
#[test]
#[allow(clippy::print_stderr)] // 没有 svnserve 时跳过，要看得见
fn a_server_that_only_opens_our_directory_still_answers() {
    let fx = Fx::new();
    fx.svn(&["cp", "-q", "other", "trunk/Code/Lib"]);
    fx.put("trunk/Code/A.cs", "a2\n");
    fx.ci("r2");
    let conf = fx.dir.path().join("repo/conf");
    std::fs::write(
        conf.join("svnserve.conf"),
        "[general]\nanon-access = read\nauthz-db = authz\n",
    )
    .unwrap();
    std::fs::write(conf.join("authz"), "[/]\n* =\n[/trunk]\n* = r\n").unwrap();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let started = std::process::Command::new("svnserve")
        .args(["-d", "--foreground", "--listen-host", "127.0.0.1"])
        .args(["--listen-port", &port.to_string(), "-r"])
        .arg(fx.dir.path().join("repo"))
        .spawn();
    let Ok(child) = started else {
        eprintln!("PATH 上没有 svnserve，跳过");
        return;
    };
    let _serve = Serve(child);
    let up = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
    });
    assert!(up, "svnserve 没起来");
    let url = format!("svn://127.0.0.1:{port}/trunk");
    // 仓库根没有权限，relocate 不了，重新签出一份
    std::fs::rename(fx.wc(), fx.dir.path().join("old")).unwrap();
    svn_cmd(fx.dir.path(), &["checkout", "-q", &url, "wc"]);
    git2::Repository::init(fx.wc()).unwrap();
    fx.track(&["Code/"]);

    let c = fx.read(2);
    // 来源读不了，服务器不说 Lib 是复制来的，里面的文件也不列
    assert_eq!(files(&c), ["modified Code/A.cs", "added Code/Lib/x.txt"]);
    assert_eq!(fx.lines(&c, "Code/A.cs"), ["-a1", "+a2"]);
    assert_eq!(fx.lines(&c, "Code/Lib/x.txt"), ["+x"]);

    // 存下的是单元那边的回答：再看时不用再去根那里碰一次壁
    let stored = std::fs::read_to_string(cache_dir(&fx.repo()).join("2.json")).unwrap();
    assert!(stored.contains("/trunk/Code@HEAD"));
    assert_eq!(files(&fx.read(2)), files(&c));
}

/// 列过的存在硬盘上，下次不再问。进程内也有一份缓存，所以改掉硬盘上的来看读的是不是它。
#[test]
fn a_listed_revision_is_read_from_disk_next_time() {
    let fx = Fx::new();
    fx.put("trunk/Code/A.cs", "a2\n");
    fx.svn(&["mv", "-q", "trunk/Code/Sub", "trunk/Code/Moved"]);
    fx.ci("r2");
    let before = files(&fx.read(2));
    let stored = cache_dir(&fx.repo()).join("2.json");
    let text = std::fs::read_to_string(&stored).unwrap();
    std::fs::write(&stored, text.replace("A.cs", "FromDisk.cs")).unwrap();
    let after = files(&fx.read(2));
    assert!(
        after.contains(&"modified Code/FromDisk.cs".to_string()),
        "{after:?}"
    );
    assert_eq!(after.len(), before.len());

    // 存坏了就重新问
    std::fs::write(&stored, "{").unwrap();
    assert_eq!(files(&fx.read(2)), before);

    // 白名单改了，同样的回答换算出新的范围
    svn_cmd(&fx.wc(), &["update", "-q"]);
    fx.track(&["Code/Moved/"]);
    let c = fx.read(2);
    assert!(
        files(&c).iter().all(|f| f.contains("Code/Moved/")),
        "{:?}",
        files(&c)
    );
    assert!(!c.data.files.is_empty() && c.outside > 0);
}

/// 删掉的上级目录里，有一个单元那时还不存在：svn 为它整条命令报错。也要记得住，不然断网就看不了。
#[test]
fn a_directory_that_was_not_there_yet_is_remembered_as_empty() {
    let fx = Fx::new();
    fx.put("trunk/Late/L.cs", "l1\n");
    fx.ci("r2");
    // 从 r1 复制：那时还没有 Late
    fx.svn(&["cp", "-q", "trunk@1", "branch"]);
    fx.ci("r3");
    fx.put("branch/Late/L.cs", "l2\n");
    fx.ci("r4");
    let url = file_url(&fx.dir.path().join("repo"));
    svn_cmd(&fx.wc(), &["switch", "-q", &format!("{url}/branch")]);
    fx.track(&["Code/", "Late/"]);
    let before = files(&fx.read(3));
    assert_eq!(before.len(), 4, "{before:?}");
    let repo = fx.dir.path().join("repo");
    std::fs::rename(&repo, fx.dir.path().join("away")).unwrap();
    assert_eq!(files(&fx.read(3)), before);
}
