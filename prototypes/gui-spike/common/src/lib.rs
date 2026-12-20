//! 两个 GUI 原型共用的纯逻辑：读提交、lane 布局、diff 行、帧计时。
//! 不依赖任何 GUI 框架，这样两边的差异只来自框架本身。

pub mod bench;
pub mod diff;
pub mod graph;
pub mod repo;

pub use bench::{BenchArgs, BenchKind, FrameStats};
pub use diff::{DiffLine, DiffLineKind, parse_patch};
pub use graph::{GraphRow, Half, Segment, layout};
pub use repo::{CommitRow, head_patch, load_commits};
