//! 文件变化引起的状态扫描隔多久一次。对应 Tauri 版 `refreshPacer.ts`。
//!
//! 改动多的仓库扫一遍要好几秒，文件又一直在变的话会一遍接一遍地扫。上一遍花了多久，下一遍就至少隔多久，
//! 扫描最多占一半时间；扫得快的仓库间隔也短，感觉不到。用户自己的操作不受它限制。

use std::time::{Duration, Instant};

/// 间隔的上限。扫到一半电脑睡眠的话，「上一遍花了多久」会算成几小时。
pub const MAX_GAP: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub struct Pace {
    /// 早于这个时刻不因为文件变化再扫
    ready_at: Option<Instant>,
    /// 有变化还没扫到
    waiting: bool,
}

impl Pace {
    /// 文件变了。返回 true 时现在就扫；false 是记下了，等在读的那遍读完，或者等 [`Pace::wait`] 到点。
    pub fn changed(&mut self, reading: bool, now: Instant) -> bool {
        if reading || self.ready_at.is_some_and(|at| now < at) {
            self.waiting = true;
            return false;
        }
        true
    }

    /// 开始扫了，不论因为什么：攒着的变化这一遍都看得到。
    pub fn started(&mut self) {
        self.waiting = false;
    }

    /// 扫完了，不论成败。
    pub fn finished(&mut self, started: Instant, now: Instant) {
        self.ready_at = Some(now + now.saturating_duration_since(started).min(MAX_GAP));
    }

    /// 有攒着的变化时，还要等多久才扫。
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        let at = self.ready_at.unwrap_or(now);
        self.waiting.then(|| at.saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_first_change_is_read_at_once() {
        let now = Instant::now();
        let mut pace = Pace::default();
        assert!(pace.changed(false, now));
        assert_eq!(pace.wait(now), None);
    }

    #[test]
    fn a_change_waits_as_long_as_the_last_read_took() {
        let t = Instant::now();
        let mut pace = Pace::default();
        pace.started();
        pace.finished(t, t + secs(8));
        assert_eq!(pace.wait(t + secs(8)), None, "没有变化就不用再扫");
        assert!(!pace.changed(false, t + secs(10)));
        assert_eq!(pace.wait(t + secs(10)), Some(secs(6)));
        assert!(pace.changed(false, t + secs(16)), "到点了");
    }

    #[test]
    fn a_change_during_a_read_is_not_lost() {
        let t = Instant::now();
        let mut pace = Pace::default();
        pace.started();
        assert!(!pace.changed(true, t + secs(1)));
        pace.finished(t, t + secs(2));
        assert_eq!(pace.wait(t + secs(2)), Some(secs(2)));
        pace.started();
        assert_eq!(pace.wait(t + secs(4)), None, "这一遍已经看到了");
    }

    #[test]
    fn the_wait_has_an_upper_limit() {
        let t = Instant::now();
        let mut pace = Pace::default();
        pace.finished(t, t + secs(3 * 3600));
        pace.changed(false, t + secs(3 * 3600));
        assert_eq!(pace.wait(t + secs(3 * 3600)), Some(MAX_GAP));
    }
}
