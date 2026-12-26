//! 占着 worktree 的进程怎么说。移植自 `src/engine/worktreeHolders.ts`，测试对应
//! `tests/vitest/worktreeHolders.test.ts`。

use jkk_core::engine::process_holders::{HoldKind, Holder};

/// `path` 相对 `root` 的部分；就是 root 时为空，不在它底下时原样返回。不分大小写。
fn relative<'a>(path: &'a str, root: &str) -> &'a str {
    let slashes = |s: &str| s.replace('\\', "/");
    let path = path.trim_end_matches(['/', '\\']);
    let root = root.trim_end_matches(['/', '\\']);
    if root.is_empty() {
        return path;
    }
    let Some((head, rest)) = path.split_at_checked(root.len()) else {
        return path;
    };
    if slashes(head).to_lowercase() != slashes(root).to_lowercase() {
        return path;
    }
    match rest.strip_prefix(['/', '\\']) {
        Some(inside) => inside,
        None if rest.is_empty() => "",
        None => path,
    }
}

/// 这个进程是怎么占着 worktree 的。
pub fn reason(holder: &Holder, worktree: &str) -> String {
    let inside = relative(&holder.path, worktree);
    match (holder.kind, inside.is_empty()) {
        (HoldKind::Cwd, true) => "工作目录停在 worktree 根目录".to_string(),
        (HoldKind::Cwd, false) => format!("工作目录停在 {inside}"),
        (HoldKind::OpenFile, true) => "打开着 worktree 里的文件".to_string(),
        (HoldKind::OpenFile, false) => format!("打开着 {inside}"),
        // 只是旁证：参数里写着这个路径，不一定是它挡住了删除
        (HoldKind::CommandLine, _) => {
            "启动参数指向这个 worktree（可能是它，也可能无关）".to_string()
        }
    }
}

/// 不给结束的原因；能结束时为 None。
pub fn why_not_killable(holder: &Holder) -> Option<&'static str> {
    if holder.killable {
        return None;
    }
    Some(match (holder.is_self, holder.kind) {
        (false, _) => "系统关键进程，不能从这里结束",
        // 工作目录停在里面的「自己」多半是从那里的终端启动的，换仓库改变不了它
        (true, HoldKind::Cwd) => {
            "是本应用或它的子进程：等正在做的操作做完；还不行就从别处重新启动本应用"
        }
        (true, _) => "是本应用自己：等正在做的操作做完再试",
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // 测试里 unwrap 即断言
mod tests {
    use super::*;

    const ROOT: &str = "C:/Users/me/repo/.worktrees/wt";

    fn holder(kind: HoldKind, path: &str) -> Holder {
        Holder {
            pid: 1,
            name: "node.exe".into(),
            kind,
            path: path.into(),
            killable: true,
            is_self: false,
            command_line: None,
        }
    }

    #[test]
    fn paths_are_shown_relative_to_the_worktree() {
        assert_eq!(relative(ROOT, ROOT), "");
        assert_eq!(relative(&format!("{ROOT}/src/a.ts"), ROOT), "src/a.ts");
        // 进程里读出来的是反斜杠、带尾斜杠，大小写也不一定一致
        let odd = "c:\\users\\ME\\repo\\.worktrees\\WT\\src\\";
        assert_eq!(relative(odd, ROOT), "src");
        assert_eq!(relative(&format!("{ROOT}\\"), &format!("{ROOT}/")), "");
        // 兄弟目录不是它底下的
        let sibling = format!("{ROOT}2/src");
        assert_eq!(relative(&sibling, ROOT), sibling);
        assert_eq!(relative("C:/x", ""), "C:/x");
        // 切点落在汉字中间也不能崩
        assert_eq!(relative("C:/项目", "C:/a"), "C:/项目");
    }

    #[test]
    fn each_kind_of_hold_is_told_apart() {
        let say = |kind, path: &str| reason(&holder(kind, path), ROOT);
        assert_eq!(say(HoldKind::Cwd, ROOT), "工作目录停在 worktree 根目录");
        assert_eq!(
            say(HoldKind::Cwd, &format!("{ROOT}\\src")),
            "工作目录停在 src"
        );
        assert_eq!(
            say(HoldKind::OpenFile, &format!("{ROOT}/src/App.tsx")),
            "打开着 src/App.tsx"
        );
        assert!(say(HoldKind::CommandLine, ROOT).contains("可能"));
    }

    #[test]
    fn processes_that_cannot_be_ended_say_why() {
        let why = |kind, is_self| {
            let mut h = holder(kind, ROOT);
            h.killable = false;
            h.is_self = is_self;
            why_not_killable(&h).unwrap()
        };
        assert_eq!(why_not_killable(&holder(HoldKind::Cwd, ROOT)), None);
        assert!(why(HoldKind::Cwd, true).contains("重新启动"));
        assert!(why(HoldKind::OpenFile, true).contains("本应用自己"));
        assert!(why(HoldKind::OpenFile, false).contains("系统关键"));
    }
}
