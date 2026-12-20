//! 命令行参数与帧间隔统计。两个原型用同一套参数、同一种统计口径。

use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchKind {
    Graph,
    Diff,
}

#[derive(Debug, Clone)]
pub struct BenchArgs {
    pub repo: PathBuf,
    pub bench: Option<BenchKind>,
    /// 自动滚动多少帧后退出
    pub frames: usize,
    /// 每帧滚动多少逻辑像素
    pub speed: f32,
    pub out: Option<PathBuf>,
    /// 最多读多少个提交
    pub limit: usize,
    /// 首帧之后先等多少秒再开始计数（等窗口稳定、diff 后台高亮完成）。
    /// 按时间而不是帧数：锁屏节流时帧数预热会拖很久
    pub warmup_s: f64,
}

impl BenchArgs {
    pub fn from_env() -> Self {
        Self::parse(std::env::args().skip(1))
    }

    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut me = Self {
            repo: PathBuf::from(r"C:\Users\liuhao\workspace\perf-fixtures\git-50k"),
            bench: None,
            frames: 600,
            speed: 40.0,
            out: None,
            limit: 100_000,
            warmup_s: 3.0,
        };
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            let mut val = || it.next().unwrap_or_else(|| panic!("{a} 缺少参数值"));
            match a.as_str() {
                "--repo" => me.repo = PathBuf::from(val()),
                "--bench" => {
                    me.bench = Some(match val().as_str() {
                        "graph" => BenchKind::Graph,
                        "diff" => BenchKind::Diff,
                        other => panic!("未知 --bench {other}，只支持 graph / diff"),
                    })
                }
                "--frames" => me.frames = val().parse().expect("--frames 要整数"),
                "--speed" => me.speed = val().parse().expect("--speed 要数字"),
                "--out" => me.out = Some(PathBuf::from(val())),
                "--limit" => me.limit = val().parse().expect("--limit 要整数"),
                "--warmup" => me.warmup_s = val().parse().expect("--warmup 要秒数"),
                other => panic!("未知参数 {other}"),
            }
        }
        me
    }
}

