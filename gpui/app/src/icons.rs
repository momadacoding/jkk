//! 图标。gpui-kit 默认只带控件自己用的那些，界面另外要的在这里点名，只打包这几个。

use std::borrow::Cow;

use gpui_kit::assets::{icon_assets, Assets, IconName};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::*;

icon_assets!(
    Extra,
    [
        Archive,
        ArchiveRestore,
        ArrowDownToLine,
        ArrowUpFromLine,
        Code,
        FolderTree,
        GitBranch,
        GitCommitHorizontal,
        LocateFixed,
        SquareArrowOutUpRight,
        SquarePen,
        Tag,
        Trash,
        X
    ]
);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match Extra.load(path)? {
            Some(found) => Ok(Some(found)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut found = Assets.list(path)?;
        found.extend(Extra.list(path)?);
        found.sort();
        found.dedup();
        Ok(found)
    }
}

/// 跟着文字颜色走的小图标。
pub fn icon(name: IconName, size: f32) -> Icon {
    Icon::new(name).with_size(px(size)).flex_none()
}
