//! 界面布局的存档：详情放哪、各处分栏拖到多大、侧边栏哪些分区收起。
//! 对应 `src/engine/layoutMemory.ts`（测试对应 `tests/vitest/layoutMemory.test.ts`）。
//!
//! 坏的、缺的一律当作没记过：界面画不出来比忘了布局糟得多。
//! 改一项时别的都原样留着，包括不认识的，新旧两个版本换着用也不会互相清掉。

use serde_json::{Map, Value};

use crate::sidebar::rows::{Fold, Folds};

const DETAIL_BELOW: &str = "detailBelow";
const PANES: &str = "panes";
const FOLDS: &str = "folds";

/// 会记住的分区。标签不在里面：它每次启动都收起，记住「展开」的话，
/// 点开过一次之后所有仓库每次启动都展开（同正式版）。
const REMEMBERED: [(&str, Fold); 4] = [
    ("branches", Fold::Branches),
    ("remote", Fold::Remote),
    ("worktrees", Fold::Worktrees),
    ("stashes", Fold::Stashes),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout(Map<String, Value>);

impl Layout {
    pub fn parse(raw: &str) -> Self {
        match serde_json::from_str(raw) {
            Ok(Value::Object(map)) => Layout(map),
            _ => Layout::default(),
        }
    }

    pub fn to_json(&self) -> String {
        Value::Object(self.0.clone()).to_string()
    }

    /// 没选过时为 None，跟着窗口宽度走。
    pub fn detail_below(&self) -> Option<bool> {
        self.0.get(DETAIL_BELOW)?.as_bool()
    }

    pub fn set_detail_below(&mut self, below: bool) {
        self.0.insert(DETAIL_BELOW.into(), below.into());
    }

    /// 一处分栏拖到了多大。单位由用它的地方定，这里只保证是正数。
    pub fn pane(&self, key: &str) -> Option<f32> {
        let size = self.0.get(PANES)?.get(key)?.as_f64()? as f32;
        (size.is_finite() && size > 0.).then_some(size)
    }

    pub fn set_pane(&mut self, key: &str, size: f32) {
        self.set_in(PANES, key, size.into());
    }

    /// 用户点过的分区。
    pub fn folds(&self) -> Folds {
        let saved = self.0.get(FOLDS);
        REMEMBERED
            .into_iter()
            .filter_map(|(key, fold)| Some((fold, saved?.get(key)?.as_bool()?)))
            .collect()
    }

    /// 不用记的分区返回 false。
    pub fn set_fold(&mut self, fold: Fold, open: bool) -> bool {
        let Some((key, _)) = REMEMBERED.into_iter().find(|(_, f)| *f == fold) else {
            return false;
        };
        self.set_in(FOLDS, key, open.into());
        true
    }

    fn set_in(&mut self, section: &str, key: &str, value: Value) {
        let slot = self.0.entry(section).or_insert(Value::Null);
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        if let Some(map) = slot.as_object_mut() {
            map.insert(key.into(), value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_saved_or_a_broken_file_is_an_empty_memory() {
        for raw in ["", "{", "null", "[true]", "\"panes\"", "{}"] {
            let l = Layout::parse(raw);
            assert_eq!(l.detail_below(), None, "{raw}");
            assert_eq!(l.pane("side"), None, "{raw}");
            assert!(l.folds().is_empty(), "{raw}");
        }
    }

    #[test]
    fn bad_entries_are_dropped_one_by_one() {
        let l = Layout::parse(
            r#"{"detailBelow":1,"panes":{"a":"22","b":-1,"c":0,"d":null,"f":300},
               "folds":{"branches":false,"remote":"yes","worktrees":1,"tags":true}}"#,
        );
        assert_eq!(l.detail_below(), None);
        let sizes = ["a", "b", "c", "d", "f"].map(|k| l.pane(k));
        assert_eq!(sizes, [None, None, None, None, Some(300.)]);
        assert_eq!(l.folds(), Folds::from([(Fold::Branches, false)]));
    }

    #[test]
    fn changing_one_thing_keeps_the_rest() {
        // 上一版只存了这一项
        let mut l = Layout::parse(r#"{"detailBelow":true,"later":[1]}"#);
        l.set_pane("side", 300.);
        l.set_pane("history", 420.5);
        assert!(l.set_fold(Fold::Remote, true));
        l.set_detail_below(false);
        let l = Layout::parse(&l.to_json());
        assert_eq!(l.detail_below(), Some(false));
        assert_eq!(l.pane("side"), Some(300.));
        assert_eq!(l.pane("history"), Some(420.5));
        assert_eq!(l.folds(), Folds::from([(Fold::Remote, true)]));
        assert!(l.to_json().contains(r#""later":[1]"#));
    }

    #[test]
    fn a_section_of_the_wrong_shape_is_replaced() {
        let mut l = Layout::parse(r#"{"panes":7}"#);
        l.set_pane("side", 300.);
        assert_eq!(l.pane("side"), Some(300.));
    }

    #[test]
    fn tags_start_closed_every_time() {
        let mut l = Layout::default();
        assert!(!l.set_fold(Fold::Tags, true));
        assert_eq!(l, Layout::default());
    }
}
