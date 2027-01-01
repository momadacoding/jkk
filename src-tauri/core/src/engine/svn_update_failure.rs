//! `svn update` 为什么失败、用户先做什么（2026-11-27 事故报告第 ⑥ 条）。
//!
//! 原来所有失败共用一句「常见原因：VPN 没连、凭据过期」。现场是 E200033（wc.db 被别的进程锁着），
//! 跟网络无关，用户照着去查 VPN 只会白费工夫。这里按 svn 错误码分类，不看文案（文案随语言包变）。
//!
//! 只管说法，不改流程：更新、交付在失败后回不回退，仍由各自的调用方决定。

use crate::engine::svn_tombstone::error_codes;

/// 对工作副本根目录做 Clean up 的那一句，几种失败共用。
pub const CLEANUP: &str = "在 TortoiseSVN 里对工作副本根目录跑一次 Clean up（清掉中断留下的锁）";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateFailure {
    /// 服务器拒绝了凭据。
    Auth,
    /// svn 写不进某个文件：被别的程序占着（Unity、IDE、杀毒软件），或没有写权限。
    FileInUse,
    /// 工作副本数据库（`.svn/wc.db`）被别的进程锁着，svn 等锁超时（E200033）。
    DbBusy,
    /// 上一次 svn 操作没跑完：留下了写锁或没做完的工作队列（E155004 / E155037 / E155009）。
    WcLocked,
    /// 账号登得上，但没有权限读这个地址。
    Forbidden,
    /// 连不上服务器。
    Unreachable,
    /// 认不出来：只给 svn 原话，不猜原因。
    Other,
}

impl UpdateFailure {
    /// 按错误码分类。一次失败 svn 常连着报好几行，所以有先后：
    /// - 认证在连接之前：认证失败也会先报一行「连不上」（与 [`crate::engine::svn_cli::classify_svn_error`] 同一条）。
    /// - 文件被占在写锁之前：被占时 svn 先报 E155009（工作队列没跑完），真正的原因是下一行的
    ///   E720005（2026-11-28 fixture 实测，share=Read 占住文件）。
    pub fn classify(stderr: &str) -> Self {
        let codes = error_codes(stderr);
        let has = |set: &[&str]| codes.iter().any(|c| set.contains(&c.as_str()));
        // 登上了、没有权限。http 会先报一行 E170013「连不上」，svnserve 报 E170001，与登录失败的区别
        // 见 `read_denied`
        if crate::engine::svn_tombstone::read_denied(stderr) {
            return Self::Forbidden;
        }
        if has(&["E170001", "E215004"]) {
            return Self::Auth;
        }
        // E720005 拒绝访问（实测；只读属性、权限不够也是它，文案两种都说）；
        // E720032 / E720033 共享、锁冲突（Windows 错误 32 / 33 + 720000）
        if has(&["E720005", "E720032", "E720033"]) {
            return Self::FileInUse;
        }
        if has(&["E200033"]) {
            return Self::DbBusy;
        }
        // E155009 单独出现（工作队列没做完、底下不是拒绝访问）同样要 Clean up 才能接着用（review 第 4 条）
        if has(&["E155004", "E155037", "E155009"]) {
            return Self::WcLocked;
        }
        if crate::engine::svn_health::server_unreachable(stderr) {
            return Self::Unreachable;
        }
        Self::Other
    }

    /// 接在「svn update 失败了」后面的原因，认不出来时为 `None`。
    pub fn cause(self) -> Option<&'static str> {
        Some(match self {
            Self::Auth => "SVN 服务器不接受你的账号（凭据过期、没保存，或没有读权限）",
            Self::FileInUse => {
                "svn 写不进某个文件：被别的程序占着（多半是 Unity，也可能是 IDE 或杀毒软件），\
                 或者文件是只读的、没有写权限"
            }
            Self::DbBusy => {
                "工作副本数据库（.svn/wc.db）被别的程序锁着，svn 等锁超时了\
                 （TortoiseSVN 正在做的 Update / Commit、另一个 svn 命令都会锁它）"
            }
            Self::WcLocked => "工作副本还锁着：上一次 svn 操作没跑完",
            Self::Forbidden => "你的 SVN 账号没有权限读取这个地址（见 svn 原话）",
            Self::Unreachable => "连不上 SVN 服务器（VPN 没连、网络断了，或服务器停了）",
            Self::Other => return None,
        })
    }

    /// 让失败的原因消失的那一步，不含 Clean up。
    ///
    /// 不能叫人在工作副本上跑 TortoiseSVN Update：回退之后分支停在旧基线上，直接 update 会把
    /// 同事的改动变成「你的本地修改」，基线随之失同步（review 第 2 条）。认证只用不改树的操作刷新。
    fn remedy(self) -> &'static str {
        match self {
            Self::Auth => {
                "在 TortoiseSVN 里对工作副本打开 Repo-browser（只看、不改文件），\
                 按提示重新输入账号密码并勾选保存"
            }
            Self::FileInUse => {
                "关掉占着文件的程序（多半是 Unity）；没开别的程序时，看看文件是不是只读"
            }
            Self::DbBusy => "等别的 SVN 操作结束",
            Self::WcLocked => "确认没有别的 SVN 操作还在跑",
            Self::Forbidden => "联系 SVN 管理员开通读权限",
            Self::Unreachable => "连上 VPN、确认网络正常",
            Self::Other => "按 svn 的原话把问题处理好",
        }
    }

    /// 失败本身就会在工作副本上留下写锁：本地的这几类都是 svn 写到一半停下的。
    ///
    /// 也决定先后：这几类的原因不先解除，Clean up 会撞上同一个问题（文件还被占着、wc.db 还被锁着），
    /// 所以原因在前、Clean up 在后；其余几类反过来，锁不先清掉，重新登录、处理 svn 原话里的问题时
    /// 跑的 svn 操作会报「工作副本被锁」（review 第 3 条）。
    fn leaves_locks(self) -> bool {
        matches!(self, Self::FileInUse | Self::DbBusy | Self::WcLocked)
    }

    /// 「请先……，再……」，不带句号，调用方接上最后一步。
    ///
    /// `interrupted`：调用方已知或不能排除 update 跑到了一半，这时无论哪一类都要 Clean up；
    /// 否则只有本身会留下写锁的几类才要。没跑到一半却留了锁的，下次预览会拦下并提示 Clean up
    /// （`svn_sync_check::preview_sync_in` 查写锁）。
    pub fn steps(self, interrupted: bool) -> String {
        if self.leaves_locks() {
            format!("请先{}，再{CLEANUP}", self.remedy())
        } else if interrupted {
            format!("请先{CLEANUP}，再{}", self.remedy())
        } else {
            format!("请先{}", self.remedy())
        }
    }

    /// 「请先……」，不带句号。调用方已经替用户跑过 Clean up（`svn_sync_in` 的自动 Clean up，
    /// 2026-11-30 事故）时用它：只剩让失败原因消失的那一步。
    pub fn steps_after_cleanup(self) -> String {
        format!("请先{}", self.remedy())
    }

    /// 「svn update 失败了：原因」；认不出原因时只有「svn update 失败了」。
    pub fn headline(self, what: &str) -> String {
        match self.cause() {
            Some(c) => format!("{what}：{c}"),
            None => what.to_string(),
        }
    }
}
