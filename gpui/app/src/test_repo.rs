//! 测试用的临时 git 仓库。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

/// 临时 fixture 仓库，用完删掉。不为测试给这个 crate 加 tempfile 依赖。
pub struct Repo(pub std::path::PathBuf);

impl Repo {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("jkk-gpui-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = Repo(dir);
        repo.git(&["init", "-q"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@test.com"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        repo
    }

    pub fn git(&self, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .current_dir(&self.0)
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// 命令的输出，去掉末尾换行。
    pub fn read_git(&self, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .trim_end()
            .to_string()
    }

    pub fn write(&self, path: &str, content: &[u8]) {
        std::fs::write(self.0.join(path), content).unwrap();
    }

    pub fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    pub fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "c"]);
        let graph = jkk_core::engine::graph::load(self.path()).unwrap();
        format!("commit:{}", graph.commits[0].id)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 真的 SVN 服务器加两份工作副本：`wc` 是「你」，已经初始化成混合仓库；`mate` 是同事。
/// 需要 PATH 里有 `svn` 和 `svnadmin`，引擎自己的测试也一样。
pub struct SvnRepo {
    pub root: std::path::PathBuf,
    pub wc: Repo,
}

impl SvnRepo {
    pub fn new(name: &str) -> Self {
        let svn = Self::raw(name);
        svn.init();
        svn
    }

    /// 把工作副本初始化成混合仓库，现在的版本成为头一条基线。
    pub fn init(&self) {
        jkk_core::engine::svn_init::init_hybrid(&jkk_core::engine::svn_init::InitRequest {
            repo_root: self.wc.path().to_string(),
            whitelist: vec!["Code/".into()],
            extensions: vec![".cs".into()],
        })
        .unwrap();
        self.wc.git(&["config", "user.name", "Test"]);
        self.wc.git(&["config", "user.email", "test@test.com"]);
    }

    /// 刚从 SVN 签出来，还没有初始化。
    pub fn raw(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("jkk-gpui-svn-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        run(&root, "svnadmin", &["create", "repo"]);
        let path = root.join("repo").to_str().unwrap().replace('\\', "/");
        let url = format!("file:///{}", path.trim_start_matches('/'));
        run(&root, "svn", &["checkout", "-q", &url, "wc"]);
        let wc = root.join("wc");
        std::fs::create_dir(wc.join("Code")).unwrap();
        std::fs::write(wc.join("Code/A.cs"), "a1\n").unwrap();
        run(&wc, "svn", &["add", "-q", "Code"]);
        run(&wc, "svn", &["commit", "-q", "-m", "r1"]);
        run(&wc, "svn", &["update", "-q"]);
        run(&root, "svn", &["checkout", "-q", &url, "mate"]);
        SvnRepo { root, wc: Repo(wc) }
    }

    /// 改 `Code/A.cs` 并提交到本地。返回提交号。
    pub fn work(&self, content: &str, message: &str) -> String {
        self.wc.write("Code/A.cs", content.as_bytes());
        self.wc.git(&["commit", "-q", "-a", "-m", message]);
        self.wc.read_git(&["rev-parse", "HEAD"])
    }

    /// 把本地提交交付成一个 revision。
    pub fn deliver(&self, message: &str) {
        use jkk_core::engine::{svn_sync_out, svn_sync_out_check};
        let p = svn_sync_out_check::preview_sync_out(self.wc.path()).unwrap();
        let expect = svn_sync_out::SyncOutExpect {
            orig_branch: p.orig_branch,
            orig_head: p.orig_head,
            baseline_oid: p.baseline_oid,
            deliver_tree: p.deliver_tree,
            changes: p.changes,
            confirmed_outside: p.outside_changes,
            message: message.to_string(),
        };
        svn_sync_out::run_sync_out(self.wc.path(), &expect).unwrap();
    }

    /// 同事提交一个 revision，这边还没更新。
    pub fn mate_commits(&self, message: &str) {
        self.mate_writes("Code/B.cs", message);
    }

    pub fn mate_writes(&self, file: &str, content: &str) {
        let mate = self.root.join("mate");
        run(&mate, "svn", &["update", "-q"]);
        let path = mate.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
        // 不把文件名放进命令行：svn.exe 按系统代码页收参数，西文系统上收不了中文
        run(&mate, "svn", &["add", "-q", "--force", "."]);
        run(&mate, "svn", &["commit", "-q", "-m", content]);
    }

    /// 服务器上最新的内容。
    pub fn server(&self, file: &str) -> String {
        let path = self.root.join("repo");
        let out = std::process::Command::new("svnlook")
            .arg("cat")
            .arg(path)
            .arg(file)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    /// 服务器从此拒绝所有提交。
    #[cfg(windows)]
    pub fn refuse_commits(&self) {
        let hook = self.root.join("repo/hooks/pre-commit.bat");
        std::fs::write(hook, "@echo no thanks 1>&2\r\n@exit 1\r\n").unwrap();
    }

    /// 服务器连不上了。
    pub fn unplug(&self) {
        std::fs::rename(self.root.join("repo"), self.root.join("gone")).unwrap();
    }

    /// 在工作副本里跑一条 svn 命令，像用 TortoiseSVN 那样。
    pub fn svn(&self, args: &[&str]) {
        run(&self.wc.0, "svn", args);
    }

    /// 在这个窗口外面更新工作副本，像用 TortoiseSVN 那样。
    pub fn update(&self) {
        run(&self.wc.0, "svn", &["update", "-q"]);
    }
}

fn run(dir: &std::path::Path, program: &str, args: &[&str]) {
    let out = std::process::Command::new(program)
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{program} {args:?}：{err}");
}

impl Drop for SvnRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