/// 进程累计 CPU 时间（所有线程，用户态 + 内核态）。
/// 锁屏、显示器关闭时系统会把呈现节流到约 4 fps，帧间隔失去意义；
/// 每帧 CPU 时间不受节流影响，能反映框架每帧真正干了多少活。
#[cfg(windows)]
pub fn process_cpu_time() -> Duration {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn GetProcessTimes(
            process: *mut core::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = Default::default();
    // SAFETY：伪句柄无需关闭，四个出参都是本函数栈上的有效指针
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    if ok == 0 {
        return Duration::ZERO;
    }
    let ticks = |t: &FileTime| (u64::from(t.high) << 32) | u64::from(t.low);
    Duration::from_nanos((ticks(&k) + ticks(&u)) * 100)
}

#[cfg(not(windows))]
pub fn process_cpu_time() -> Duration {
    Duration::ZERO
}

/// 进程的 (WorkingSet, PrivateUsage)，单位 MB。在测量结束那一刻由进程自己采，
/// 两个框架都是「滚完 N 帧之后」，比外部按固定秒数采样可比（外部采样时两边进度不同）。
#[cfg(windows)]
pub fn process_memory_mb() -> (f64, f64) {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged_pool: usize,
        quota_paged_pool: usize,
        quota_peak_non_paged_pool: usize,
        quota_non_paged_pool: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    let mut c = Counters {
        cb: size_of::<Counters>() as u32,
        ..Default::default()
    };
    // SAFETY：伪句柄无需关闭；c 是栈上按 PROCESS_MEMORY_COUNTERS_EX 布局的结构，cb 给了它的大小
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    if ok == 0 {
        return (0.0, 0.0);
    }
    let mb = |b: usize| b as f64 / 1024.0 / 1024.0;
    (mb(c.working_set), mb(c.private_usage))
}

#[cfg(not(windows))]
pub fn process_memory_mb() -> (f64, f64) {
    (0.0, 0.0)
}

/// 记录每一帧的时间点，最后给出帧间隔分位数
#[derive(Debug)]
pub struct FrameStats {
    started: Instant,
    first_frame: Option<Duration>,
    last: Option<Instant>,
    /// 第一帧计入时的进程 CPU 时间，与最后一帧时的差值 / 帧数 = 每帧 CPU
    cpu_start: Option<Duration>,
    cpu_end: Duration,
    intervals: Vec<Duration>,
}

impl FrameStats {
    pub fn new(started: Instant) -> Self {
        Self {
            started,
            first_frame: None,
            last: None,
            cpu_start: None,
            cpu_end: Duration::ZERO,
            intervals: Vec::new(),
        }
    }

    /// 记下首帧时间（冷启动耗时），不计入帧间隔：预热帧不参与统计
    pub fn first(&mut self, now: Instant) {
        if self.first_frame.is_none() {
            self.first_frame = Some(now - self.started);
        }
    }

    /// 计入一帧。第一次调用只定起点，之后每次产生一个间隔
    pub fn frame(&mut self, now: Instant) {
        let cpu = process_cpu_time();
        self.cpu_start.get_or_insert(cpu);
        self.cpu_end = cpu;
        if let Some(last) = self.last {
            self.intervals.push(now - last);
        }
        self.last = Some(now);
    }

    /// 首帧之后是否已过预热期
    pub fn warmed_up(&self, now: Instant, warmup_s: f64) -> bool {
        self.first_frame
            .is_some_and(|f| (now - (self.started + f)).as_secs_f64() >= warmup_s)
    }

    /// 距进程启动的秒数，给进度日志用
    pub fn elapsed_s(&self, now: Instant) -> f64 {
        (now - self.started).as_secs_f64()
    }

    pub fn frames(&self) -> usize {
        self.intervals.len()
    }

    pub fn first_frame(&self) -> Option<Duration> {
        self.first_frame
    }

    /// 输出 JSON（手写，避免为一个原型引 serde）
    pub fn to_json(&self, framework: &str, kind: &str, extra: &[(&str, String)]) -> String {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let pct = |v: &[Duration], p: f64| -> f64 {
            if v.is_empty() {
                return 0.0;
            }
            let mut s: Vec<f64> = v.iter().map(|d| ms(*d)).collect();
            s.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let idx = ((s.len() as f64 - 1.0) * p).round() as usize;
            s[idx]
        };
        let iv = &self.intervals;
        let jank = iv.iter().filter(|d| ms(**d) > 25.0).count();
        let mean = if iv.is_empty() {
            0.0
        } else {
            iv.iter().map(|d| ms(*d)).sum::<f64>() / iv.len() as f64
        };
        let missed = iv.iter().filter(|d| ms(**d) > 30.0).count();
        let (ws, private) = process_memory_mb();
        let cpu_per_frame = match self.cpu_start {
            Some(start) if !iv.is_empty() => {
                ms(self.cpu_end.saturating_sub(start)) / iv.len() as f64
            }
            _ => 0.0,
        };
        let mut fields = vec![
            format!("\"framework\":\"{framework}\""),
            format!("\"bench\":\"{kind}\""),
            format!(
                "\"first_frame_ms\":{:.1}",
                self.first_frame.map(ms).unwrap_or(0.0)
            ),
            format!("\"frames\":{}", iv.len()),
            format!("\"interval_mean_ms\":{mean:.2}"),
            // p5 与 p95 一起看：均值等于刷新周期、却有大量短于周期的间隔，说明是时间戳抖动而不是掉帧
            format!("\"interval_p5_ms\":{:.2}", pct(iv, 0.05)),
            format!("\"interval_p50_ms\":{:.2}", pct(iv, 0.50)),
            format!("\"interval_p95_ms\":{:.2}", pct(iv, 0.95)),
            format!("\"interval_p99_ms\":{:.2}", pct(iv, 0.99)),
            format!("\"interval_max_ms\":{:.2}", pct(iv, 1.0)),
            format!("\"jank_over_25ms\":{jank}"),
            // 60 Hz 下真正错过一次 vblank 至少是 33.3 ms；30 ms 以上才算确定的掉帧
            format!("\"missed_vblank_over_30ms\":{missed}"),
            format!("\"cpu_ms_per_frame\":{cpu_per_frame:.3}"),
            format!("\"ws_mb\":{ws:.0}"),
            format!("\"private_mb\":{private:.0}"),
        ];
        // 不输出 build_*：GPUI 只计了根 render()（列表行和 Diff 控件在其后构建），
        // iced 的 view() 一帧可能跑多次而只留最后一次，两边口径不同，不能比较
        fields.extend(extra.iter().map(|(k, v)| format!("\"{k}\":{v}")));
        format!("{{{}}}", fields.join(","))
    }

    /// 写到 `--out`（若给了），同时打印到 stdout
    pub fn report(&self, args: &BenchArgs, framework: &str, kind: &str, extra: &[(&str, String)]) {
        let json = self.to_json(framework, kind, extra);
        println!("{json}");
        if let Some(path) = &args.out {
            std::fs::write(path, &json).expect("写测量结果失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_args() {
        let a = BenchArgs::parse(
            ["--bench", "diff", "--frames", "10", "--repo", "C:/x y"].map(String::from),
        );
        assert_eq!(a.bench, Some(BenchKind::Diff));
        assert_eq!(a.frames, 10);
        assert_eq!(a.repo, PathBuf::from("C:/x y"));
    }

    #[test]
    fn stats_with_no_frames_do_not_panic() {
        let s = FrameStats::new(Instant::now());
        assert!(s.to_json("x", "graph", &[]).contains("\"frames\":0"));
    }

    #[test]
    fn percentiles_of_known_intervals() {
        let t0 = Instant::now();
        let mut s = FrameStats::new(t0);
        for i in 0..=100u64 {
            s.frame(
                t0 + Duration::from_millis(i * 16)
                    + Duration::from_millis(if i == 100 { 30 } else { 0 }),
            );
        }
        let json = s.to_json("x", "graph", &[]);
        assert!(json.contains("\"interval_p50_ms\":16.00"), "{json}");
        assert!(json.contains("\"jank_over_25ms\":1"), "{json}");
    }
}
