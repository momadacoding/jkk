//! 本地改动的读写先后：什么时候能读、读回来的能不能用、什么时候能写。
//!
//! 读和写都在后台跑，用户随时会换仓库。这里只记账，不碰 git，也不碰界面。

use jkk_core::engine::path::normalize;

use super::selection::Acted;

/// 发起一次读取时的凭据，读完交回来核对。
#[derive(Debug, Clone, Copy)]
pub struct Read {
    session: u64,
    writes: u64,
}

/// 发起一次写入时的凭据。
#[derive(Debug, Clone)]
pub struct Write {
    session: u64,
    repo: String,
    acted: Option<Acted>,
}

/// 读回来的结果怎么处理。
#[derive(Debug, PartialEq, Eq)]
pub enum Landed {
    /// 是换掉的那个仓库的，扔掉
    Ignore,
    /// 读到一半时写完了，可能是写之前的样子：扔掉重读
    Reread,
    /// 能用。`again`：读的时候又有变化，装上后再读一次
    Use { again: bool },
}

#[derive(Debug, Default)]
pub struct Sync {
    repo: Option<String>,
    /// 换一次仓库加一，旧仓库迟到的结果靠它认出来
    session: u64,
    reading: bool,
    /// 正在读时又要求刷新
    stale: bool,
    /// 写完的次数
    writes: u64,
    /// 正在写的仓库。换仓库不清：写入停不下来，切回来时它可能还在跑
    writing: Vec<String>,
    /// 写完了，列表还没读回来
    settling: bool,
    /// 写成功了的那批，等下一次读回来时不再选中
    acted: Option<Acted>,
}

impl Sync {
    pub fn open(&mut self, repo: Option<String>) {
        self.repo = repo;
        self.session += 1;
        self.reading = false;
        self.stale = false;
        self.settling = false;
        self.acted = None;
    }

    pub fn repo(&self) -> Option<&str> {
        self.repo.as_deref()
    }

    pub fn session(&self) -> u64 {
        self.session
    }

    /// 现在不能写。写完到列表读回来之间也算：那时列表还是旧的，
    /// 照着它再发一次，`git add` 会因为文件已不在而整批失败。
    pub fn busy(&self) -> bool {
        self.settling
            || self
                .repo
                .as_deref()
                .is_some_and(|repo| self.writing.iter().any(|w| same_repo(w, repo)))
    }

    pub fn reading(&self) -> bool {
        self.reading
    }

    /// 要读了。正在读时返回 None，读完会再补一次。
    pub fn begin_read(&mut self) -> Option<Read> {
        self.repo.as_ref()?;
        if self.reading {
            self.stale = true;
            return None;
        }
        self.reading = true;
        Some(Read {
            session: self.session,
            writes: self.writes,
        })
    }

    /// 读完了，不论成败。读失败也放开写入，否则按钮会一直灰着。
    pub fn end_read(&mut self, read: Read) -> Landed {
        if read.session != self.session {
            return Landed::Ignore;
        }
        self.reading = false;
        let again = std::mem::take(&mut self.stale);
        if read.writes != self.writes {
            return Landed::Reread;
        }
        self.settling = false;
        Landed::Use { again }
    }

    /// 要写了。`acted` 是这次动的行与文件；提交不动列表里的选中，传 None。不能写时返回 None。
    pub fn begin_write(&mut self, acted: Option<Acted>) -> Option<Write> {
        if self.busy() {
            return None;
        }
        let repo = self.repo.clone()?;
        self.writing.push(repo.clone());
        Some(Write {
            session: self.session,
            repo,
            acted,
        })
    }

    /// 拿到了写的机会，最后什么都没写：列表仍然是准的，不用等它读回来。
    pub fn cancel_write(&mut self, write: Write) {
        if let Some(i) = self.writing.iter().position(|w| *w == write.repo) {
            self.writing.remove(i);
        }
    }

    /// 写完了。返回 true 时要重读：写的就是现在开着的仓库，哪怕中途重新打开过。
    /// 监听会把自己的写入滤掉，不在这里读就没人读了。
    pub fn end_write(&mut self, write: Write, ok: bool) -> bool {
        if let Some(i) = self.writing.iter().position(|w| *w == write.repo) {
            self.writing.remove(i);
        }
        if !self.repo().is_some_and(|repo| same_repo(repo, &write.repo)) {
            return false;
        }
        self.writes += 1;
        self.settling = true;
        if ok && write.session == self.session {
            self.acted = write.acted;
        }
        true
    }

