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
