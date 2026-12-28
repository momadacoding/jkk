//! 开着哪些仓库。规则移植自 `src/engine/session.ts`（测试对应 `tests/vitest/session.test.ts`）。

use jkk_core::engine::path::normalize;

pub struct Tab<T> {
    pub path: String,
    pub view: T,
}

pub struct Tabs<T> {
    list: Vec<Tab<T>>,
    active: usize,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Tabs {
            list: Vec::new(),
            active: 0,
        }
    }
}

impl<T> Tabs<T> {
    pub fn list(&self) -> &[Tab<T>] {
        &self.list
    }

    pub fn active(&self) -> Option<&Tab<T>> {
        self.list.get(self.active)
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab<T>> {
        self.list.get_mut(self.active)
    }

    /// 同一个目录换个写法也认得。
    pub fn find(&self, path: &str) -> Option<usize> {
        let wanted = normalize(path);
        self.list.iter().position(|t| normalize(&t.path) == wanted)
    }

    pub fn activate(&mut self, ix: usize) {
        if ix < self.list.len() {
            self.active = ix;
        }
    }

    /// 往后或往前换一个，到头绕回。
    pub fn step(&mut self, back: bool) {
        let n = self.list.len();
        if n > 0 {
            self.active = (self.active + if back { n - 1 } else { 1 }) % n;
        }
    }

    /// 已经开着就切过去，没开才在最后加一个。
    pub fn open(&mut self, path: String, view: impl FnOnce() -> T) {
        self.active = self.find(&path).unwrap_or_else(|| {
            self.list.push(Tab { path, view: view() });
            self.list.len() - 1
        });
    }

    /// 关掉的是正显示的那个时，右边的接上，没有右边的就左边的。
    pub fn close(&mut self, ix: usize) {
        if ix >= self.list.len() {
            return;
        }
        self.list.remove(ix);
        if ix < self.active || self.active >= self.list.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    pub fn close_others(&mut self, ix: usize) {
        if ix < self.list.len() {
            let kept = self.list.swap_remove(ix);
            self.list = vec![kept];
            self.active = 0;
        }
    }

    pub fn close_all(&mut self) {
        self.list.clear();
        self.active = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(names: &[&str]) -> Tabs<()> {
        let mut tabs = Tabs::default();
        for n in names {
            tabs.open((*n).to_string(), || ());
        }
        tabs
    }

    fn state(tabs: &Tabs<()>) -> (Vec<&str>, Option<&str>) {
        (
            tabs.list().iter().map(|t| t.path.as_str()).collect(),
            tabs.active().map(|t| t.path.as_str()),
        )
    }

    #[test]
    fn opening_the_same_folder_again_only_switches_to_it() {
        let mut tabs = opened(&["/a", "/b"]);
        tabs.open("/a/".to_string(), || ());
        assert_eq!(state(&tabs), (vec!["/a", "/b"], Some("/a")));
    }

    #[test]
    fn closing_hands_over_to_the_right_then_to_the_left() {
        let mut tabs = opened(&["/a", "/b", "/c"]);
        tabs.activate(1);
        tabs.close(1);
        assert_eq!(state(&tabs), (vec!["/a", "/c"], Some("/c")));
        tabs.close(1);
        assert_eq!(state(&tabs), (vec!["/a"], Some("/a")));
        tabs.close(0);
        assert_eq!(state(&tabs), (vec![], None));
        tabs.close(0);
    }

    #[test]
    fn closing_another_tab_keeps_the_one_being_looked_at() {
        let mut tabs = opened(&["/a", "/b", "/c"]);
        tabs.close(0);
        assert_eq!(state(&tabs), (vec!["/b", "/c"], Some("/c")));
        tabs.activate(0);
        tabs.close(1);
        assert_eq!(state(&tabs), (vec!["/b"], Some("/b")));
    }

    #[test]
    fn closing_the_others_leaves_that_one_showing() {
        let mut tabs = opened(&["/a", "/b", "/c"]);
        tabs.close_others(0);
        assert_eq!(state(&tabs), (vec!["/a"], Some("/a")));
        tabs.close_all();
        assert_eq!(state(&tabs), (vec![], None));
        tabs.close_others(0);
    }

    #[test]
    fn stepping_goes_round() {
        let mut tabs = opened(&["/a", "/b"]);
        tabs.step(false);
        assert_eq!(tabs.active_index(), 0);
        tabs.step(true);
        assert_eq!(tabs.active_index(), 1);
        opened(&[]).step(false);
    }
}
