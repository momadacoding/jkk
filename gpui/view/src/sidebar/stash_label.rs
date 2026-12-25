//! stash 的短标题。移植自 `src/engine/stashLabel.ts`，测试对应 `tests/vitest/stashLabel.test.ts`。

use jkk_core::engine::graph::CommitNode;
use jkk_core::engine::stash::StashEntry;

/// 详情面板认的是提交。stash 本身就是提交，但不被任何分支引用，图里没有它。
pub fn stash_commit(entry: &StashEntry) -> CommitNode {
    CommitNode {
        id: entry.hash.clone(),
        parents: entry.parents.clone(),
        author: entry.author.clone(),
        time: entry.time,
        author_time: None,
        message: entry.message.clone(),
        baseline_rev: None,
        baseline_floor: None,
        baseline_newer: None,
        baseline_gone: None,
        delivered_rev: None,
        local_only: false,
    }
}

/// 去掉 git 自动加的 `WIP on <分支>: <hash> ` 或 `On <分支>: `。
/// 认不出格式、或去掉之后什么都不剩，就原样返回。
pub fn shorten_stash_message(message: &str) -> &str {
    let rest = ["WIP on", "On"].iter().find_map(|prefix| {
        let after = message.strip_prefix(prefix)?;
        let branch = after.trim_start();
        if branch.len() == after.len() {
            return None;
        }
        let (name, rest) = branch.split_once(':')?;
        (!name.is_empty()).then(|| rest.trim_start())
    });
    let Some(rest) = rest else { return message };
    let short = match rest.split_once(char::is_whitespace) {
        Some((first, more)) if is_hash(first) => more.trim(),
        _ => rest.trim(),
    };
    if short.is_empty() {
        message
    } else {
        short
    }
}

fn is_hash(word: &str) -> bool {
    (7..=40).contains(&word.len())
        && word
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::shorten_stash_message as short;

    #[test]
    fn strips_what_git_adds() {
        assert_eq!(
            short("WIP on feature: da964eb f2-rewritten"),
            "f2-rewritten"
        );
        assert_eq!(short("On master: 改到一半的登录页"), "改到一半的登录页");
        assert_eq!(short("WIP on feat/git-ops: abc1234 wip"), "wip");
    }

    #[test]
    fn keeps_colons_in_the_users_own_words() {
        assert_eq!(short("On master: fix: 空指针"), "fix: 空指针");
    }

    #[test]
    fn never_ends_up_with_less_than_it_can_tell() {
        assert_eq!(short("随便写的一句话"), "随便写的一句话");
        assert_eq!(short("WIP on master: "), "WIP on master: ");
        assert_eq!(short("WIP on master: da964eb"), "da964eb");
        assert_eq!(short("Only: 不是 git 加的前缀"), "Only: 不是 git 加的前缀");
        assert_eq!(short(""), "");
    }
}
