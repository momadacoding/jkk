//! 读状态、写 index 接到真 git 上。全部在临时仓库里跑。
#![allow(clippy::unwrap_used, clippy::panic)] // 测试里 unwrap / panic 即断言

// 不用 `super::*`：它带进来的 gpui `test` 宏会让 `#[test]` 展开失败
use super::{index, read, write_index, Loaded, Section};
use crate::test_repo::Repo;
use jkk_core::engine::conflicts::ConflictCase;
use jkk_view::changes::confirm::stage_conflicts;

fn files(l: &Loaded, section: Section) -> Vec<String> {
    l.changes.section(section).files()
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

#[test]
fn staging_moves_only_the_named_files() {
    let repo = Repo::new("stage");
    repo.write("a[1].txt", b"1\n");
    repo.write("a1.txt", b"1\n");
    repo.commit();
    repo.write("a[1].txt", b"1\n2\n");
    repo.write("a1.txt", b"1\n2\n");
    repo.write("中文 名.txt", b"n\n");

    // 方括号不能当成通配符，把 a1.txt 也带上
    write_index(
        repo.path(),
        Section::Unstaged,
        &paths(&["a[1].txt", "中文 名.txt"]),
    )
    .unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Unstaged), ["a1.txt"]);
    let mut staged = files(&l, Section::Staged);
    staged.sort();
    assert_eq!(staged, ["a[1].txt", "中文 名.txt"]);
    assert_eq!(l.counts[index(Section::Staged)]["a[1].txt"], (1, 0));

    write_index(repo.path(), Section::Staged, &paths(&["a[1].txt"])).unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Staged), ["中文 名.txt"]);
}

#[test]
fn an_empty_list_never_means_everything() {
    let repo = Repo::new("empty");
    repo.write("a.txt", b"1\n");
    repo.commit();
    repo.write("a.txt", b"2\n");
    repo.write("b.txt", b"b\n");
    repo.git(&["add", "b.txt"]);
    write_index(repo.path(), Section::Unstaged, &[]).unwrap();
    write_index(repo.path(), Section::Staged, &[]).unwrap();
    let l = read(repo.path()).unwrap();
    assert_eq!(files(&l, Section::Unstaged), ["a.txt"]);
    assert_eq!(files(&l, Section::Staged), ["b.txt"]);
}

#[test]
fn staging_works_before_the_first_commit() {
    let repo = Repo::new("unborn");
    repo.write("a.txt", b"1\n");
    write_index(repo.path(), Section::Unstaged, &paths(&["a.txt"])).unwrap();
    let staged = read(repo.path()).unwrap();
    assert_eq!(files(&staged, Section::Staged), ["a.txt"]);
    write_index(repo.path(), Section::Staged, &paths(&["a.txt"])).unwrap();
    let back = read(repo.path()).unwrap();
    assert_eq!(files(&back, Section::Unstaged), ["a.txt"]);
}

#[test]
fn a_real_conflict_is_held_up_until_its_markers_are_gone() {
    let repo = Repo::new("conflict");
    repo.write("a.txt", b"base\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("a.txt", b"side\n");
    repo.commit();
    repo.git(&["checkout", "-q", "-"]);
    repo.write("a.txt", b"main\n");
    repo.commit();
    let merged = std::process::Command::new("git")
        .current_dir(&repo.0)
        .args(["merge", "-q", "side"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "应当冲突");

    let ask = |l: &Loaded| {
        stage_conflicts(
            &paths(&["a.txt"]),
            &l.status.unstaged,
            l.conflicts.as_deref(),
        )
    };
    let l = read(repo.path()).unwrap();
    assert_eq!(l.conflicts.as_ref().unwrap()[0].case, ConflictCase::Markers);
    assert!(l.counts[index(Section::Unstaged)].is_empty());
    assert!(ask(&l).is_some());

    repo.write("a.txt", b"both\n");
    assert!(ask(&read(repo.path()).unwrap()).is_none());
}