    pub fn take_acted(&mut self) -> Option<Acted> {
        self.acted.take()
    }
}

/// 同一个目录可能写成 `C:\a` 或 `c:/a/`。误判成同一个只会多读一次。
pub fn same_repo(a: &str, b: &str) -> bool {
    normalize(a) == normalize(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes::selection::Section;

    fn opened(repo: &str) -> Sync {
        let mut s = Sync::default();
        s.open(Some(repo.to_string()));
        s
    }

    fn picked(row: &str) -> Option<Acted> {
        Some(Acted {
            section: Section::Unstaged,
            rows: Vec::new(),
            files: vec![row.to_string()],
            partial: false,
        })
    }

    #[test]
    fn a_write_that_was_called_off_leaves_nothing_to_wait_for() {
        let mut s = opened("a");
        let write = s.begin_write(None).expect("能写");
        assert!(s.busy());
        s.cancel_write(write);
        assert!(!s.busy(), "列表没变，不用等读回来");
        assert!(s.begin_write(None).is_some());
    }

    #[test]
    fn changes_during_a_read_cause_exactly_one_more() {
        let mut s = opened("a");
        let read = s.begin_read().expect("能读");
        assert!(s.begin_read().is_none());
        assert!(s.begin_read().is_none());
        assert_eq!(s.end_read(read), Landed::Use { again: true });
        let read = s.begin_read().expect("能读");
        assert_eq!(s.end_read(read), Landed::Use { again: false });
        assert!(Sync::default().begin_read().is_none(), "没开仓库");
    }

    #[test]
    fn a_read_that_a_write_overtook_is_thrown_away() {
        let mut s = opened("a");
        let read = s.begin_read().expect("能读");
        let write = s.begin_write(None).expect("能写");
        assert!(s.end_write(write, true));
        assert!(s.begin_read().is_none());
        assert_eq!(s.end_read(read), Landed::Reread);
        assert!(s.busy(), "写后的那次还没读回来");
        let read = s.begin_read().expect("能读");
        assert_eq!(s.end_read(read), Landed::Use { again: false });
        assert!(!s.busy());
    }

    #[test]
    fn a_second_write_waits_until_the_list_is_back() {
        let mut s = opened("a");
        let write = s.begin_write(picked("x")).expect("能写");
        assert!(s.begin_write(None).is_none());
        s.end_write(write, true);
        assert!(s.begin_write(None).is_none(), "列表还是旧的");
        let read = s.begin_read().expect("能读");
        s.end_read(read);
        assert_eq!(s.take_acted(), picked("x"));
        assert!(s.begin_write(None).is_some());
    }

    #[test]
    fn a_failed_write_keeps_the_selection() {
        let mut s = opened("a");
        let write = s.begin_write(picked("x")).expect("能写");
        assert!(s.end_write(write, false), "可能写了一部分，也要重读");
        assert_eq!(s.take_acted(), None);
    }

    #[test]
    fn reopening_the_same_repo_mid_write_still_rereads() {
        let mut s = opened("C:\\work\\a");
        let write = s.begin_write(picked("x")).expect("能写");
        s.open(Some("c:/work/a/".to_string()));
        assert!(s.busy(), "上一次写入还在跑");
        let early = s.begin_read().expect("能读");
        assert_eq!(s.end_read(early), Landed::Use { again: false });
        assert!(s.busy());
        assert!(s.end_write(write, true), "监听不会为它报变化，要自己重读");
        assert_eq!(s.take_acted(), None, "选中是重新打开之后的");
    }

    #[test]
    fn the_same_folder_spelled_differently_is_one_repo() {
        assert!(same_repo("C:\\work\\É", "C:/work/É/"));
        assert!(!same_repo("C:/work/a", "C:/work/b"));
        if cfg!(windows) {
            assert!(same_repo("C:/work/É", "c:/work/é"));
        }
    }

    #[test]
    fn another_repos_results_are_ignored() {
        let mut s = opened("a");
        let read = s.begin_read().expect("能读");
        let write = s.begin_write(None).expect("能写");
        s.open(Some("b".to_string()));
        assert!(!s.busy(), "a 在写不挡 b");
        assert_eq!(s.end_read(read), Landed::Ignore);
        assert!(!s.end_write(write, true));
        assert!(!s.busy());
        // 切走又切回来，中间 a 还在写
        let write = s.begin_write(None).expect("能写");
        s.open(Some("a".to_string()));
        s.open(Some("b".to_string()));
        assert!(s.begin_write(None).is_none());
        assert!(s.end_write(write, true));
    }
}
