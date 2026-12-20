//! 把一个仓库的提交图和 Rust 版布局结果导出成 JSON，给 TS 版做逐行对照。
//!
//! 用法（在 gpui/ 下）：
//! - `cargo run --example layout_dump -- <仓库路径> <输出.json>`：读真实仓库
//! - `cargo run --example layout_dump -- --from-json <输入.json> <输出.json>`：读 `{ head, commits, refs }`，
//!   给随机生成的图用
//!
//! 只读：走 jkk-core 的 `graph::load`（libgit2 revwalk + refs + reflog），不写仓库。
//! 对照脚本见 gpui/view/parity/README.md。

use jkk_core::engine::graph::{self, CommitNode, GraphData};
use jkk_core::engine::refs::RefPointer;
use jkk_view::graph::lane_branch::{compute_lane_branches, format_lane_branch};
use jkk_view::graph::layout::compute_layout;
use jkk_view::graph::paths::compute_paths;
use jkk_view::graph::workdir::with_workdir_row;
use serde_json::{json, Value};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (data, out) = match args.as_slice() {
        [flag, input, out] if flag == "--from-json" => match from_json(input) {
            Some(d) => (d, out),
            None => return ExitCode::from(3),
        },
        [repo, out] => match graph::load(repo) {
            Ok(d) => (d, out),
            Err(_) => return ExitCode::from(3),
        },
        _ => return ExitCode::from(2),
    };
    // 与 Tauri 版一致：伪行父指向 HEAD 那条提交（后端给的 kind = "head" 记录）
    let head = data
        .refs
        .iter()
        .find(|r| r.kind == "head")
        .map(|r| r.hash.clone());

    let input: Vec<Value> = data
        .commits
        .iter()
        .map(|c| json!({ "id": c.id, "parents": c.parents }))
        .collect();
    let refs = serde_json::to_value(&data.refs).unwrap_or(Value::Null);

    let commits = with_workdir_row(data.commits, head.as_deref());
    let rows = compute_layout(&commits, &data.refs);
    let lanes: Vec<usize> = rows.iter().map(|r| r.lane).collect();
    let branches = compute_lane_branches(&commits, &data.refs);
    let lane_branch: Vec<Value> = commits
        .iter()
        .map(|c| match branches.get(&c.id) {
            Some(b) => Value::String(format_lane_branch(b)),
            None => Value::Null,
        })
        .collect();
    let segments: Vec<Value> = compute_paths(&rows, 28.0, 20.0)
        .iter()
        .flat_map(|p| {
            p.segments.iter().map(move |s| {
                json!([
                    p.lane,
                    s.x1,
                    s.y1,
                    s.x2,
                    s.y2,
                    s.curve,
                    s.corner_at_top,
                    s.dashed
                ])
            })
        })
        .collect();

    let doc = json!({
        "head": head,
        "commits": input,
        "refs": refs,
        "rust": { "lanes": lanes, "laneBranch": lane_branch, "segments": segments },
    });
    match std::fs::write(out, doc.to_string()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(4),
    }
}

/// 读 `{ commits: [{id, parents}], refs: [RefPointer 的 camelCase JSON] }`。
/// jkk-core 的类型只派生了 Serialize，这里手工取字段。
fn from_json(path: &str) -> Option<GraphData> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let strs = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    };
    let commits = v["commits"]
        .as_array()?
        .iter()
        .map(|c| CommitNode {
            id: c["id"].as_str().unwrap_or_default().to_string(),
            parents: strs(&c["parents"]),
            author: String::new(),
            time: 0,
            author_time: None,
            message: String::new(),
            baseline_rev: None,
            baseline_floor: None,
            baseline_newer: None,
            baseline_gone: None,
            delivered_rev: None,
            local_only: false,
        })
        .collect();
    let refs = v["refs"]
        .as_array()?
        .iter()
        .map(|r| RefPointer {
            name: r["name"].as_str().unwrap_or_default().to_string(),
            hash: r["hash"].as_str().unwrap_or_default().to_string(),
            kind: r["kind"].as_str().unwrap_or_default().to_string(),
            ahead: None,
            behind: None,
            gone_upstream: r["goneUpstream"].as_str().map(String::from),
            made_here: strs(&r["madeHere"]),
        })
        .collect();
    Some(GraphData { commits, refs })
}
