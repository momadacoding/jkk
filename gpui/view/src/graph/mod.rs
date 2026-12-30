//! 提交图：车道归属、装箱、连线、分支归属与 ref 标签。
//!
//! 对应 Tauri 版 `src/engine/{owners,layout,paths,workdir,laneBranch,refPills,mergeTarget,svnGraph}.ts`；`keep_scroll` 是这边自己的。
pub mod keep_scroll;
pub mod lane_branch;
pub mod layout;
pub mod merge_target;
pub mod model;
pub mod owners;
pub mod paths;
pub mod pending;
pub mod ref_pills;
pub mod search;
pub mod standing;
pub mod svn;
pub mod workdir;

use jkk_core::engine::graph::CommitNode;

/// 车道计算只需要提交的 id 与父列表。jkk-core 的 `CommitNode` 与测试里的小结构都实现它。
pub trait GraphCommit {
    fn id(&self) -> &str;
    /// 第一个是第一父。
    fn parents(&self) -> &[String];
}

impl GraphCommit for CommitNode {
    fn id(&self) -> &str {
        &self.id
    }
    fn parents(&self) -> &[String] {
        &self.parents
    }
}

/// 过滤出「真实提交」时拿到的是引用切片，让 `&C` 也能直接喂给布局函数。
impl<T: GraphCommit + ?Sized> GraphCommit for &T {
    fn id(&self) -> &str {
        (**self).id()
    }
    fn parents(&self) -> &[String] {
        (**self).parents()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::GraphCommit;
    use jkk_core::engine::refs::RefPointer;

    /// 测试用的提交：只有 id 与父，对应 vitest 里的 `node(id, parents)`。
    #[derive(Debug, Clone, PartialEq)]
    pub struct Node {
        pub id: String,
        pub parents: Vec<String>,
    }

    impl GraphCommit for Node {
        fn id(&self) -> &str {
            &self.id
        }
        fn parents(&self) -> &[String] {
            &self.parents
        }
    }

    pub fn node(id: &str, parents: &[&str]) -> Node {
        Node {
            id: id.to_string(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
        }
    }

    /// 对应 vitest 里的 `ref(name, hash, kind)`。
    pub fn r(name: &str, hash: &str, kind: &str) -> RefPointer {
        RefPointer {
            name: name.to_string(),
            hash: hash.to_string(),
            kind: kind.to_string(),
            ahead: None,
            behind: None,
            gone_upstream: None,
            made_here: Vec::new(),
        }
    }
}
