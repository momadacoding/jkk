//! 自动滚动、记录每一帧间隔的测量模式。只在 `--features scroll-bench` 时编译，用法见
//! `scripts/gpui-scroll-bench.ps1`。
//!
//! 环境变量 `JKK_BENCH`：`graph` 滚提交图，`diff` 滚 diff，`idle` 只重画不滚（对照）。
//! 开始计帧时建一个 `<JKK_BENCH_OUT>.start`，脚本据此开始采 CPU；结果写进 `JKK_BENCH_OUT`，写完退出。
//! 量的是相邻两次重画开始的间隔，不是上屏时刻。
//!
//! gpui 默认把没有焦点的窗口限到约 30 fps（`WindowOptions::inactive_frame_interval`），测量时关掉，
//! 否则切走一下窗口就会误以为滚动慢。`unfocused` 记下有多少帧是在没有焦点时画的。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::{JkkWindow, Load};

/// 每帧滚多少像素。40 px/帧在 60 Hz 下是每秒 2400 px，相当于用力拨滚轮
const SPEED: f32 = 40.;
/// 读完之后等多久再计：等 diff 准备好、窗口稳定
const WARMUP: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Graph,
    Diff,
    Idle,
}

pub struct Bench {
    kind: Kind,
    out: PathBuf,
    frames: usize,
    started: Instant,
    loaded: Option<Instant>,
    last: Option<Instant>,
    /// 其中窗口没有焦点的帧数
    unfocused: usize,
    intervals: Vec<f64>,
}

impl Bench {
    pub fn from_env() -> Option<Self> {
        let kind = match std::env::var("JKK_BENCH").ok()?.as_str() {
            "graph" => Kind::Graph,
            "diff" => Kind::Diff,
            _ => Kind::Idle,
        };
        Some(Bench {
            kind,
            out: std::env::var_os("JKK_BENCH_OUT")?.into(),
            frames: std::env::var("JKK_BENCH_FRAMES")
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(1800),
            started: Instant::now(),
            loaded: None,
            last: None,
            unfocused: 0,
            intervals: Vec::new(),
        })
    }
}

impl JkkWindow {
    /// 每次重画开头调一次。
    pub fn bench_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        let Load::Loaded(model) = &self.load else {
            return;
        };
        // 第 0 行是工作区伪行，第 1 行是 HEAD；fixture 的 HEAD 是一个 6000 行的大 diff
        let first = model.commits.get(1).map(|c| c.id.clone());
        let commits = model.commits.len();
        let offset = f32::from(self.scroll.0.borrow().base_handle.offset().y);
        let Some(bench) = &mut self.bench else {
            return;
        };
        window.request_animation_frame();
        let Some(loaded) = bench.loaded else {
            bench.loaded = Some(now);
            let this = cx.entity();
            window.on_next_frame(move |_, cx| {
                this.update(cx, |this, cx| {
                    if let Some(id) = first {
                        this.select(&id, cx);
                    }
                    this.detail
                        .update(cx, |detail, cx| detail.show_changes_tab(cx));
                });
            });
            return;
        };
        if now - loaded < WARMUP {
            return;
        }
        if !window.is_window_active() {
            bench.unfocused += 1;
        }
        match bench.last.replace(now) {
            Some(last) => bench.intervals.push((now - last).as_secs_f64() * 1000.),
            // 建不出来脚本会等到超时报错
            None => {
                let _ = std::fs::write(bench.out.with_extension("json.start"), "");
            }
        }
        if bench.intervals.len() >= bench.frames {
            let text = report(
                bench,
                loaded,
                commits,
                offset,
                self.detail.read(cx).bench_top(cx),
            );
            // 写不出来就没有结果文件，脚本会报错
            let _ = std::fs::write(&bench.out, text);
            self.bench = None;
            cx.quit();
            return;
        }
        let kind = bench.kind;
        if kind == Kind::Idle {
            return;
        }
        // 与真实滚轮走同一条分发路径
        window.on_next_frame(move |window, cx| {
            let size = window.viewport_size();
            let position = match kind {
                Kind::Diff => point(size.width * 0.7, size.height - px(150.)),
                _ => point(size.width * 0.5, px(200.)),
            };
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(-SPEED))),
                    ..Default::default()
                }),
                cx,
            );
        });
    }
}

fn report(
    bench: &Bench,
    loaded: Instant,
    commits: usize,
    offset: f32,
    diff_top: Option<u32>,
) -> String {
    let mut sorted = bench.intervals.clone();
    sorted.sort_by(f64::total_cmp);
    let at = |p: f64| {
        let ix = ((sorted.len().saturating_sub(1)) as f64 * p).round() as usize;
        sorted.get(ix).copied().unwrap_or_default()
    };
    // 60 Hz 下错过一次刷新约 33 ms，计时点有抖动，所以从 25 ms 起算。记下是第几帧，好看它们有没有规律
    let missed: Vec<String> = bench
        .intervals
        .iter()
        .enumerate()
        .filter(|(_, ms)| **ms > 25.)
        .map(|(ix, ms)| format!("[{ix},{ms:.1}]"))
        .collect();
    format!(
        "{{\"frames\":{},\"unfocused\":{},\"p50\":{:.2},\"p95\":{:.2},\"p99\":{:.2},\"max\":{:.2},\"over25\":{},\"load_ms\":{:.0},\"rows\":{commits},\"graph_offset\":{offset:.0},\"diff_top\":{},\"slow\":[{}]}}",
        bench.intervals.len(),
        bench.unfocused,
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.),
        missed.len(),
        (loaded - bench.started).as_secs_f64() * 1000.,
        diff_top.map_or("null".to_string(), |n| n.to_string()),
        missed.join(","),
    )
}
